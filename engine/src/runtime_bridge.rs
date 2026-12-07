//! S0.5-5 / S0.5-6 服务端运行时过渡桥接（供 `taishen_server.exe` 与测试调用 `crates/runtime`）。
//!
//! 原因：在 S1-6 拆除 `taishen_engine` 之前，`taishen_server.exe` 只能链接一份含 `std` 的 Rust
//! `staticlib`（链接两份会产生 `__rust_alloc` LNK2005 冲突）。本模块将 `crates/runtime` 的
//! Windows `classify.bin` 编译、`EditState` postcard 编码与同步 classify 回退暴露为极薄 C FFI，
//! 不含任何语义逻辑，待 S1-6 `taishen_server` 切换为直接链接 `crates/runtime` 时随 `engine` 一并退役。

use core::ptr;
use core::slice;

use runtime::ClassifyConfig;
use runtime::protocol::{CapsMode, EditState, KeyVerdict, ModeBits, Mods, PunctState, SpecialMode};

/// 与 C++ `ServerClassifyConfigC` 逐字段对齐的 POD 配置结构（仅含 `affects_classify = true` 键）。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ServerClassifyConfigC {
    pub key_toggle_ascii_ctrl_space: u8,
    pub key_toggle_ascii_shift: u8,
    pub key_toggle_fullwidth: u8,
    pub key_toggle_punct: u8,
    pub key_toggle_traditional: u8,
    pub page_comma_period: u8,
    pub page_minus_equal: u8,
    pub page_brackets: u8,
    pub page_numpad: u8,
    pub pair_punct: u8,
}

impl From<ServerClassifyConfigC> for ClassifyConfig {
    fn from(c: ServerClassifyConfigC) -> Self {
        Self {
            key_toggle_ascii_ctrl_space: c.key_toggle_ascii_ctrl_space != 0,
            key_toggle_ascii_shift: c.key_toggle_ascii_shift != 0,
            key_toggle_fullwidth: c.key_toggle_fullwidth,
            key_toggle_punct: c.key_toggle_punct,
            key_toggle_traditional: c.key_toggle_traditional,
            page_comma_period: c.page_comma_period != 0,
            page_minus_equal: c.page_minus_equal != 0,
            page_brackets: c.page_brackets != 0,
            page_numpad: c.page_numpad != 0,
            pair_punct: c.pair_punct != 0,
        }
    }
}

/// 与 C++ `ServerEditStateC` 逐字段对齐的 `EditState` C 视图。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ServerEditStateC {
    pub buffer_utf8: *const u8,
    pub buffer_utf8_len: usize,
    pub cursor: u8,
    pub mode_bits: u16,
    pub special: u8,
    pub semicolon_active: u8,
    pub in_compose: u8,
    pub page_len: u8,
    pub double_quote_open: u8,
    pub single_quote_open: u8,
    pub after_digit: u8,
    pub page_cursor: u16,
    pub memory_epoch: u64,
    pub view_rev: u64,
    pub last_ts_ms: u64,
}

fn export_owned_bytes(bytes: Vec<u8>, out_ptr: *mut *mut u8, out_len: *mut usize) -> i32 {
    if out_ptr.is_null() || out_len.is_null() {
        return -1;
    }
    let mut boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    let raw = boxed.as_mut_ptr();
    core::mem::forget(boxed);
    // SAFETY: 调用方保证 out_ptr 与 out_len 非空可写。
    unsafe {
        *out_ptr = raw;
        *out_len = len;
    }
    0
}

/// 释放由 `taishen_server_build_classify_graph` / `taishen_server_encode_edit_state` 分配的缓冲区。
///
/// # Safety
/// `(ptr, len)` 必须来自本模块分配器返回的原始配对，且不得重复释放。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_server_free_bytes(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: 指针与长度与 `into_boxed_slice` 完全匹配。
    let slice_ptr = ptr::slice_from_raw_parts_mut(ptr, len);
    unsafe {
        drop(Box::from_raw(slice_ptr));
    }
}

/// 在服务端按最新 `ServerClassifyConfigC` 编译 Windows ISA v1 `classify.bin`（TSCG）。
///
/// 返回 `0` 表示成功（调用方须用 `taishen_server_free_bytes` 释放）；非零表示失败。
///
/// # Safety
/// `cfg`、`out_ptr`、`out_len` 均须非空且对齐有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_server_build_classify_graph(
    cfg: *const ServerClassifyConfigC,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    if cfg.is_null() || out_ptr.is_null() || out_len.is_null() {
        return -1;
    }
    // SAFETY: 已校验非空。
    let rust_cfg = ClassifyConfig::from(unsafe { *cfg });
    match runtime::compile_windows_classify_bin(&rust_cfg) {
        Ok(bytes) => export_owned_bytes(bytes, out_ptr, out_len),
        Err(_) => -2,
    }
}

