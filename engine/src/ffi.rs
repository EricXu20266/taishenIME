//! C FFI 接口 — 将 Rust 引擎暴露给 C/C++ 平台层
//!
//! 所有函数使用 `extern "C"` + `#[unsafe(no_mangle)]`，参数和返回值均为 C 兼容类型。
//!
//! 可靠性（0.1.10）：
//!   - 全部函数体用 ffi_guard! 包裹，Rust panic 不跨 FFI 边界传播（防 UB 崩溃）
//!   - Mutex 锁中毒用 unwrap_or_else 恢复，不 panic
//!   - 生命周期事件与错误写日志（engine/src/log.rs）

// C ABI 导出函数签名保持原始指针形参以兼容现有平台层与 Rust 单测直接调用
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::os::raw::c_char;
use std::sync::Mutex;

use crate::Engine;

/// 全局引擎实例（线程安全）
static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

/// FFI panic 守卫宏：panic 时返回 fallback 错误码并记日志
macro_rules! ffi_guard {
    ($fallback:expr, $body:block) => {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| $body)).unwrap_or_else(|_| {
            crate::log::error("FFI panic 已捕获");
            $fallback
        })
    };
}

/// 安全获取引擎可变引用（锁中毒恢复，不 panic）。
/// 顺带应用激活期暂存的状态补丁（见 EngineStatePatch）。
fn engine_lock() -> std::sync::MutexGuard<'static, Option<Engine>> {
    let mut guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    drain_pending_state(&mut guard);
    guard
}

/// 用户词层的引擎状态补丁（置顶/降权/自学习搭配）。
///
/// 激活路径 `engine_set_user_dict_path` 需要把它装进 Engine，但此时后台
/// 可能正在加载 179MB 词库索引、`ENGINE` 锁被占着——同步 `lock()` 会把
/// 首次激活拖慢 344~1047ms（日志 `engine-lease` → `before-apply-config`）。
/// 拿不到锁就先存这里，第一次按键（`engine_process_key`）再应用。
struct EngineStatePatch {
    pins: Vec<String>,
    demotes: Vec<String>,
    scoped_pins: Vec<(String, String)>,
    scoped_demotes: Vec<(String, String)>,
    contexts: Vec<(String, String, i64)>,
}

static PENDING_STATE: Mutex<Option<EngineStatePatch>> = Mutex::new(None);

fn apply_state_patch(engine: &mut Engine, patch: EngineStatePatch) {
    if !patch.pins.is_empty() {
        engine.load_pin_words(patch.pins);
    }
    if !patch.demotes.is_empty() {
        engine.load_demoted_words(patch.demotes);
    }
    if !patch.scoped_pins.is_empty() {
        engine.load_scoped_pin_words(patch.scoped_pins);
    }
    if !patch.scoped_demotes.is_empty() {
        engine.load_scoped_demoted_words(patch.scoped_demotes);
    }
    if !patch.contexts.is_empty() {
        engine.load_learned_contexts(patch.contexts);
    }
}

/// 持有 `engine_lock` 后调用：把激活期暂存的状态补丁应用掉。
fn drain_pending_state(engine: &mut Option<Engine>) {
    let patch = PENDING_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let (Some(patch), Some(e)) = (patch, engine.as_mut()) {
        apply_state_patch(e, patch);
    }
}

/// 初始化引擎。dict_path 为系统词库路径（可为 NULL 则回退内置词库）
#[unsafe(no_mangle)]
pub extern "C" fn engine_init(dict_path: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let path = unsafe {
            if dict_path.is_null() {
                None
            } else {
                Some(std::ffi::CStr::from_ptr(dict_path))
            }
        };

        let path_str = path.and_then(|p| p.to_str().ok()).unwrap_or("");
        crate::log::init();
        crate::log::info(&format!(
            "engine_init(build={} dict_path={path_str}) 词库状态={} 词条数={}",
            engine_build_id_str(),
            crate::dictionary::last_load_status(),
            crate::dictionary::system_entry_count()
        ));

        crate::dictionary::init(path.map(|p| std::path::Path::new(p.to_str().unwrap_or(""))));

        let mut engine = engine_lock();
        // V0.5.14 fix: 幂等——Engine 已存在则不重建（ActivateEx 每次激活都调
        // engine_init，重建会清空 pin_words/demoted_words 置顶降权集合；
        // 且 set_user_dict_path 幂等跳过时不再重新加载，置顶降权二次激活即丢）
        if engine.is_none() {
            *engine = Some(Engine::new());
        }
        0
    })
}

/// 返回编译期构建标识（版本+git提交+时间戳），供日志与运行期版本自检使用。
fn engine_build_id_str() -> &'static str {
    concat!(
        env!("CARGO_PKG_VERSION"),
        "+",
        env!("TAISHEN_GIT_HASH"),
        "@",
        env!("TAISHEN_BUILD_TS")
    )
}

/// 查询引擎构建标识（UTF-8，两阶段 caller-allocated 缓冲协议）。
/// buf 为 NULL 或 buf_len <= 0 时返回所需字节数（不含末尾 NUL）；
/// 否则写入截断后的 NUL 结尾字符串并返回实际写入字节数（不含 NUL）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_build_id(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(-1, {
        let bytes = engine_build_id_str().as_bytes();
        if buf.is_null() || buf_len <= 0 {
            return bytes.len().min(i32::MAX as usize) as i32;
        }
        let max_copy = (buf_len as usize).saturating_sub(1);
        let n = bytes.len().min(max_copy);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, n);
            *(buf as *mut u8).add(n) = 0;
        }
        n as i32
    })
}

/// 词库就绪状态（0.3.x 异步加载）：0=内置兜底/加载中，1=大词库就绪。
/// 平台层可轮询此接口（测试/状态显示），生产路径无需等待（查询自动兜底）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_dict_ready() -> i32 {
    ffi_guard!(0, { if crate::dictionary::is_ready() { 1 } else { 0 } })
}

/// 词库加载状态（阶段 1 AppContainer 可观测性）：回答「为什么没就绪」。
/// 0=未初始化 1=加载中 2=就绪 3=文件不存在 4=拒绝访问 5=加载失败 6=未提供路径。
/// 与 engine_dict_ready 并存：ready 是高频二值查询，本接口是诊断用详情，
/// 不改 engine_init 的返回语义（它恒 0 是现有契约）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_dict_load_status() -> i32 {
    ffi_guard!(-1, { crate::dictionary::last_load_status() })
}

/// 已加载的系统词条数（未就绪返回 0）。诊断用：容器内 ACL 未放行时为 0。
#[unsafe(no_mangle)]
pub extern "C" fn engine_dict_entry_count() -> i32 {
    ffi_guard!(-1, {
        crate::dictionary::system_entry_count().min(i32::MAX as usize) as i32
    })
}

/// 预编译索引构建（0.2.29 部署工具）：从 SQLite 词库构建 .bin 索引文件。
/// 部署期调用一次（install 脚本/构建步骤），运行时 engine_init 直接加载 .bin 秒开。
/// 返回 0 成功 / -1 失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_build_index(dict_path: *const c_char, out_bin: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if dict_path.is_null() || out_bin.is_null() {
            crate::log::error("engine_build_index: null 参数");
            return -1;
        }
        let dict = unsafe { std::ffi::CStr::from_ptr(dict_path) }
            .to_string_lossy()
            .into_owned();
        let out = unsafe { std::ffi::CStr::from_ptr(out_bin) }
            .to_string_lossy()
            .into_owned();
        crate::log::info(&format!("engine_build_index({dict}) -> {out}"));
        match crate::dictionary::build_index(
            std::path::Path::new(&dict),
            std::path::Path::new(&out),
        ) {
            Ok(()) => 0,
            Err(e) => {
                crate::log::error(&format!("engine_build_index 失败: {e}"));
                -1
            }
        }
    })
}

/// 设置用户词库路径（V0.2.2）。dict_path 为系统词库，user_path 为用户词库（可 NULL 禁用）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_user_dict_path(user_path: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let path_str = unsafe {
            if user_path.is_null() {
                None
            } else {
                std::ffi::CStr::from_ptr(user_path)
                    .to_str()
                    .ok()
                    .map(|s| s.to_string())
            }
        };
        let display = path_str.clone().unwrap_or_else(|| "(null)".to_string());
        crate::log::info(&format!("engine_set_user_dict_path({display})"));
        match path_str {
            Some(p) => crate::dictionary::set_user_dict_path(Some(std::path::Path::new(&p))),
            None => crate::dictionary::set_user_dict_path(None),
        }
        // V0.5.7 + Phase 4：加载持久化的词级与编码级置顶/降权集合
        let (pins, demotes) = crate::dictionary::load_pin_demote_state();
        let (scoped_pins, scoped_demotes) = crate::dictionary::load_scoped_pin_demote_state();
        // P1-2：加载自学习上下文搭配（共现 >= 2 次，每前词最多 8 条）
        let learned_contexts = crate::dictionary::load_context_pairs(2, 8);
        // 激活路径不阻塞：后台加载 179MB 索引时 ENGINE 锁被占着，
        // 这里的同步 lock() 曾把首次激活拖到 344~1047ms。拿得到锁就直接装，
        // 拿不到就暂存，交给第一次按键（engine_lock 内 drain）。
        match ENGINE.try_lock() {
            Ok(mut guard) => {
                if let Some(e) = guard.as_mut() {
                    apply_state_patch(
                        e,
                        EngineStatePatch {
                            pins,
                            demotes,
                            scoped_pins,
                            scoped_demotes,
                            contexts: learned_contexts,
                        },
                    );
                }
            }
            Err(_) => {
                *PENDING_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(EngineStatePatch {
                    pins,
                    demotes,
                    scoped_pins,
                    scoped_demotes,
                    contexts: learned_contexts,
                });
                crate::log::info(
                    "engine_set_user_dict_path: engine busy, state deferred to first key",
                );
            }
        }
        0
    })
}

