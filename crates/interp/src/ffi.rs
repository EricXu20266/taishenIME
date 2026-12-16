//! 宿主侧 C FFI 入口（严格对齐 `docs/ARCHITECTURE-OMNIPLATFORM.md` §4.1 写死签名）。
//!
//! 全部 3 个入口均遵循 fail-closed 原则：
//! - 任何空指针、越界长度或损坏的 postcard 状态字节流一律安全返回失败/Pass（0），绝不 panic。
//! - `taishen_interp_key` 全程零堆分配：`EditState`（全 inline `heapless` 字段）直接由
//!   `postcard::from_bytes` 解码到栈上，`KeyIntent` 直接由 `postcard::to_slice` 写回调用方缓冲区。
//! - **P1-1 生命周期定案（不新增第 4 个导出符号，严格遵守 §4.1 与 C4）**：
//!   进程内由 `SpinRwLock` 托管唯一活跃图槽位：
//!   1. `taishen_interp_load` 校验失败时返回 `null`，不触碰既有活跃图；
//!   2. 若新图与当前活跃图 `content_hash` 相同，幂等返回原句柄指针（零重复驻留）；
//!   3. 若新图哈希变更，在写锁下原子替换并释放旧 `Box<ClassifyGraph>`（配置反复变更内存恒 O(1)）；
//!   4. `taishen_interp_key` 在读锁下先按指针地址比对活跃槽位，过期/野句柄一律 fail-safe 返回 `0 (Pass)`，
//!      杜绝热替换并发下的悬空解引用（UAF），且读锁快路径严格零堆分配。

use alloc::boxed::Box;
use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::ptr;
use core::slice;
use core::sync::atomic::{AtomicUsize, Ordering};
use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, Mods};

use crate::ClassifyGraph;

/// 轻量无 `std` 原子读写自旋锁：
/// - `bit 0`：写锁占用标志；
/// - `bits 1..`：并发读计数（步长 `2`）。
///
/// 读临界区仅执行有界无回跳 DAG 求值（≤ 4096 节点，亚微秒级、零分配、零阻塞），
/// 写临界区仅在建连与设置变更重载 `classify.bin` 时触发，因此读路径无锁竞争、零堆分配。
struct ActiveGraphSlot {
    lock: AtomicUsize,
    graph: UnsafeCell<Option<Box<ClassifyGraph>>>,
}

// SAFETY: 对 `graph` 的所有读访问均持有读锁（共享不可变引用），所有写访问均持有独占写锁；
// `ClassifyGraph` 本身只包含只读堆切片，跨线程共享安全。
unsafe impl Sync for ActiveGraphSlot {}

impl ActiveGraphSlot {
    const WRITER_BIT: usize = 1;
    const READER_INC: usize = 2;
    const MAX_READER_STATE: usize = usize::MAX - Self::READER_INC - Self::WRITER_BIT;

    const fn new() -> Self {
        Self {
            lock: AtomicUsize::new(0),
            graph: UnsafeCell::new(None),
        }
    }

    fn read_lock(&self) -> ReadGuard<'_> {
        loop {
            let state = self.lock.load(Ordering::Relaxed);
            if (state & Self::WRITER_BIT) == 0
                && state <= Self::MAX_READER_STATE
                && self
                    .lock
                    .compare_exchange_weak(
                        state,
                        state + Self::READER_INC,
                        Ordering::Acquire,
                        Ordering::Relaxed,
                    )
                    .is_ok()
            {
                return ReadGuard { slot: self };
            }
            spin_loop();
        }
    }

    fn write_lock(&self) -> WriteGuard<'_> {
        loop {
            if self
                .lock
                .compare_exchange_weak(0, Self::WRITER_BIT, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return WriteGuard { slot: self };
            }
            spin_loop();
        }
    }
}

struct ReadGuard<'a> {
    slot: &'a ActiveGraphSlot,
}

impl ReadGuard<'_> {
    fn as_ref(&self) -> Option<&ClassifyGraph> {
        // SAFETY: 持有读锁期间无写者，读取内部 Option<&ClassifyGraph> 安全。
        unsafe { (*self.slot.graph.get()).as_deref() }
    }
}

impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        self.slot
            .lock
            .fetch_sub(ActiveGraphSlot::READER_INC, Ordering::Release);
    }
}

struct WriteGuard<'a> {
    slot: &'a ActiveGraphSlot,
}