/// 将服务端快照编码为权威 `protocol::EditState` postcard 字节流（≤ 2048 字节）。
///
/// 返回 `0` 表示成功（调用方须用 `taishen_server_free_bytes` 释放）；非零表示失败。
///
/// # Safety
/// `st`、`out_ptr`、`out_len` 均须非空；当 `buffer_utf8_len > 0` 时 `buffer_utf8` 须可读。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_server_encode_edit_state(
    st: *const ServerEditStateC,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    if st.is_null() || out_ptr.is_null() || out_len.is_null() {
        return -1;
    }
    // SAFETY: 已校验 st 非空。
    let raw = unsafe { *st };
    let mut edit = EditState {
        cursor: raw.cursor,
        mode: ModeBits(raw.mode_bits),
        special: match raw.special {
            1 => SpecialMode::Calculator,
            2 => SpecialMode::NumberUpper,
            3 => SpecialMode::Unicode,
            _ => SpecialMode::None,
        },
        semicolon_active: raw.semicolon_active != 0,
        in_compose: raw.in_compose != 0,
        page_len: raw.page_len.min(10),
        punct: PunctState {
            double_quote_open: raw.double_quote_open != 0,
            single_quote_open: raw.single_quote_open != 0,
            after_digit: raw.after_digit != 0,
        },
        page_cursor: raw.page_cursor,
        memory_epoch: raw.memory_epoch,
        view_rev: raw.view_rev,
        last_ts_ms: raw.last_ts_ms,
        ..EditState::default()
    };

    if !raw.buffer_utf8.is_null() && raw.buffer_utf8_len > 0 {
        // SAFETY: 调用方保证可读长度有效。
        let bytes = unsafe { slice::from_raw_parts(raw.buffer_utf8, raw.buffer_utf8_len) };
        if let Ok(s) = core::str::from_utf8(bytes) {
            for ch in s.chars() {
                if edit.buffer.push(ch).is_err() {
                    break;
                }
            }
        }
    }
    let max_cursor = edit.buffer.len() as u8;
    if edit.cursor > max_cursor {
        edit.cursor = max_cursor;
    }

    match runtime::encode_edit_state(&edit) {
        Ok(bytes) => export_owned_bytes(bytes, out_ptr, out_len),
        Err(_) => -2,
    }
}

/// S0.5-6 同步 IPC classify 回退求值入口（直接复用 `core_engine::classify_ref`）。
///
/// 返回 `0 = Pass`，`1 = Eat`，`2 = EatAndStep`；非法参数一律 fail-safe 返回 `0`。
///
/// # Safety
/// - `cfg` 须非空；`state_ptr` 在 `state_len > 0` 时可读；
/// - `intent_out` / `intent_len` 非空时须指向可写内存。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_server_classify_sync(
    cfg: *const ServerClassifyConfigC,
    state_ptr: *const u8,
    state_len: usize,
    code: u32,
    mods: u32,
    caps: u32,
    intent_out: *mut u8,
    intent_cap: usize,
    intent_len: *mut usize,
) -> u8 {
    if !intent_len.is_null() {
        // SAFETY: 非空指针可写。
        unsafe {
            *intent_len = 0;
        }
    }
    if cfg.is_null() || state_ptr.is_null() || state_len == 0 || state_len > isize::MAX as usize {
        return 0;
    }
    let Ok(mods_u16) = u16::try_from(mods) else {
        return 0;
    };
    let caps_mode = match caps {
        0 => CapsMode::Lower,
        1 => CapsMode::ShiftUpper,
        2 => CapsMode::CapsLock,
        _ => return 0,
    };
    // SAFETY: 已校验非空与长度合法。
    let rust_cfg = ClassifyConfig::from(unsafe { *cfg });
    let state_bytes = unsafe { slice::from_raw_parts(state_ptr, state_len) };
    let Ok(state) = runtime::decode_edit_state(state_bytes) else {
        return 0;
    };

    let (verdict, intent) =
        runtime::classify_windows_key_sync(&rust_cfg, &state, code, Mods(mods_u16), caps_mode);

    if let Some(intent) = intent
        && !intent_out.is_null()
        && intent_cap > 0
        && intent_cap <= isize::MAX as usize
        && let Ok(encoded) = runtime::encode_key_intent(&intent)
        && encoded.len() <= intent_cap
    {
        // SAFETY: 已校验目标缓冲区容量足够。
        unsafe {
            ptr::copy_nonoverlapping(encoded.as_ptr(), intent_out, encoded.len());
            if !intent_len.is_null() {
                *intent_len = encoded.len();
            }
        }
    }

    match verdict {
        KeyVerdict::Pass => 0,
        KeyVerdict::Eat => 1,
        KeyVerdict::EatAndStep => 2,
    }
}