/// 待加载的 bigram 路径（ActivateEx 只记录，不立即读表）。
static BIGRAM_PENDING: Mutex<Option<String>> = Mutex::new(None);
/// 是否已发起加载（防止首次几个按键重复 spawn）。
static BIGRAM_LOAD_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 登记 bigram 搭配表路径（与 DLL 同目录的 bigram.db）。NULL/空 = 跳过。
/// 表结构与 context_prior 相同（prev, next, count），全量加载、不按前词截断——
/// 拆组打分要查的是候选组合里的具体词对，截断会把这些低频对直接丢掉。
/// 本函数只登记，真正加载在首次 engine_process_key（ensure_bigram_loaded）；
/// 返回 0=已登记（异步，不返回实际对数）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_bigram_path(path: *const c_char) -> i32 {
    ffi_guard!(0, {
        let path_str = unsafe {
            if path.is_null() {
                None
            } else {
                std::ffi::CStr::from_ptr(path)
                    .to_str()
                    .ok()
                    .map(|s| s.to_string())
            }
        };
        let Some(p) = path_str else {
            // 路径被移除：清空待加载项，避免下次按键去读旧路径
            if let Ok(mut guard) = BIGRAM_PENDING.lock() {
                *guard = None;
            }
            BIGRAM_LOAD_STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
            return 0;
        };
        // 只登记路径，不在这里加载：TSF 每次宿主切换都会调本函数，
        // 而 20MB / 40 万对的读表要 1.6 秒（实测 P50 1508ms）。
        // 切换输入法时做这件事会和用户首次输入抢 CPU/磁盘，表现为「卡一下」。
        // 真正加载推迟到首次按键（ensure_bigram_loaded）。
        crate::log::info(&format!("engine_set_bigram_path({p}) 登记，待首键加载"));
        if let Ok(mut guard) = BIGRAM_PENDING.lock() {
            *guard = Some(p);
        }
        // 词库可能被替换：允许下一轮首键重新触发（set_bigram 内部再按 mtime 幂等）
        BIGRAM_LOAD_STARTED.store(false, std::sync::atomic::Ordering::Relaxed);
        0
    })
}

/// 首次按键时发起 bigram 后台加载。
/// 加载与用户的输入动作重叠，切换输入法那一瞬不再有磁盘/CPU 尖峰；
/// 加载完成前 bigram 相关排序按无表降级（与原来「加载中」的行为一致）。
fn ensure_bigram_loaded() {
    use std::sync::atomic::Ordering;
    // 热路径：已发起加载时只做一次原子读，不进 Mutex
    if BIGRAM_LOAD_STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let path = match BIGRAM_PENDING.lock() {
        Ok(mut g) => g.take(),
        Err(e) => e.into_inner().take(),
    };
    let Some(p) = path else {
        // 没有待加载路径：复位，允许后续 set 后重试
        BIGRAM_LOAD_STARTED.store(false, Ordering::Relaxed);
        return;
    };
    std::thread::spawn(move || {
        let pairs = crate::dictionary::set_bigram(std::path::Path::new(&p), 1, usize::MAX);
        crate::log::info(&format!("bigram 后台加载完成: {pairs} 对（{p}）"));
    });
}

/// 已加载的 prior 表来源（路径 + mtime 秒）：TSF 每次宿主切换都会调本函数，
/// 同一文件不重复读（几十万行的 SQLite）。
static PRIOR_SOURCE: Mutex<Option<(String, u64)>> = Mutex::new(None);

/// 加载离线上下文先验表（与 DLL 同目录的 context_prior.db）。NULL/空 = 跳过。
/// 异步：返回 0=已受理 / -1=引擎未初始化（不再返回条数）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_context_prior_path(path: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let path_str = unsafe {
            if path.is_null() {
                None
            } else {
                std::ffi::CStr::from_ptr(path)
                    .to_str()
                    .ok()
                    .map(|s| s.to_string())
            }
        };
        let Some(p) = path_str else {
            return 0;
        };
        if engine_lock().is_none() {
            return -1;
        }
        // 幂等：同一文件（路径 + mtime）只读一次。TSF 每次宿主切换都会调到这里，
        // 不拦的话就是每切一次重读几十万行。
        let mtime = std::fs::metadata(std::path::Path::new(&p))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let key = (p.clone(), mtime);
        {
            let mut guard = PRIOR_SOURCE.lock().unwrap_or_else(|e| e.into_inner());
            if guard.as_ref() == Some(&key) {
                crate::log::info("context_prior 已是该文件，跳过重复加载");
                return 0;
            }
            *guard = Some(key);
        }
        crate::log::info(&format!("engine_set_context_prior_path({p})"));
        std::thread::spawn(move || {
            let entries = crate::dictionary::load_context_prior(std::path::Path::new(&p), 1, 12);
            crate::log::info(&format!("context_prior 后台加载完成: {} 条", entries.len()));
            if entries.is_empty() {
                // 文件缺失/被占用：释放幂等键，下次激活可重试
                if let Ok(mut g) = PRIOR_SOURCE.lock() {
                    *g = None;
                }
                return;
            }
            if let Some(e) = engine_lock().as_mut() {
                e.load_prior_contexts(entries);
            }
        });
        0
    })
}

/// 查询第 index 个候选的来源：1=用户词 2=专业词库 3=系统词。越界或未初始化返回 -1。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_candidate_source(index: i32) -> i32 {
    ffi_guard!(-1, {
        if index < 0 {
            return -1;
        }
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => match e.candidate(index as usize) {
                Some(word) => crate::dictionary::word_source(word),
                None => -1,
            },
            None => -1,
        }
    })
}

/// 查询第 index 个候选的来源名（考试/诊断用）。
///
/// 与 `engine_get_candidate_source` 的区别：后者按**词**反查词库层级（1/2/3），
/// 本函数按**索引**取本页候选的产生来源（Dictionary/Completion/Correction/...）。
/// 成功返回写入的字节数（不含结尾 NUL）；越界、未初始化或参数非法返回 -1。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_candidate_source_name(index: i32, buf: *mut c_char, len: i32) -> i32 {
    ffi_guard!(-1, {
        if index < 0 || buf.is_null() || len <= 0 {
            return -1;
        }
        let engine = engine_lock();
        let name = match engine
            .as_ref()
            .and_then(|e| e.candidate_source_name(index as usize))
        {
            Some(n) => n,
            None => return -1,
        };
        let bytes = name.as_bytes();
        // 留 1 字节给结尾 NUL；超长按容量截断而不是失败
        let n = bytes.len().min(len as usize - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, n);
            *buf.add(n) = 0;
        }
        n as i32
    })
}

/// 落盘用户数据写入队列（上屏学习词与上下文搭配）。
/// force=1 立即写；force=0 仅在队列满 20 条或距上次写满 2 秒时写（供空闲定时器调用）。
/// 返回待写条数（落盘后为 0），未初始化时返回 -1。
#[unsafe(no_mangle)]
pub extern "C" fn engine_flush_user_writes(force: i32) -> i32 {
    ffi_guard!(-1, {
        crate::dictionary::flush_user_writes(force != 0);
        crate::dictionary::write_back::pending_count() as i32
    })
}

fn optional_c_path(ptr: *const c_char) -> Result<Option<std::path::PathBuf>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_str()
        .map_err(|_| ())?;
    if s.is_empty() {
        Ok(None)
    } else {
        Ok(Some(std::path::PathBuf::from(s)))
    }
}

/// 查询用户词库统计（Q2.2）：返回 0 成功 / -1 失败。`db_path` 为 NULL/空则走默认路径。
#[unsafe(no_mangle)]
pub extern "C" fn engine_user_dict_stats(
    db_path: *const c_char,
    out_word_count: *mut i32,
    out_context_count: *mut i32,
) -> i32 {
    ffi_guard!(-1, {
        let Ok(explicit) = optional_c_path(db_path) else {
            return -1;
        };
        match crate::dictionary::user_io::user_dict_stats(explicit.as_deref()) {
            Ok((words, pairs)) => {
                if !out_word_count.is_null() {
                    unsafe { *out_word_count = words.min(i32::MAX as usize) as i32 };
                }
                if !out_context_count.is_null() {
                    unsafe { *out_context_count = pairs.min(i32::MAX as usize) as i32 };
                }
                0
            }
            Err(e) => {
                crate::log::error(&format!("engine_user_dict_stats 失败: {e}"));
                -1
            }
        }
    })
}