impl WriteGuard<'_> {
    fn slot_mut(&mut self) -> &mut Option<Box<ClassifyGraph>> {
        // SAFETY: 持有独占写锁期间无其他读者或写者。
        unsafe { &mut *self.slot.graph.get() }
    }
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        self.slot.lock.store(0, Ordering::Release);
    }
}

static ACTIVE_GRAPH: ActiveGraphSlot = ActiveGraphSlot::new();

/// 校验 ISA 版本、内容哈希与无回跳 DAG，安装到进程内唯一活跃槽位并返回只读句柄；
/// 失败或参数非法返回 null（且不破坏既有活跃图）。
///
/// 相同 `content_hash` 的重复加载幂等返回原句柄；新图替换时自动释放旧图，无内存泄漏。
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
    let Some(new_graph) = crate::load(bytes) else {
        return ptr::null();
    };

    // 在锁外完成新图堆装箱；若哈希命中既有图，在解锁后释放临时对象，缩短写锁持有时间。
    let mut boxed = Some(Box::new(new_graph));
    let (handle, old_to_drop) = {
        let mut guard = ACTIVE_GRAPH.write_lock();
        let slot = guard.slot_mut();
        if let Some(existing) = slot.as_deref()
            && existing.content_hash() == boxed.as_deref().unwrap().content_hash()
        {
            (ptr::from_ref(existing), boxed.take())
        } else {
            let old = slot.replace(boxed.take().unwrap());
            let ptr_out = slot.as_deref().map_or(ptr::null(), ptr::from_ref);
            (ptr_out, old)
        }
    };
    drop(old_to_drop);
    handle
}

/// 吞键判定 + 意图翻译（零堆分配）。
///
/// 返回值：`0 = Pass`，`1 = Eat`，`2 = EatAndStep`。
/// 任何非法参数、已过期句柄或损坏状态均 fail-safe 返回 `0 (Pass)`，绝不吞键。
///
/// # Safety
/// - `graph` 必须为空指针或由 [`taishen_interp_load`] 返回的句柄（已过期句柄会被安全拒收）。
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

    // SAFETY: 已校验 state_ptr 非空且长度合法。
    let state_bytes = unsafe { slice::from_raw_parts(state_ptr, state_len) };

    // EditState 全为定容 inline 字段（heapless::Vec），from_bytes 严格零堆分配
    let Ok(state) = postcard::from_bytes::<EditState>(state_bytes) else {
        return 0;
    };

    let (verdict, intent) = {
        let guard = ACTIVE_GRAPH.read_lock();
        match guard.as_ref() {
            Some(active) if ptr::eq(active, graph) => {
                crate::key(active, &state, code, Mods(mods_u16), caps_mode)
            }
            _ => return 0,
        }
    };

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
/// `frames_ptr/frames_len` 为标准 postcard 编码的 `Vec<protocol::SpecFrame>`；
/// `intent_ptr/intent_len` 为标准 postcard 编码的 `protocol::KeyIntent`。
/// 全程零堆分配、永不 panic：空指针 / 零长度 / 畸形 postcard 一律 fail-safe 返回 `-1`。
///
/// # Safety
/// - `frames_ptr` 在 `frames_len > 0` 时必须指向至少 `frames_len` 字节可读内存。
/// - `intent_ptr` 在 `intent_len > 0` 时必须指向至少 `intent_len` 字节可读内存。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn taishen_interp_spec_match(
    frames_ptr: *const u8,
    frames_len: usize,
    state_hash: u64,
    epoch: u32,
    intent_ptr: *const u8,
    intent_len: usize,
) -> i32 {
    if frames_ptr.is_null() || frames_len == 0 || intent_ptr.is_null() || intent_len == 0 {
        return -1;
    }
    // 防御性上限：与 taishen_interp_key 口径一致，拒绝超过 isize::MAX 的长度（from_raw_parts 前置条件）。
    if frames_len > isize::MAX as usize || intent_len > isize::MAX as usize {
        return -1;
    }

    // SAFETY: 已校验非空与长度上限，调用方按契约保证可读区间有效。
    let frames = unsafe { slice::from_raw_parts(frames_ptr, frames_len) };
    let intent_bytes = unsafe { slice::from_raw_parts(intent_ptr, intent_len) };

    let Ok((intent, rest)) = postcard::take_from_bytes::<KeyIntent>(intent_bytes) else {
        return -1;
    };
    if !rest.is_empty() {
        return -1;
    }

    crate::spec_match(frames, state_hash, epoch, &intent)
}