/// 将神经 LM 与 n-gram LM 的 128 位内容哈希域分离合并为 `protocol::Provenance.models`（S1-2）。
///
/// 任一模型权重字节发生 1 位变动，或任一模型启停状态改变，返回的 `Hash128` 必随之变化。
pub fn combine_models_provenance(
    neural_hash: Option<[u8; 16]>,
    ngram_hash: Option<[u8; 16]>,
) -> runtime::protocol::Hash128 {
    let mut h = crate::neural_lm::Sha256::new();
    h.update(b"taishen.provenance.models.v1");
    match neural_hash {
        Some(bytes) => {
            h.update(&[1]);
            h.update(&bytes);
        }
        None => {
            h.update(&[0]);
        }
    }
    match ngram_hash {
        Some(bytes) => {
            h.update(&[1]);
            h.update(&bytes);
        }
        None => {
            h.update(&[0]);
        }
    }
    let digest = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

/// 返回当前进程内已加载模型（神经 LM + n-gram LM）的合并溯源哈希。
pub fn current_models_provenance() -> runtime::protocol::Hash128 {
    combine_models_provenance(
        crate::neural_lm::global_model_hash128(),
        crate::lm::global_model_hash128(),
    )
}

/// 返回填充了真实 `lexicon`、`memory` 与 `models` 哈希的 `protocol::Provenance` 快照（供 N6 复现锚点使用）。
pub fn current_provenance() -> runtime::protocol::Provenance {
    runtime::protocol::Provenance {
        lexicon: crate::dictionary::global_lexicon_hash128(),
        memory: crate::dictionary::global_memory_hash128(),
        models: current_models_provenance(),
        ..runtime::protocol::Provenance::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn provenance_models_changes_on_neural_or_ngram_update() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("neural_lm");
        let raw_w8a8 = std::fs::read(dir.join("tiny_tf_w8a8.tsnl")).expect("读取 w8a8 fixture");
        let lm1 = crate::neural_lm::NeuralLm::from_bytes(raw_w8a8.clone()).expect("解析 w8a8");

        // 篡改最后一个权重字节（非元数据、非 vocab），验证模型哈希与 Provenance.models 必变
        let mut mutated = raw_w8a8;
        let last = mutated.len() - 1;
        mutated[last] ^= 0x01;
        let lm2 = crate::neural_lm::NeuralLm::from_bytes(mutated).expect("解析修改后权重");

        let nh1 = lm1.content_hash128();
        let nh2 = lm2.content_hash128();
        assert_ne!(nh1, nh2, "神经权重修改后 content_hash128 必变");

        let g1 = [0x11u8; 16];
        let g2 = [0x22u8; 16];
        let p_base = combine_models_provenance(Some(nh1), Some(g1));
        let p_same = combine_models_provenance(Some(nh1), Some(g1));
        let p_nn_changed = combine_models_provenance(Some(nh2), Some(g1));
        let p_ng_changed = combine_models_provenance(Some(nh1), Some(g2));
        let p_no_nn = combine_models_provenance(None, Some(g1));
        let p_no_ng = combine_models_provenance(Some(nh1), None);

        assert_eq!(p_base, p_same);
        assert_ne!(p_base, p_nn_changed);
        assert_ne!(p_base, p_ng_changed);
        assert_ne!(p_base, p_no_nn);
        assert_ne!(p_base, p_no_ng);
        assert_ne!(p_no_nn, p_no_ng);

        let prov = runtime::protocol::Provenance {
            models: p_base,
            ..runtime::protocol::Provenance::default()
        };
        assert_eq!(prov.models, p_base);
    }

    #[test]
    fn provenance_lexicon_reflects_readonly_snapshot_changes() {
        let _guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let p1 = current_provenance();
        assert_ne!(
            p1.lexicon, [0u8; 16],
            "内置词库加载后 Provenance.lexicon 不得为零"
        );

        let mut bg = std::collections::HashMap::new();
        bg.insert("你好".to_string(), vec![("世界".to_string(), 5)]);
        crate::dictionary::install_bigram(bg);
        let p2 = current_provenance();
        assert_ne!(
            p1.lexicon, p2.lexicon,
            "Bigram 只读快照变更后 Provenance.lexicon 必须变化"
        );

        crate::dictionary::install_bigram(std::collections::HashMap::new());
        let p3 = current_provenance();
        assert_eq!(
            p1.lexicon, p3.lexicon,
            "恢复相同词库状态后 Provenance.lexicon 必须确定性复现"
        );
    }

    #[test]
    fn provenance_memory_advances_deterministically_with_user_memory() {
        let _guard = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        crate::dictionary::set_user_dict_path(None);

        let e0 = crate::dictionary::global_memory_epoch();
        let p0 = current_provenance();
        assert_ne!(p0.memory, [0u8; 16], "Provenance.memory 不得为零");

        // 只读查询不得推进 epoch 或改变 memory 哈希
        let _ = crate::dictionary::query("nihao");
        assert_eq!(crate::dictionary::global_memory_epoch(), e0);
        assert_eq!(current_provenance().memory, p0.memory);

        // Pin / Demote / ContextPair 等用户记忆变更必须单调推进 epoch 并改变 128 位哈希链头
        crate::dictionary::save_pin_word("泰深测试词");
        let e1 = crate::dictionary::global_memory_epoch();
        let p1 = current_provenance();
        assert_eq!(e1, e0 + 1);
        assert_ne!(p1.memory, p0.memory);

        crate::dictionary::remove_pin_word("泰深测试词");
        let e2 = crate::dictionary::global_memory_epoch();
        let p2 = current_provenance();
        assert_eq!(e2, e1 + 1);
        assert_ne!(p2.memory, p1.memory);
    }
}