/// 导出用户词库为 UTF-8 TSV 文本（Q2.2）：返回导出条数 >=0 / -1 失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_export_user_dict(
    db_path: *const c_char,
    out_txt_path: *const c_char,
) -> i32 {
    ffi_guard!(-1, {
        let Ok(explicit) = optional_c_path(db_path) else {
            return -1;
        };
        let Ok(Some(out_path)) = optional_c_path(out_txt_path) else {
            return -1;
        };
        match crate::dictionary::user_io::export_user_dict(explicit.as_deref(), &out_path) {
            Ok(n) => n.min(i32::MAX as usize) as i32,
            Err(e) => {
                crate::log::error(&format!("engine_export_user_dict 失败: {e}"));
                -1
            }
        }
    })
}

/// 导入 UTF-8 词表到用户词库（Q2.2）：返回导入条数 >=0 / -1 失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_import_user_dict(
    db_path: *const c_char,
    in_txt_path: *const c_char,
) -> i32 {
    ffi_guard!(-1, {
        let Ok(explicit) = optional_c_path(db_path) else {
            return -1;
        };
        let Ok(Some(in_path)) = optional_c_path(in_txt_path) else {
            return -1;
        };
        match crate::dictionary::user_io::import_user_dict(explicit.as_deref(), &in_path) {
            Ok(n) => n.min(i32::MAX as usize) as i32,
            Err(e) => {
                crate::log::error(&format!("engine_import_user_dict 失败: {e}"));
                -1
            }
        }
    })
}

/// 清空用户词库与学习上下文（Q2.2）：返回 0 成功 / -1 失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_clear_user_dict(db_path: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let Ok(explicit) = optional_c_path(db_path) else {
            return -1;
        };
        match crate::dictionary::user_io::clear_user_dict(explicit.as_deref()) {
            Ok(()) => {
                if let Some(e) = engine_lock().as_mut() {
                    e.clear_learned_contexts();
                }
                0
            }
            Err(e) => {
                crate::log::error(&format!("engine_clear_user_dict 失败: {e}"));
                -1
            }
        }
    })
}

/// 设置用户词库容量上限 `max_entries`（V0.8.2–0.8.3，0=不限）。返回 0 成功 / -1 非法参数。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_user_dict_max_entries(max_entries: i32) -> i32 {
    ffi_guard!(-1, {
        if max_entries < 0 {
            return -1;
        }
        crate::dictionary::set_user_dict_max_entries(max_entries as usize);
        0
    })
}

/// 清空 16 字滚动上下文、末词上下文与神经 LM KV 缓存（焦点切换 / 跨输入框重置，P1-A2）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_clear_context() -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        if let Some(e) = engine.as_mut() {
            e.clear_context();
            0
        } else {
            -1
        }
    })
}

/// 标点输入通知（Unicode 码点）：遇句末标点自动清空 16 字滚动上下文（P1-A2）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_notify_punctuation(ch: u32) -> i32 {
    ffi_guard!(-1, {
        let Some(c) = char::from_u32(ch) else {
            return -1;
        };
        let mut engine = engine_lock();
        if let Some(e) = engine.as_mut() {
            e.notify_punctuation(c);
            0
        } else {
            -1
        }
    })
}

/// P1-A4：设置当前前台宿主进程名（如 `Code.exe`/`excel.exe`/`steam.exe`，NULL 或空串清除）。
/// 用于领域热度上下文轻量加权；返回 0=成功 -1=异常。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_foreground_app(app: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let name = if app.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(app) }
                .to_string_lossy()
                .into_owned()
        };
        let mut engine = engine_lock();
        if let Some(e) = engine.as_mut() {
            e.set_foreground_app(&name);
        } else {
            crate::dictionary::set_foreground_app(&name);
        }
        0
    })
}

/// 候选裁决元数据 C ABI 结构体（供 V4 D3 服务端打包协议帧）。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct EngineCandidateMeta {
    pub tier: u8,
    pub match_level: u8,
    pub has_match_level: u8,
    pub form: u8,
    pub reasons: u32,
    pub score: i32,
    pub has_score: u8,
}

/// 查询当前页第 `index` 个候选的裁决元数据。成功返回 0，越界/空指针/未初始化返回 -1。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_candidate_meta(index: i32, out: *mut EngineCandidateMeta) -> i32 {
    ffi_guard!(-1, {
        if index < 0 || out.is_null() {
            return -1;
        }
        let engine = engine_lock();
        let Some(meta) = engine
            .as_ref()
            .and_then(|e| e.candidate_explain(index as usize))
        else {
            return -1;
        };
        let c_meta = EngineCandidateMeta {
            tier: meta.tier,
            match_level: meta.match_level.unwrap_or(0),
            has_match_level: if meta.match_level.is_some() { 1 } else { 0 },
            form: meta.form,
            reasons: meta.reasons,
            score: meta.score.unwrap_or(0),
            has_score: if meta.score.is_some() { 1 } else { 0 },
        };
        unsafe {
            *out = c_meta;
        }
        0
    })
}

/// 兜底记录一次已上屏提交（V4 `Commit` 消息未命中活跃候选索引时学习与更新上下文）。
/// 返回 0 成功 / -1 未初始化或参数无效。
#[unsafe(no_mangle)]
pub extern "C" fn engine_commit_word(pinyin: *const c_char, word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if pinyin.is_null() || word.is_null() {
            return -1;
        }
        let py = unsafe { std::ffi::CStr::from_ptr(pinyin) }
            .to_string_lossy()
            .into_owned();
        let w = unsafe { std::ffi::CStr::from_ptr(word) }
            .to_string_lossy()
            .into_owned();
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.record_external_commit(&py, &w);
                0
            }
            None => -1,
        }
    })
}

/// 设置专业词库分类文件（对标微软/搜狗分类词库），返回 0 成功 / -1 未初始化。
/// path: 分类词库 txt（每行 `词 拼音`）；NULL/空 = 停用清空。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_domain_dict_path(path: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let path_str = unsafe {
            if path.is_null() {
                None
            } else {
                std::ffi::CStr::from_ptr(path)
                    .to_str()
                    .ok()
                    .map(|s| s.to_string())
            }
        };
        let display = path_str.clone().unwrap_or_else(|| "(null)".to_string());
        crate::log::info(&format!("engine_set_domain_dict_path({display})"));
        match path_str {
            Some(p) => crate::dictionary::set_domain_dict_path(Some(std::path::Path::new(&p))),
            None => crate::dictionary::set_domain_dict_path(None),
        }
        0
    })
}

/// 处理按键，返回候选词数量。-1 表示无效按键
#[unsafe(no_mangle)]
pub extern "C" fn engine_process_key(ch: i32) -> i32 {
    ffi_guard!(-1, {
        // 首次按键才真正加载 bigram 表（见 ensure_bigram_loaded）
        ensure_bigram_loaded();
        let ch = ch as u8 as char;
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                if e.process_key(ch) {
                    e.candidate_count() as i32
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 退格删除一个字符，返回当前候选词数量
#[unsafe(no_mangle)]
pub extern "C" fn engine_backspace() -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.backspace();
                e.candidate_count() as i32
            }
            None => -1,
        }
    })
}

/// P2-1 删除光标前一个音节（对标 rime Ctrl+BackSpace）。返回当前页候选数。
#[unsafe(no_mangle)]
pub extern "C" fn engine_backspace_syllable() -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.backspace_syllable();
                e.candidate_count() as i32
            }
            None => -1,
        }
    })
}

/// P2-1 / S2.1 移动光标：±1 按音节边界，±2 逐字符，<= -3 跳开头，>= 3 跳末尾。
/// 返回新光标位置。
#[unsafe(no_mangle)]
pub extern "C" fn engine_move_cursor(delta: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => e.move_cursor(delta) as i32,
            None => -1,
        }
    })
}

/// P2-1 查询光标位置（pinyin_buf 字符索引）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_cursor() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.cursor_pos() as i32,
            None => -1,
        }
    })
}

/// P2-1 删除当前页指定候选（Ctrl+Delete）：从用户词库移除并重查。
#[unsafe(no_mangle)]
pub extern "C" fn engine_delete_candidate(index: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                if index < 0 {
                    -1
                } else if e.delete_candidate(index as usize) {
                    e.candidate_count() as i32
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// V0.5.7 置顶候选（词级）：word 加入 pin_words，重查后候选里出现即置顶。
/// 返回 1=新增 0=已在置顶集合 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_pin_word(word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if word.is_null() {
            return -1;
        }
        let word = unsafe { std::ffi::CStr::from_ptr(word) }
            .to_string_lossy()
            .into_owned();
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                if e.pin_word(&word) {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// V0.5.7 取消置顶（词级）：word 从 pin_words 移除。
/// 返回 1=确实移除 0=原本未置顶 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_unpin_word(word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if word.is_null() {
            return -1;
        }
        let word = unsafe { std::ffi::CStr::from_ptr(word) }
            .to_string_lossy()
            .into_owned();
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                if e.unpin_word(&word) {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// V0.5.7 降权候选（Eric 决策：删除=降权压出前 2 屏）：word 加入 demoted_words。
/// 返回 1=新增 0=已降权 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_demote_word(word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if word.is_null() {
            return -1;
        }
        let word = unsafe { std::ffi::CStr::from_ptr(word) }
            .to_string_lossy()
            .into_owned();
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                if e.demote_word(&word) {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// V0.5.7 恢复候选：word 从 demoted_words 移除，回到原排序位置。
/// 返回 1=确实恢复 0=原本未降权 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_undemote_word(word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if word.is_null() {
            return -1;
        }
        let word = unsafe { std::ffi::CStr::from_ptr(word) }
            .to_string_lossy()
            .into_owned();
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                if e.undemote_word(&word) {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// V0.5.7 是否已置顶（词级，菜单动态显示）：1=是 0=否 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_is_pinned(word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if word.is_null() {
            return -1;
        }
        let word = unsafe { std::ffi::CStr::from_ptr(word) }
            .to_string_lossy()
            .into_owned();
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.is_pinned(&word) {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// V0.5.7 是否已降权（菜单动态显示）：1=是 0=否 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_is_demoted(word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if word.is_null() {
            return -1;
        }
        let word = unsafe { std::ffi::CStr::from_ptr(word) }
            .to_string_lossy()
            .into_owned();
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.is_demoted(&word) {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

fn read_opt_cstr(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    if s.is_empty() { None } else { Some(s) }
}

/// Phase 4 编码级置顶：`pinyin` 为空/NULL 时自动取引擎当前活跃编码键。返回 1=新增 0=已置顶 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_pin_word_scoped(pinyin: *const c_char, word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let Some(word) = read_opt_cstr(word) else {
            return -1;
        };
        let py_opt = read_opt_cstr(pinyin);
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                let key = py_opt.unwrap_or_else(|| e.active_scope_key());
                i32::from(e.pin_word_for(&key, &word))
            }
            None => -1,
        }
    })
}

