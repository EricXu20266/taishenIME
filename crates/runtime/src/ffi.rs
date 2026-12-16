//! `crates/runtime` 唯一 C ABI 导出入口（`ARCHITECTURE-OMNIPLATFORM.md` §4.1，全仓 FFI = 4 之第 4 个）。
//!
//! 内存所有权契约（零泄漏、零额外 `free` FFI）：
//! - `*out_ptr` 指向调用线程独立的 `thread_local!` 响应缓冲区；
//! - 指针在「本线程下一次调用 `taishen_step` 之前」有效，调用方须立即同步解码或复制；
//! - 线程退出时由 TLS 自动回收，不泄漏堆内存，也不需导出第二个 `free` C 函数。

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

use crate::host::RuntimeHost;
use crate::wire::{RuntimeRequest, RuntimeResponse, handle_request};

/// 不透明运行时句柄（与 §4.1 签名对齐；传 `null` 路由至进程默认单例 `RuntimeHost::global()`）。
#[repr(C)]
pub struct RuntimeHandle {
    _private: [u8; 0],
}

thread_local! {
    static REPLY_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn write_reply_bytes(bytes: Vec<u8>, out_ptr: *mut *mut u8, out_len: *mut usize) -> i32 {
    REPLY_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        *buf = bytes;
        // SAFETY: 调用方保证 out_ptr 与 out_len 非空可写。
        unsafe {
            *out_ptr = buf.as_mut_ptr();
            *out_len = buf.len();
        }
    });
    0
}

/// 泰深输入法服务端唯一 C FFI 步进入口（§4.1 精确签名）。
///
/// - `runtime`：可为 `null`（使用进程默认单例 `RuntimeHost::global()`），或指向合法 `RuntimeHost`；
/// - `req_ptr` / `req_len`：postcard 编码的 [`RuntimeRequest`] 字节流；
/// - `out_ptr` / `out_len`：输出指向本线程 TLS 缓冲区的 postcard [`RuntimeResponse`] 字节流；
/// - 返回值：`0` 表示协议帧成功编码到 `out_ptr/out_len`；负值表示参数非法、解帧失败或内部异常。
///
/// # Safety
/// - `out_ptr` 与 `out_len` 必须非空、对齐且可写；
/// - `req_ptr` 在 `req_len > 0` 时必须指向至少 `req_len` 字节的可读内存；
/// - `runtime` 非空时必须是指向有效 `RuntimeHost` 的合法指针。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_step(
    runtime: *mut RuntimeHandle,
    req_ptr: *const u8,
    req_len: usize,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    if out_ptr.is_null() || out_len.is_null() {
        return -1;
    }
    // SAFETY: 已校验非空。
    unsafe {
        *out_ptr = std::ptr::null_mut();
        *out_len = 0;
    }
    if req_ptr.is_null() || req_len == 0 || req_len > isize::MAX as usize {
        return -2;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: 已校验 req_ptr 非空且 req_len 合法。
        let req_bytes = unsafe { slice::from_raw_parts(req_ptr, req_len) };
        let req: RuntimeRequest = match postcard::from_bytes(req_bytes) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = RuntimeResponse::Error {
                    code: -3,
                    message: format!("postcard decode failed: {e}"),
                };
                if let Ok(encoded) = postcard::to_allocvec(&err_resp) {
                    write_reply_bytes(encoded, out_ptr, out_len);
                }
                return -3;
            }
        };

        let host: &RuntimeHost = if runtime.is_null() {
            RuntimeHost::global()
        } else {
            // SAFETY: 调用方保证非空 runtime 指向合法 RuntimeHost。
            unsafe { &*(runtime as *const RuntimeHost) }
        };

        let resp = handle_request(host, req);
        match postcard::to_allocvec(&resp) {
            Ok(encoded) => write_reply_bytes(encoded, out_ptr, out_len),
            Err(_) => -4,
        }
    }));

    result.unwrap_or(-99)
}
