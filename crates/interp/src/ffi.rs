//! 宿主侧 C FFI 入口（严格对齐 `docs/ARCHITECTURE-OMNIPLATFORM.md` §4.1 写死签名）。
//!
//! 全部 3 个入口均遵循 fail-closed 原则：
//! - 任何空指针、越界长度或损坏的 postcard 状态字节流一律安全返回失败/Pass（0），绝不 panic。
//! - `taishen_interp_key` 全程零堆分配：`EditState`（全 inline `heapless` 字段）直接由
//!   `postcard::from_bytes` 解码到栈上，`KeyIntent` 直接由 `postcard::to_slice` 写回调用方缓冲区。

use alloc::boxed::Box;
use core::ptr;
use core::slice;
use protocol::{CapsMode, EditState, KeyVerdict, Mods};

use crate::ClassifyGraph;

/// 校验 ISA 版本、内容哈希与无回跳 DAG，返回只读图句柄；失败或参数非法返回 null。
///
/// # Safety
/// 当 `graph_len > 0` 时，`graph_ptr` 必须指向至少 `graph_len` 字节可读内存。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_interp_load(
    graph_ptr: *const u8,
    graph_len: usize,
) -> *const ClassifyGraph {
    if graph_ptr.is_null() || graph_len == 0 || graph_len > isize::MAX as usize {
        return ptr::null();
    }
    // SAFETY: 已校验非空与长度上限，调用方按契约保证可读区间有效。
    let bytes = unsafe { slice::from_raw_parts(graph_ptr, graph_len) };
    match crate::load(bytes) {
        Some(graph) => Box::into_raw(Box::new(graph)).cast_const(),
        None => ptr::null(),
    }
}

/// 吞键判定 + 意图翻译（零堆分配）。
///
/// 返回值：`0 = Pass`，`1 = Eat`，`2 = EatAndStep`。
/// 任何非法参数或损坏状态均 fail-safe 返回 `0 (Pass)`，绝不吞键。
///
/// # Safety
/// - `graph` 必须为空指针或由 [`taishen_interp_load`] 返回的有效句柄。
/// - `state_ptr` 在 `state_len > 0` 时必须指向至少 `state_len` 字节可读内存。
/// - `intent_out` 在 `intent_cap > 0` 且非空时必须指向至少 `intent_cap` 字节可写内存。
/// - `intent_len` 非空时必须指向可写 `usize`。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_interp_key(
    graph: *const ClassifyGraph,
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
        // SAFETY: 调用方传入非空输出长度指针。
        unsafe {
            *intent_len = 0;
        }
    }

    if graph.is_null() || state_ptr.is_null() || state_len == 0 || state_len > isize::MAX as usize {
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

    // SAFETY: 已校验 graph 非空、state_ptr 非空且长度合法。
    let graph_ref = unsafe { &*graph };
    let state_bytes = unsafe { slice::from_raw_parts(state_ptr, state_len) };

    // EditState 全为定容 inline 字段（heapless::Vec），from_bytes 严格零堆分配
    let Ok(state) = postcard::from_bytes::<EditState>(state_bytes) else {
        return 0;
    };

    let (verdict, intent) = crate::key(graph_ref, &state, code, Mods(mods_u16), caps_mode);

    if let Some(intent) = intent
        && !intent_out.is_null()
        && intent_cap > 0
        && intent_cap <= isize::MAX as usize
    {
        // SAFETY: 调用方保证 intent_out 在 intent_cap 字节内可写。
        let out_buf = unsafe { slice::from_raw_parts_mut(intent_out, intent_cap) };
        if let Ok(written) = postcard::to_slice(&intent, out_buf)
            && !intent_len.is_null()
        {
            // SAFETY: 已校验 intent_len 非空。
            unsafe {
                *intent_len = written.len();
            }
        }
    }

    match verdict {
        KeyVerdict::Pass => 0,
        KeyVerdict::Eat => 1,
        KeyVerdict::EatAndStep => 2,
    }
}

/// 在缓存的投机帧中查找；命中返回下标，未命中或 epoch 不符返回 `-1`。
///
/// S4-2 才落地真实投机帧查找；当前阶段固定返回 `-1`，生产路径绝不 panic。
///
/// # Safety
/// 本阶段未解引用任何指针，调用方仍应遵守 §4.1 签名约定。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_interp_spec_match(
    _frames_ptr: *const u8,
    _frames_len: usize,
    _state_hash: u64,
    _epoch: u32,
    _intent_ptr: *const u8,
    _intent_len: usize,
) -> i32 {
    // UNIMPLEMENTED: S4-2
    -1
}