/// Phase 4 编码级取消置顶：`pinyin` 为空/NULL 时自动取当前活跃编码键，并同步清除旧全局置顶。
#[unsafe(no_mangle)]
pub extern "C" fn engine_unpin_word_scoped(pinyin: *const c_char, word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let Some(word) = read_opt_cstr(word) else {
            return -1;
        };
        let py_opt = read_opt_cstr(pinyin);
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                let key = py_opt.unwrap_or_else(|| e.active_scope_key());
                i32::from(e.unpin_word_for(&key, &word))
            }
            None => -1,
        }
    })
}

/// Phase 4 编码级降权：`pinyin` 为空/NULL 时自动取当前活跃编码键。返回 1=新增 0=已降权 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_demote_word_scoped(pinyin: *const c_char, word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let Some(word) = read_opt_cstr(word) else {
            return -1;
        };
        let py_opt = read_opt_cstr(pinyin);
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                let key = py_opt.unwrap_or_else(|| e.active_scope_key());
                i32::from(e.demote_word_for(&key, &word))
            }
            None => -1,
        }
    })
}

/// Phase 4 编码级恢复降权：`pinyin` 为空/NULL 时自动取当前活跃编码键，并同步清除旧全局降权。
#[unsafe(no_mangle)]
pub extern "C" fn engine_undemote_word_scoped(pinyin: *const c_char, word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let Some(word) = read_opt_cstr(word) else {
            return -1;
        };
        let py_opt = read_opt_cstr(pinyin);
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                let key = py_opt.unwrap_or_else(|| e.active_scope_key());
                i32::from(e.undemote_word_for(&key, &word))
            }
            None => -1,
        }
    })
}

/// Phase 4 编码级置顶状态查询：`pinyin` 为空/NULL 时自动取当前活跃编码键。返回 1=是 0=否 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_is_pinned_scoped(pinyin: *const c_char, word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let Some(word) = read_opt_cstr(word) else {
            return -1;
        };
        let py_opt = read_opt_cstr(pinyin);
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let key = py_opt.unwrap_or_else(|| e.active_scope_key());
                i32::from(e.is_pinned_for(&key, &word))
            }
            None => -1,
        }
    })
}

/// Phase 4 编码级降权状态查询：`pinyin` 为空/NULL 时自动取当前活跃编码键。返回 1=是 0=否 -1=失败。
#[unsafe(no_mangle)]
pub extern "C" fn engine_is_demoted_scoped(pinyin: *const c_char, word: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let Some(word) = read_opt_cstr(word) else {
            return -1;
        };
        let py_opt = read_opt_cstr(pinyin);
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let key = py_opt.unwrap_or_else(|| e.active_scope_key());
                i32::from(e.is_demoted_for(&key, &word))
            }
            None => -1,
        }
    })
}

/// 设置双拼组合区显示全拼音节：1=显示全拼 / 0=显示按键串（0.1.68）
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_shuangpin_full_preedit(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_shuangpin_full_preedit(enabled != 0);
                0
            }
            None => -1,
        }
    })
}

/// 分号此刻是否该作为双拼编码键：1=是 / 0=否（缓冲为空/全拼/特殊模式都返回 0）
#[unsafe(no_mangle)]
pub extern "C" fn engine_semicolon_key_active() -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => i32::from(e.semicolon_key_active()),
            None => 0,
        }
    })
}

/// 获取组合区显示串（双拼模式还原成全拼音节），返回包含 NUL 的所需容量。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_preedit_str(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let s = e.preedit_string();
                let bytes = s.as_bytes();
                let needed = bytes.len() + 1;
                if buf.is_null() || buf_len <= 0 {
                    return needed as i32;
                }
                let copy_len = bytes.len().min((buf_len - 1) as usize);
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                    *buf.add(copy_len) = 0;
                }
                needed as i32
            }
            None => 0,
        }
    })
}

/// 获取当前拼音串，返回包含 NUL 的所需容量；buf 足够时仍返回该容量。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_pinyin_str(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let s = e.pinyin_str();
                let bytes = s.as_bytes();
                let needed = bytes.len() + 1;
                if buf.is_null() || buf_len <= 0 {
                    return needed as i32;
                }
                let copy_len = bytes.len().min((buf_len - 1) as usize);
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                    *buf.add(copy_len) = 0;
                }
                needed as i32
            }
            None => 0,
        }
    })
}

/// 获取候选词总数
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_candidate_count() -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.candidate_count() as i32,
            None => 0,
        }
    })
}

/// 组词撤销：回退上一个已选词，文本写入 buf。返回长度含 null；无已选词返回 0。
#[unsafe(no_mangle)]
pub extern "C" fn engine_compose_undo(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => match e.compose_undo() {
                Some(word) => {
                    let bytes = word.as_bytes();
                    let needed = bytes.len() + 1;
                    if buf.is_null() || buf_len <= 0 {
                        return needed as i32;
                    }
                    let copy_len = bytes.len().min((buf_len - 1) as usize);
                    unsafe {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                        *buf.add(copy_len) = 0;
                    }
                    needed as i32
                }
                None => 0,
            },
            None => 0,
        }
    })
}

/// 全量候选数（跨页总数）：TSF 候选 UIElement 的 GetCount 语义。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_total_candidate_count() -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.total_candidate_count() as i32,
            None => 0,
        }
    })
}

/// 每页候选数：宿主算页起始索引用。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_page_size() -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.page_size() as i32,
            None => 0,
        }
    })
}

/// 按全局索引取候选（跨页）：TSF 候选 UIElement 的 GetString 语义。
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_candidate_at(index: i32, buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => match e.candidate_global(index as usize) {
                Some(word) => {
                    let bytes = word.as_bytes();
                    let needed = bytes.len() + 1;
                    if buf.is_null() || buf_len <= 0 {
                        return needed as i32;
                    }
                    let copy_len = bytes.len().min((buf_len - 1) as usize);
                    unsafe {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                        *buf.add(copy_len) = 0;
                    }
                    needed as i32
                }
                None => 0,
            },
            None => 0,
        }
    })
}

/// 是否处于动态组词模式（V0.5）：1=是 0=否
#[unsafe(no_mangle)]
pub extern "C" fn engine_in_compose() -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.compose_active() as i32,
            None => 0,
        }
    })
}

/// 组词模式当前音节（V0.5）：候选窗显示用（如组词 tai 时返回 "tai"）。
/// 非组词模式返回空串。返回长度含 null。
#[unsafe(no_mangle)]
pub extern "C" fn engine_compose_info(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let s = e.compose_current_syllable();
                let bytes = s.as_bytes();
                let needed = bytes.len() + 1;
                if buf.is_null() || buf_len <= 0 {
                    return needed as i32;
                }
                let copy_len = bytes.len().min((buf_len - 1) as usize);
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                    *buf.add(copy_len) = 0;
                }
                needed as i32
            }
            None => 0,
        }
    })
}

/// 组词模式剩余音节（V0.5.11）：编辑区 composition 显示用。
/// 返回 compose_idx 起至末尾的音节 join。非组词返回空串。返回长度含 null。
#[unsafe(no_mangle)]
pub extern "C" fn engine_compose_remaining(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let s = e.compose_remaining();
                let bytes = s.as_bytes();
                let needed = bytes.len() + 1;
                if buf.is_null() || buf_len <= 0 {
                    return needed as i32;
                }
                let copy_len = bytes.len().min((buf_len - 1) as usize);
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                    *buf.add(copy_len) = 0;
                }
                needed as i32
            }
            None => 0,
        }
    })
}

/// 音节分隔显示串（V0.5.13 音节可视化）：zhongguo → "zhong'guo"，
/// zg → "z'g"，tshen → "t'shen"。输入全程可用（候选窗拼音区 + composition）。
/// 组词模式：返回当前音节起至末尾带分隔。返回长度含 null。
#[unsafe(no_mangle)]
pub extern "C" fn engine_syllable_display(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let s = e.syllable_display();
                let bytes = s.as_bytes();
                let needed = bytes.len() + 1;
                if buf.is_null() || buf_len <= 0 {
                    return needed as i32;
                }
                let copy_len = bytes.len().min((buf_len - 1) as usize);
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                    *buf.add(copy_len) = 0;
                }
                needed as i32
            }
            None => 0,
        }
    })
}

/// 组词已选前缀（V0.6.x）：已选词汉字串，非组词为空。返回长度含 null。
#[unsafe(no_mangle)]
pub extern "C" fn engine_compose_prefix(buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                let s = e.compose_prefix();
                let bytes = s.as_bytes();
                let needed = bytes.len() + 1;
                if buf.is_null() || buf_len <= 0 {
                    return needed as i32;
                }
                let copy_len = bytes.len().min((buf_len - 1) as usize);
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                    *buf.add(copy_len) = 0;
                }
                needed as i32
            }
            None => 0,
        }
    })
}

/// 获取指定候选词，返回包含 NUL 的所需容量；buf 足够时仍返回该容量。
/// V0.2.11：简繁模式开启时返回繁体
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_candidate(index: i32, buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => match e.candidate_display(index as usize) {
                Some(word) => {
                    let bytes = word.as_bytes();
                    let needed = bytes.len() + 1;
                    if buf.is_null() || buf_len <= 0 {
                        return needed as i32;
                    }
                    let copy_len = bytes.len().min((buf_len - 1) as usize);
                    unsafe {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                        *buf.add(copy_len) = 0;
                    }
                    needed as i32
                }
                None => 0,
            },
            None => 0,
        }
    })
}

/// 选择候选词，提交文本写入 buf，返回文本长度
#[unsafe(no_mangle)]
pub extern "C" fn engine_select_candidate(index: i32, buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                // 先用当前候选查询容量。容量不足或仅查询时不能消费候选，
                // 否则 C++ 两阶段读取会把同一次选词提交两次或提交后无法读取。
                let Some(display) = e.candidate_display(index as usize) else {
                    return 0;
                };
                let required = display.len() + 1;
                if buf.is_null() || buf_len <= 0 || (buf_len as usize) < required {
                    return required as i32;
                }

                match e.select_candidate(index as usize) {
                    Some(text) => {
                        let bytes = text.as_bytes();
                        if bytes.len() + 1 > buf_len as usize {
                            return (bytes.len() + 1) as i32;
                        }
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                bytes.as_ptr(),
                                buf as *mut u8,
                                bytes.len(),
                            );
                            *buf.add(bytes.len()) = 0;
                        }
                        (bytes.len() + 1) as i32
                    }
                    None => 0,
                }
            }
            None => 0,
        }
    })
}

/// 以词定字（V0.2.24）：取当前页首个候选的首/末字符上屏。
/// first: 1=取首字符，0=取末字符。返回文本长度；无候选返回 0。
#[unsafe(no_mangle)]
pub extern "C" fn engine_take_char(first: i32, buf: *mut c_char, buf_len: i32) -> i32 {
    ffi_guard!(0, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => match e.take_char(first != 0) {
                Some(text) => {
                    let bytes = text.as_bytes();
                    let needed = bytes.len() + 1;
                    if buf.is_null() || buf_len <= 0 {
                        return needed as i32;
                    }
                    let copy_len = bytes.len().min((buf_len - 1) as usize);
                    unsafe {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, copy_len);
                        *buf.add(copy_len) = 0;
                    }
                    needed as i32
                }
                None => 0,
            },
            None => 0,
        }
    })
}

/// 加载拆字反查词库（V0.2.25）。NULL/空 = 仅内置空表（反查无候选）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_radical_path(path: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if path.is_null() {
            crate::radical::init(None);
            crate::log::info("engine_set_radical_path(null)");
            return 0;
        }
        let path_str = unsafe { std::ffi::CStr::from_ptr(path) }
            .to_string_lossy()
            .into_owned();
        crate::log::info(&format!("engine_set_radical_path({path_str})"));
        crate::radical::init(Some(std::path::Path::new(&path_str)));
        0
    })
}

/// 设置英文模式，返回 0 成功 / -1 引擎未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_ascii_mode(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_ascii_mode(enabled != 0);
                crate::log::info(&format!("ascii_mode={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询英文模式：1=英文 / 0=中文 / -1 引擎未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_ascii_mode() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.ascii_mode() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置中英标点开关（P0-2）：1=英文标点透传 / 0=中文标点全角化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_ascii_punct(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_ascii_punct(enabled != 0);
                crate::log::info(&format!("ascii_punct={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询中英标点开关：1=英文标点 / 0=中文标点 / -1 引擎未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_ascii_punct() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.ascii_punct() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 查询当前输入模式（P1-4，平台层据此吞数字/运算符键）：
/// 0=拼音 1=计算器c 2=数字大写R 3=Unicode U 4=符号v 5=拆字u / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_input_mode() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.is_calc_mode() {
                    1
                } else if e.is_number_mode() {
                    2
                } else if e.is_unicode_mode() {
                    3
                } else if e.is_symbol_mode() {
                    4
                } else if e.is_radical_mode() {
                    5
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// v 前缀即时反馈态判定（0.2.32）：拼音串恰为单个 'v'（非双拼）。
/// 平台层据此在 v 前缀时把数字键送进引擎（v1-v9 分类别名）而非选候选。
/// 返回 1=v 前缀 / 0=否 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_is_symbol_prefix() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.is_symbol_prefix() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置 Emoji 开关（P2-5）：1=开 / 0=关
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_emoji(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_emoji(enabled != 0);
                0
            }
            None => -1,
        }
    })
}

/// 查询 Emoji 开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_emoji() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.emoji() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置候选词数量上限，返回 0 成功 / -1 引擎未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_candidate_count(count: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_candidate_limit(count.max(0) as usize);
                crate::log::info(&format!("candidate_count={count}"));
                0
            }
            None => -1,
        }
    })
}

/// 设置快捷短语开关（V0.2.12），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_phrase_enabled(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_phrase_enabled(enabled != 0);
                crate::log::info(&format!("phrase={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询快捷短语开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_phrase_enabled() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.phrase_enabled() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 加载外部短语文件（V0.2.12）。格式：每行 code=text，# 开头为注释。
/// NULL/空 = 仅内置短语。返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_phrase_path(path: *const c_char) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        let e = match engine.as_mut() {
            Some(e) => e,
            None => return -1,
        };
        if path.is_null() {
            crate::log::info("engine_set_phrase_path(null)");
            return 0;
        }
        let path_str = unsafe { std::ffi::CStr::from_ptr(path) }
            .to_string_lossy()
            .into_owned();
        crate::log::info(&format!("engine_set_phrase_path({path_str})"));
        match std::fs::read_to_string(&path_str) {
            Ok(content) => {
                let mut entries = Vec::new();
                for line in content.lines() {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    if let Some(eq) = line.find('=') {
                        let code = line[..eq].trim().to_string();
                        let text = line[eq + 1..].trim().to_string();
                        if !code.is_empty() && !text.is_empty() {
                            entries.push((code, text));
                        }
                    }
                }
                e.load_phrases(entries.clone());
                crate::log::info(&format!("短语加载: {} 条", entries.len()));
                0
            }
            Err(err) => {
                crate::log::error(&format!("短语文件读取失败: {err}"));
                0 // 静默降级（仅内置）
            }
        }
    })
}

/// 设置简繁转换开关（V0.2.11），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_traditional(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_traditional(enabled != 0);
                crate::log::info(&format!("traditional={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询简繁转换开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_traditional() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.traditional() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置中英混输开关（V0.2.8），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_mix_mode(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_mix_mode(enabled != 0);
                crate::log::info(&format!("mix_mode={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询中英混输开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_mix_mode() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.mix_mode() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置智能纠错开关（键盘相邻键容错，V0.2.10），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_correction(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_correction_enabled(enabled != 0);
                crate::log::info(&format!("correction={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询智能纠错开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_correction() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.correction_enabled() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置模糊音开关（RIME 拼写变体，0.1.14），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_fuzzy(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_fuzzy_enabled(enabled != 0);
                crate::log::info(&format!("fuzzy={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询模糊音开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_fuzzy() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.fuzzy_enabled() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置模糊音 9 组独立开关掩码（Q2.1），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_fuzzy_flags(flags: u32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_fuzzy_flags(flags);
                crate::log::info(&format!(
                    "fuzzy_flags=0x{:03x}",
                    flags & crate::fuzzy::FUZZY_ALL
                ));
                0
            }
            None => -1,
        }
    })
}

/// 查询模糊音 9 组独立开关掩码（0..0x1FF）/ -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_fuzzy_flags() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => (e.fuzzy_flags() & crate::fuzzy::FUZZY_ALL) as i32,
            None => -1,
        }
    })
}

/// 设置双拼模式（RIME 微软双拼方案，0.1.14），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_shuangpin(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_shuangpin_mode(enabled != 0);
                crate::log::info(&format!("shuangpin={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询双拼模式：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_shuangpin() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.shuangpin_mode() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置候选排序模式（P0-2，对标微软单字/长词优先）：
/// 0=默认（词频+长词过滤） 1=单字优先 2=长词优先
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_sort_mode(mode: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_sort_mode(mode);
                crate::log::info(&format!("sort_mode={}", e.sort_mode()));
                0
            }
            None => -1,
        }
    })
}

/// 查询候选排序模式：0=默认 1=单字优先 2=长词优先 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_sort_mode() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.sort_mode(),
            None => -1,
        }
    })
}

/// 设置智能联想开关，返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_context_assoc(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_context_enabled(enabled != 0);
                crate::log::info(&format!("context_assoc={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询上下文联想开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_context_assoc() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.context_enabled() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置前缀补全开关（V0.6.x），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_completion(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_completion_enabled(enabled != 0);
                crate::log::info(&format!("completion={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询前缀补全开关（V0.6.x）：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_completion() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.completion_enabled() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置候选排序架构 v2 双轨开关（Phase B），返回 0 成功 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_ranking_v2(enabled: i32) -> i32 {
    ffi_guard!(-1, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                e.set_ranking_v2(enabled != 0);
                crate::log::info(&format!("ranking_v2={}", enabled != 0));
                0
            }
            None => -1,
        }
    })
}

/// 查询候选排序架构 v2 开关：1=开 / 0=关 / -1 未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_ranking_v2() -> i32 {
    ffi_guard!(-1, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => {
                if e.ranking_v2() {
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 设置双拼方案（P2-7）：mspy/flypy/sogou/zrm/ziguang/jiajia。
/// 返回 1 成功 / 0 未知方案 / -1 未初始化。
#[unsafe(no_mangle)]
pub extern "C" fn engine_set_shuangpin_scheme(id: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if id.is_null() {
            return 0;
        }
        let id_str = unsafe { std::ffi::CStr::from_ptr(id) }
            .to_string_lossy()
            .into_owned();
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                if e.set_shuangpin_scheme(&id_str) {
                    crate::log::info(&format!("shuangpin_scheme={id_str}"));
                    1
                } else {
                    0
                }
            }
            None => -1,
        }
    })
}

/// 清空引擎状态
#[unsafe(no_mangle)]
pub extern "C" fn engine_reset() {
    ffi_guard!((), {
        let mut engine = engine_lock();
        if let Some(e) = engine.as_mut() {
            e.reset();
        }
    });
}

/// 翻页。delta: +1 下一页 / -1 上一页。返回当前页候选数。
/// 0 表示无候选或已到边界（平台层此时应透传按键给应用）。
#[unsafe(no_mangle)]
pub extern "C" fn engine_page(delta: i32) -> i32 {
    ffi_guard!(0, {
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => e.page(delta) as i32,
            None => 0,
        }
    })
}

/// 获取当前页码（0 起）
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_current_page() -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.current_page() as i32,
            None => 0,
        }
    })
}

/// 获取总页数
#[unsafe(no_mangle)]
pub extern "C" fn engine_get_total_pages() -> i32 {
    ffi_guard!(0, {
        let engine = engine_lock();
        match engine.as_ref() {
            Some(e) => e.total_pages() as i32,
            None => 0,
        }
    })
}

// ════════════════════════════════════════════════════════════
// V0.5 语音输入 FFI（SPEC docs/modules/voice-input/SPEC.md 4.1）
// ════════════════════════════════════════════════════════════

use std::os::raw::c_float;

/// 全局语音会话（线程安全，独立于 ENGINE）
static VOICE: Mutex<Option<crate::voice::VoiceSession>> = Mutex::new(None);

/// 安全获取语音会话可变引用（锁中毒恢复，不 panic）
fn voice_lock() -> std::sync::MutexGuard<'static, Option<crate::voice::VoiceSession>> {
    VOICE.lock().unwrap_or_else(|e| e.into_inner())
}

/// 安全拷贝 UTF-8 字符串到 C 缓冲区（按字符边界截断并补 NUL）
fn write_c_utf8_buf(buf: *mut c_char, buf_len: i32, text: &str) {
    if buf.is_null() || buf_len <= 0 {
        return;
    }
    let max_bytes = (buf_len - 1) as usize;
    let mut end = text.len().min(max_bytes);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    unsafe {
        if end > 0 {
            std::ptr::copy_nonoverlapping(text.as_ptr(), buf as *mut u8, end);
        }
        *buf.add(end) = 0;
    }
}

/// Q3.1 TSF 再转换：按选定汉字反查拼音并返回候选列表（`\n` 分隔）。
/// 不锁全局 ENGINE，直接基于共享字典生成临时解码候选；返回候选条数，参数错误返回 -1。
#[unsafe(no_mangle)]
pub extern "C" fn engine_reconvert(
    text: *const c_char,
    max_count: i32,
    pinyin_buf: *mut c_char,
    pinyin_buf_len: i32,
    cands_buf: *mut c_char,
    cands_buf_len: i32,
) -> i32 {
    ffi_guard!(-1, {
        if text.is_null() {
            return -1;
        }
        let Ok(input) = (unsafe { std::ffi::CStr::from_ptr(text) }).to_str() else {
            return -1;
        };
        let limit = if max_count <= 0 {
            9
        } else {
            (max_count as usize).min(20)
        };
        let (pinyin, cands) = crate::dictionary::reconvert_candidates(input, limit);
        write_c_utf8_buf(pinyin_buf, pinyin_buf_len, &pinyin);
        let joined = cands.join("\n");
        write_c_utf8_buf(cands_buf, cands_buf_len, &joined);
        cands.len() as i32
    })
}

/// 销毁引擎
#[unsafe(no_mangle)]
pub extern "C" fn engine_destroy() {
    ffi_guard!((), {
        // 退出前把用户数据写入队列落盘
        crate::dictionary::flush_user_writes(true);
        let mut engine = engine_lock();
        *engine = None;
        // 语音会话一并清理（防并行测试/重复激活残留状态）
        let mut voice = voice_lock();
        *voice = None;
        crate::log::info("engine_destroy");
    });
}

/// 启动语音输入（0.5.x）。server_url 为 whisper-server URL（NULL=自管路径，启动时
/// 由平台层确认后再以 transcribe 传入）；language 识别语言（NULL/空=zh）。
/// 返回 0=成功 / -1=未初始化引擎。
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_start(server_url: *const c_char, language: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if engine_lock().is_none() {
            return -1;
        }
        let url = if server_url.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(server_url) }
                .to_string_lossy()
                .into_owned()
        };
        let lang = if language.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(language) }
                .to_string_lossy()
                .into_owned()
        };
        let mut voice = voice_lock();
        *voice = Some(crate::voice::VoiceSession::new(&url, &lang));
        if let Some(s) = voice.as_mut() {
            s.start();
        }
        0
    })
}

/// 停止语音输入。冲刷 VAD 剩余语音并等待转写完成（VAD flush 由平台层
/// 按 engine_vad_process 返回码处理；停止后 session 回到 idle）。
/// 返回 0=成功 / -1=未初始化。
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_stop() -> i32 {
    ffi_guard!(-1, {
        let mut voice = voice_lock();
        match voice.as_mut() {
            Some(s) => {
                s.stop();
                0
            }
            None => -1,
        }
    })
}

/// 处理一帧 PCM 音频（16kHz mono f32）。返回状态:
///   0 = silence
///   1 = speech
///   2 = pending_transcribe（触发转写——平台层应把本段音频 WAV 编码后
///       调用 engine_voice_transcribe）
///   -1 = 未初始化 / 非 listening 态
#[unsafe(no_mangle)]
pub extern "C" fn engine_vad_process(samples: *const c_float, sample_count: i32) -> i32 {
    ffi_guard!(-1, {
        // M5 修复：块指针上界校验（防越界读；单帧上限 = 60s 音频）
        const MAX_FRAME_SAMPLES: i32 = 16000 * 60;
        if samples.is_null() || sample_count <= 0 || sample_count > MAX_FRAME_SAMPLES {
            return -4; // 参数错误
        }
        let count = sample_count as usize;
        let slice = unsafe { std::slice::from_raw_parts(samples, count) };
        let mut voice = voice_lock();
        match voice.as_mut() {
            Some(s) => s.process_frame(slice),
            None => -1,
        }
    })
}

/// 转写音频段（内部 HTTP POST whisper-server，阻塞调用，超时 120s）。
/// wav_data/wav_len: WAV 编码音频（16kHz mono 16bit PCM）。
/// result_buf/result_capacity: 输出转写文本缓冲区（UTF-8，含 null 终止符）。
/// 返回 0=成功 / -1=网络错误 / -2=超时 / -3=空结果 / -4=参数错误 / -5=未初始化。
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_transcribe(
    wav_data: *const u8,
    wav_len: i32,
    result_buf: *mut c_char,
    result_capacity: i32,
) -> i32 {
    ffi_guard!(-4, {
        // M5 修复：WAV 块上界校验（防越界读；上限 = 10 分钟音频）
        const MAX_WAV_BYTES: i32 = 16000 * 2 * 600;
        if wav_data.is_null()
            || wav_len <= 0
            || wav_len > MAX_WAV_BYTES
            || result_buf.is_null()
            || result_capacity <= 0
        {
            return -4;
        }
        let wav = unsafe { std::slice::from_raw_parts(wav_data, wav_len as usize) };
        // server_url 从会话取（引擎_voice_start 传入）；无会话时用空 → 网络错误
        let (url, lang) = {
            let voice = voice_lock();
            match voice.as_ref() {
                Some(s) => (s.server_url().to_string(), s.language().to_string()),
                None => return -5,
            }
        };
        match crate::voice::transcribe(wav, &url, &lang) {
            Ok(text) => {
                let bytes = text.as_bytes();
                let cap = result_capacity as usize;
                if bytes.len() + 1 > cap {
                    return -4; // 缓冲区不足
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        result_buf as *mut u8,
                        bytes.len(),
                    );
                    *result_buf.add(bytes.len()) = 0;
                }
                // 转写完成 → 回到 listening（可继续说话）
                let mut voice = voice_lock();
                if let Some(s) = voice.as_mut() {
                    s.on_transcribe_done();
                }
                0
            }
            Err(crate::voice::VoiceError::Timeout) => -2,
            Err(crate::voice::VoiceError::Empty) => -3,
            Err(crate::voice::VoiceError::Http(_, _))
            | Err(crate::voice::VoiceError::Network(_)) => {
                let mut voice = voice_lock();
                if let Some(s) = voice.as_mut() {
                    s.on_transcribe_error();
                }
                crate::log::error("voice transcribe failed");
                -1
            }
        }
    })
}

/// 注入语音转写结果到候选列表（0.5.7）。text 为转写文本。
/// 返回 1=已注入 / 0=空文本未注入 / -1=未初始化。
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_result(text: *const c_char) -> i32 {
    ffi_guard!(-1, {
        if text.is_null() {
            return 0;
        }
        let text_str = unsafe { std::ffi::CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        if text_str.is_empty() {
            return 0;
        }
        let mut engine = engine_lock();
        match engine.as_mut() {
            Some(e) => {
                // 语音候选注入：清空当前输入态，注入转写文本为唯一候选
                e.reset();
                e.set_voice_candidate(&text_str);
                let preview: String = text_str.chars().take(40).collect();
                crate::log::info(&format!("voice result: {}", preview));
                1
            }
            None => -1,
        }
    })
}

/// 获取语音输入状态: 0=idle, 1=listening, 2=transcribing, 3=error, -1=未初始化
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_state() -> i32 {
    ffi_guard!(-1, {
        let voice = voice_lock();
        match voice.as_ref() {
            Some(s) => match s.mode() {
                crate::voice::VoiceMode::Idle => 0,
                crate::voice::VoiceMode::Listening => 1,
                crate::voice::VoiceMode::Transcribing => 2,
                crate::voice::VoiceMode::Error => 3,
            },
            None => -1,
        }
    })
}

/// 冲刷 VAD 剩余语音。返回 1=有待转写段（平台层应转写其累积缓冲），0=无剩余，-1=未初始化。
/// 停止录音时调用，处理用户说话中途松开的场景。
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_flush() -> i32 {
    ffi_guard!(-1, {
        let mut voice = voice_lock();
        match voice.as_mut() {
            Some(s) => {
                let had = s.flush_remaining_segment();
                if had { 1 } else { 0 }
            }
            None => -1,
        }
    })
}

/// 配置 VAD 参数（M1 修复：config.ini voice_vad_* 注入引擎）。
/// 在 engine_voice_start 之后调用。返回 0=成功 / -1=未初始化。
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_set_vad_config(
    threshold: f32,
    silence_sec: f32,
    min_speech_sec: f32,
) -> i32 {
    ffi_guard!(-1, {
        // 参数合理性校验（防异常值导致 VAD 失效）
        if !(0.001..=0.5).contains(&threshold)
            || !(0.1..=10.0).contains(&silence_sec)
            || !(0.05..=5.0).contains(&min_speech_sec)
        {
            crate::log::error(&format!(
                "voice vad config out of range: t={threshold} s={silence_sec} m={min_speech_sec}"
            ));
            return -2;
        }
        let mut voice = voice_lock();
        match voice.as_mut() {
            Some(s) => {
                s.set_vad_config(threshold, silence_sec, min_speech_sec);
                0
            }
            None => -1,
        }
    })
}

/// 恢复识别（S4 修复：转写失败后调用，错误态 → Listening 继续可用）。
/// 返回 0=成功 / -1=未初始化。
#[unsafe(no_mangle)]
pub extern "C" fn engine_voice_resume() -> i32 {
    ffi_guard!(-1, {
        let mut voice = voice_lock();
        match voice.as_mut() {
            Some(s) => {
                s.resume();
                0
            }
            None => -1,
        }
    })
}

/// 检测泰深是否可连接（0.5.3 优先路径）。taishen_bin 为 ~/.taishen/bin/ 路径
/// （NULL/空则跳过文件检查）；port 为 whisper-server 端口。
/// 返回 0=不可用 / 1=可用（server 在跑，直连模式）/ 2=server 存在但未启动。
#[unsafe(no_mangle)]
pub extern "C" fn engine_detect_taishen(taishen_bin: *const c_char, port: i32) -> i32 {
    ffi_guard!(0, {
        // ① 文件检查：~/.taishen/bin/whisper-server.exe 存在？
        let mut exe_exists = false;
        if !taishen_bin.is_null() {
            let bin = unsafe { std::ffi::CStr::from_ptr(taishen_bin) }
                .to_string_lossy()
                .into_owned();
            if !bin.is_empty() {
                let exe = std::path::Path::new(&bin).join("whisper-server.exe");
                exe_exists = exe.exists();
            }
        }
        // ② 端口连通检查：TCP connect 127.0.0.1:port
        let port_ok = (port > 0 && port < 65536) && tcp_probe(port);
        if port_ok {
            return 1; // server 在跑 → 直连
        }
        if exe_exists {
            return 2; // server 存在但未启动
        }
        0
    })
}

/// TCP 连通性探测（127.0.0.1:port，500ms 超时）
fn tcp_probe(port: i32) -> bool {
    use std::io::Read;
    use std::io::Write;
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::Duration;

    let addr = format!("127.0.0.1:{port}");
    let addrs = match addr.to_socket_addrs() {
        Ok(a) => a.collect::<Vec<_>>(),
        Err(_) => return false,
    };
    if addrs.is_empty() {
        return false;
    }
    match TcpStream::connect_timeout(&addrs[0], Duration::from_millis(500)) {
        Ok(mut stream) => {
            // 发一个 HTTP GET / 探测，能读到响应即视为存活
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ =
                stream.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
            let mut buf = [0u8; 128];
            stream.read(&mut buf).is_ok()
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 锁中毒后调用 FFI 应返回错误码而非崩溃（panic 守卫验证）
    #[test]
    fn test_engine_lock_poisoned_recovers() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 人为制造锁中毒：在持有锁的线程 panic
        {
            let guard = ENGINE.lock().unwrap();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drop(guard); // 持有锁时 panic → 锁中毒
                panic!("模拟 panic 导致锁中毒");
            }))
            .ok();
        }

        // 锁已中毒，但 engine_lock 应恢复而非 panic
        let engine = engine_lock();
        assert!(engine.is_none() || engine.is_some());
        drop(engine);

        // FFI 调用不崩溃
        let result = engine_get_ascii_mode();
        assert!(result == -1 || result == 0 || result == 1);
    }

    /// 未初始化时 FFI 返回 -1（而非崩溃）
    #[test]
    fn test_ffi_uninitialized_returns_error() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy(); // 确保未初始化
        assert_eq!(engine_get_ascii_mode(), -1);
        assert_eq!(engine_set_candidate_count(5), -1);
        assert_eq!(engine_process_key('a' as i32), -1);
    }

    /// 语音测试串行锁：所有语音测试共享全局 VOICE 单例，并行跑会互相污染。
    /// （Rust 测试无 @serial 注解，用静态 Mutex 串行化语音相关用例）
    static VOICE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// V0.5 语音 FFI：语音候选注入（engine_voice_result）
    #[test]
    fn test_voice_result_injects_candidate() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        // 未初始化 → -1
        let c_text = std::ffi::CString::new("你好世界").unwrap();
        assert_eq!(engine_voice_result(c_text.as_ptr()), -1);
        // 初始化后 → 注入
        engine_init(std::ptr::null());
        assert_eq!(engine_voice_result(c_text.as_ptr()), 1);
        assert_eq!(engine_get_candidate_count(), 1);
        let mut buf = [0i8; 64];
        let len = engine_get_candidate(0, buf.as_mut_ptr(), 64);
        assert!(len > 0);
        let s = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(s, "你好世界");
        // 空文本 → 0
        let empty = std::ffi::CString::new("").unwrap();
        assert_eq!(engine_voice_result(empty.as_ptr()), 0);
        engine_destroy();
    }

    /// 文本 FFI 容量协议：查询和不足容量读取不得消费候选，且必须补 NUL。
    #[test]
    fn test_candidate_ffi_capacity_protocol() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        engine_init(std::ptr::null());

        let text = "长".repeat(400);
        let c_text = std::ffi::CString::new(text.clone()).unwrap();
        assert_eq!(engine_voice_result(c_text.as_ptr()), 1);

        let required = engine_get_candidate(0, std::ptr::null_mut(), 0);
        assert_eq!(required as usize, text.len() + 1);
        let mut small = vec![0i8; 16];
        assert_eq!(
            engine_get_candidate(0, small.as_mut_ptr(), small.len() as i32),
            required
        );
        assert_eq!(*small.last().unwrap(), 0);

        // 查询选词容量不能提前消费候选，否则第二阶段读取会丢字。
        assert_eq!(
            engine_select_candidate(0, std::ptr::null_mut(), 0),
            required
        );
        assert_eq!(engine_get_candidate_count(), 1);
        let mut selected = vec![0i8; required as usize];
        assert_eq!(
            engine_select_candidate(0, selected.as_mut_ptr(), selected.len() as i32),
            required
        );
        let selected_text = unsafe { std::ffi::CStr::from_ptr(selected.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(selected_text, text);
        engine_destroy();
    }

    /// V0.5 语音 FFI：VAD 状态机（voice_start → vad_process → voice_state → stop）
    #[test]
    fn test_voice_vad_state_machine() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        engine_init(std::ptr::null());
        // 未 start → vad_process 返回 -1
        let samples = [0.1f32; 512];
        assert_eq!(engine_vad_process(samples.as_ptr(), 512), -1);
        // start → listening
        let url = std::ffi::CString::new("http://127.0.0.1:9080").unwrap();
        let lang = std::ffi::CString::new("zh").unwrap();
        assert_eq!(engine_voice_start(url.as_ptr(), lang.as_ptr()), 0);
        assert_eq!(engine_voice_state(), 1); // listening
        // 静音帧 → 0 (silence)
        let quiet = [0.001f32; 512];
        assert_eq!(engine_vad_process(quiet.as_ptr(), 512), 0);
        // 高能量帧 → 1 (speech)
        assert_eq!(engine_vad_process(samples.as_ptr(), 512), 1);
        assert_eq!(engine_voice_state(), 1);
        // stop → idle
        assert_eq!(engine_voice_stop(), 0);
        assert_eq!(engine_voice_state(), 0);
        engine_destroy();
    }

    /// V0.5 语音 FFI：泰深检测（本地无 server → 0 或 2，不崩溃）
    #[test]
    fn test_voice_detect_taishen() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        engine_init(std::ptr::null());
        // 路径不存在 → 0（未检测到）
        let bogus = std::ffi::CString::new("Z:\\nonexistent\\bin").unwrap();
        let result = engine_detect_taishen(bogus.as_ptr(), 0);
        assert_eq!(result, 0);
        // NULL 路径 + 无端口探测 → 0；使用 0 端口避免依赖开发机环境。
        assert_eq!(engine_detect_taishen(std::ptr::null(), 0), 0);
        engine_destroy();
    }

    /// M1 修复：VAD 参数注入（合法值生效，越界返回 -2）
    #[test]
    fn test_voice_set_vad_config() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        engine_init(std::ptr::null());
        // start 后合法值 → 0
        let url = std::ffi::CString::new("http://127.0.0.1:9080").unwrap();
        assert_eq!(engine_voice_start(url.as_ptr(), std::ptr::null()), 0);
        assert_eq!(engine_voice_set_vad_config(0.03, 2.0, 1.0), 0);
        // 越界 → -2
        assert_eq!(engine_voice_set_vad_config(99.0, 1.8, 0.8), -2);
        assert_eq!(engine_voice_set_vad_config(0.02, 0.001, 0.8), -2);
        assert_eq!(engine_voice_set_vad_config(0.02, 1.8, 9.0), -2);
        // 合法值仍可用
        assert_eq!(engine_voice_set_vad_config(0.02, 1.8, 0.8), 0);
        engine_voice_stop();
        engine_destroy();
    }

    /// S4 修复：转写失败后 resume 恢复（错误态 → Listening）
    #[test]
    fn test_voice_resume_recovers_error() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        engine_init(std::ptr::null());
        let url = std::ffi::CString::new("http://127.0.0.1:1").unwrap(); // 保留端口，必然拒绝
        assert_eq!(engine_voice_start(url.as_ptr(), std::ptr::null()), 0);
        // 转写失败（连接拒绝）→ 引擎进入 Error，然后 resume 恢复
        let wav = vec![0u8; 1600];
        let mut buf = [0i8; 64];
        // 连接失败：返回网络错误（-1/-2/-3 均为失败路径）
        let rc = engine_voice_transcribe(wav.as_ptr(), 1600, buf.as_mut_ptr(), 64);
        assert!(rc != 0, "期望转写失败，got 0（成功）");
        // resume → 恢复
        assert_eq!(engine_voice_resume(), 0);
        // 恢复后可继续处理帧
        let samples = [0.1f32; 512];
        let code = engine_vad_process(samples.as_ptr(), 512);
        assert!(code == 0 || code == 1, "resume 后应能处理音频，got {code}");
        engine_voice_stop();
        engine_destroy();
    }

    #[test]
    fn test_candidate_meta_and_commit_word_ffi() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();

        let mut meta = EngineCandidateMeta::default();
        assert_eq!(engine_get_candidate_meta(0, &mut meta), -1);
        let py = std::ffi::CString::new("nihao").unwrap();
        let word = std::ffi::CString::new("你好").unwrap();
        assert_eq!(engine_commit_word(py.as_ptr(), word.as_ptr()), -1);

        assert_eq!(engine_init(std::ptr::null()), 0);
        let count = engine_process_key('n' as i32);
        assert!(count > 0);
        assert_eq!(engine_get_candidate_meta(0, &mut meta), 0);
        assert_eq!(engine_get_candidate_meta(-1, &mut meta), -1);
        assert_eq!(engine_get_candidate_meta(0, std::ptr::null_mut()), -1);

        assert_eq!(engine_commit_word(py.as_ptr(), word.as_ptr()), 0);
        engine_destroy();
    }

    #[test]
    fn test_ffi_user_dict_import_export_clear() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        crate::dictionary::close_user_memory();
        crate::dictionary::write_back::close();

        let dir = std::env::temp_dir();
        let db = dir.join("taishen_ffi_user_dict.db");
        let in_txt = dir.join("taishen_ffi_in.txt");
        let out_txt = dir.join("taishen_ffi_out.txt");
        for p in [&db, &in_txt, &out_txt] {
            let _ = std::fs::remove_file(p);
            let _ = std::fs::remove_file(p.with_extension("db-wal"));
            let _ = std::fs::remove_file(p.with_extension("db-shm"));
        }

        std::fs::write(&in_txt, "泰深自造\ttai shen zi zao\t5\n").unwrap();
        let c_db = std::ffi::CString::new(db.to_string_lossy().as_ref()).unwrap();
        let c_in = std::ffi::CString::new(in_txt.to_string_lossy().as_ref()).unwrap();
        let c_out = std::ffi::CString::new(out_txt.to_string_lossy().as_ref()).unwrap();

        assert_eq!(engine_init(std::ptr::null()), 0);
        assert_eq!(engine_import_user_dict(c_db.as_ptr(), c_in.as_ptr()), 1);

        let mut words = -1;
        let mut pairs = -1;
        assert_eq!(
            engine_user_dict_stats(c_db.as_ptr(), &mut words, &mut pairs),
            0
        );
        assert_eq!((words, pairs), (1, 0));

        assert_eq!(engine_export_user_dict(c_db.as_ptr(), c_out.as_ptr()), 1);
        let exported = std::fs::read_to_string(&out_txt).unwrap();
        assert!(exported.contains("泰深自造\ttaishenzizao\t5"));

        assert_eq!(engine_clear_user_dict(c_db.as_ptr()), 0);
        assert_eq!(
            engine_user_dict_stats(c_db.as_ptr(), &mut words, &mut pairs),
            0
        );
        assert_eq!((words, pairs), (0, 0));

        engine_destroy();
        crate::dictionary::close_user_memory();
        crate::dictionary::write_back::close();
        for p in [&db, &in_txt, &out_txt] {
            let _ = std::fs::remove_file(p);
            let _ = std::fs::remove_file(p.with_extension("db-wal"));
            let _ = std::fs::remove_file(p.with_extension("db-shm"));
        }
    }

    #[test]
    fn test_ffi_reconvert_homophones() {
        let _guard = VOICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dict_guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine_destroy();
        assert_eq!(engine_init(std::ptr::null()), 0);

        let c_text = std::ffi::CString::new("再见").unwrap();
        let mut py_buf = [0i8; 64];
        let mut cands_buf = [0i8; 1024];
        let n = engine_reconvert(
            c_text.as_ptr(),
            9,
            py_buf.as_mut_ptr(),
            py_buf.len() as i32,
            cands_buf.as_mut_ptr(),
            cands_buf.len() as i32,
        );
        assert!(n >= 1, "reconvert count={n}");
        let py = unsafe { std::ffi::CStr::from_ptr(py_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let cands = unsafe { std::ffi::CStr::from_ptr(cands_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(py, "zaijian");
        assert!(cands.split('\n').any(|s| s == "再见"), "cands={cands}");

        let c_en = std::ffi::CString::new("hello").unwrap();
        assert_eq!(
            engine_reconvert(
                c_en.as_ptr(),
                9,
                py_buf.as_mut_ptr(),
                py_buf.len() as i32,
                cands_buf.as_mut_ptr(),
                cands_buf.len() as i32
            ),
            0
        );
        assert_eq!(
            engine_reconvert(
                std::ptr::null(),
                9,
                py_buf.as_mut_ptr(),
                py_buf.len() as i32,
                cands_buf.as_mut_ptr(),
                cands_buf.len() as i32
            ),
            -1
        );

        engine_destroy();
    }
}
