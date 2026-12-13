//! 零堆分配验证测试：`interp::key` 在求值期间绝不触发任何堆分配。

use core::alloc::{GlobalAlloc, Layout};
use core::cell::Cell;
use std::alloc::System;

use protocol::{
    CapsMode, EditState, HostTransaction, KeyIntent, KeyVerdict, Mods, Preedit, SpecFrame,
};

struct CountingAlloc;

// 计数与跟踪均为 thread_local：cargo test 并行运行多个 #[test] 时各自独立，互不污染。
thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static DEALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// 清零计数并开启本线程跟踪窗口。
fn tracking_begin() {
    ALLOC_COUNT.with(|c| c.set(0));
    DEALLOC_COUNT.with(|c| c.set(0));
    TRACKING.with(|f| f.set(true));
}

/// 关闭跟踪窗口，返回 (alloc 次数, dealloc 次数)。
fn tracking_end() -> (usize, usize) {
    TRACKING.with(|f| f.set(false));
    (
        ALLOC_COUNT.with(|c| c.get()),
        DEALLOC_COUNT.with(|c| c.get()),
    )
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACKING.with(Cell::get) {
            ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if TRACKING.with(Cell::get) {
            DEALLOC_COUNT.with(|c| c.set(c.get() + 1));
        }
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if TRACKING.with(Cell::get) {
            ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if TRACKING.with(Cell::get) {
            ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        }
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// 最小 FIPS 180-4 SHA-256（仅用于测试构造合法 TSCG 头哈希）。
fn sha256_128(data: &[u8]) -> [u8; 16] {
    const H0: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let compress = |st: &mut [u32; 8], blk: &[u8; 64]| {
        let mut w = [0u32; 64];
        for (word, c) in w.iter_mut().take(16).zip(blk.chunks_exact(4)) {
            *word = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *st;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in st.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *dst = dst.wrapping_add(add);
        }
    };
    let mut state = H0;
    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        let mut blk = [0u8; 64];
        blk.copy_from_slice(chunk);
        compress(&mut state, &blk);
    }
    let rem = chunks.remainder();
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    if rem.len() >= 56 {
        compress(&mut state, &tail);
        tail = [0u8; 64];
    }
    let bit_len = (data.len() as u64).wrapping_mul(8);
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut state, &tail);
    let mut out = [0u8; 16];
    for (i, word) in state.iter().take(4).enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn build_sample_graph() -> Vec<u8> {
    // Keymap: 0x20 (Space) -> Confirm (0x000E)
    // DAG:
    //   0: EQ(code=0x10, 0x20) -> 3 else 1
    //   1: EQ(code=0x10, 0xBE) -> 4 else 2
    //   2: EQ(code=0x10, 0xDB) -> 5 else 6
    //   3: RET_EAT_STEP(imm=0)
    //   4: EXEC_MEALY(key_code=1)
    //   5: EXEC_MEALY(key_code=2)
    //   6: RET_PASS
    // Mealy:
    //   key_code=1, guard_mask=0, guard_val=0 -> "。" (caret_delta=0)
    //   key_code=2, guard_mask=0, guard_val=0 -> "【】" (caret_delta=-1)
    let s1 = "。".as_bytes();
    let s2 = "【】".as_bytes();
    let mut strpool = Vec::new();
    strpool.extend_from_slice(s1);
    let s2_off = strpool.len() as u32;
    strpool.extend_from_slice(s2);

    let header_size = 0x3Cu32;
    let keymap_off = header_size;
    let keymap_len = 1u32;
    let dag_off = keymap_off + 12;
    let dag_len = 7u32;
    let mealy_off = dag_off + dag_len * 12;
    let mealy_len = 2u32;
    let strpool_off = mealy_off + mealy_len * 16;
    let strpool_len = strpool.len() as u32;

    let mut buf = Vec::new();
    buf.extend_from_slice(b"TSCG");
    buf.extend_from_slice(&protocol::ISA_VERSION.to_le_bytes()); // isa_version = 当前 ISA
    buf.extend_from_slice(&0u16.to_le_bytes()); // flags = 0
    buf.extend_from_slice(&0x07u32.to_le_bytes()); // KEYMAP | MODE_DAG | PUNCT_MEALY
    buf.extend_from_slice(&[0u8; 16]); // content_hash 占位
    buf.extend_from_slice(&keymap_off.to_le_bytes());
    buf.extend_from_slice(&keymap_len.to_le_bytes());
    buf.extend_from_slice(&dag_off.to_le_bytes());
    buf.extend_from_slice(&dag_len.to_le_bytes());
    buf.extend_from_slice(&mealy_off.to_le_bytes());
    buf.extend_from_slice(&mealy_len.to_le_bytes());
    buf.extend_from_slice(&strpool_off.to_le_bytes());
    buf.extend_from_slice(&strpool_len.to_le_bytes());

    // Keymap entry: code=0x20, mods=0, keypad=0, pad=0, intent=Confirm(0x000E)
    buf.extend_from_slice(&0x20u32.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.push(0);
    buf.push(0);
    buf.extend_from_slice(&0x000Eu32.to_le_bytes());

    let push_node = |dst: &mut Vec<u8>, op: u8, var: u8, imm: u32, t: u16, f: u16| {
        dst.push(op);
        dst.push(var);
        dst.extend_from_slice(&imm.to_le_bytes());
        dst.extend_from_slice(&t.to_le_bytes());
        dst.extend_from_slice(&f.to_le_bytes());
        dst.extend_from_slice(&0u16.to_le_bytes());
    };
    push_node(&mut buf, 0x01, 0x10, 0x20, 3, 1);
    push_node(&mut buf, 0x01, 0x10, 0xBE, 4, 2);
    push_node(&mut buf, 0x01, 0x10, 0xDB, 5, 6);
    push_node(&mut buf, 0x12, 0x00, 0, 0xFFFF, 0xFFFF);
    push_node(&mut buf, 0x13, 0x00, 1, 0xFFFF, 0xFFFF);
    push_node(&mut buf, 0x13, 0x00, 2, 0xFFFF, 0xFFFF);
    push_node(&mut buf, 0x10, 0x00, 0, 0xFFFF, 0xFFFF);

    // Mealy entry 1: "。"
    buf.extend_from_slice(&1u16.to_le_bytes()); // key_code
    buf.push(0); // guard_mask
    buf.push(0); // guard_val
    buf.extend_from_slice(&0u32.to_le_bytes()); // str_off
    buf.extend_from_slice(&(s1.len() as u16).to_le_bytes()); // str_len
    buf.push(0); // caret_delta
    buf.push(0); // state_xor
    buf.push(0); // state_clear
    buf.extend_from_slice(&[0u8; 3]); // pad

    // Mealy entry 2: "【】" (caret_delta = -1)
    buf.extend_from_slice(&2u16.to_le_bytes()); // key_code
    buf.push(0); // guard_mask
    buf.push(0); // guard_val
    buf.extend_from_slice(&s2_off.to_le_bytes()); // str_off
    buf.extend_from_slice(&(s2.len() as u16).to_le_bytes()); // str_len
    buf.push((-1i8) as u8); // caret_delta = -1
    buf.push(0); // state_xor
    buf.push(0); // state_clear
    buf.extend_from_slice(&[0u8; 3]); // pad

    buf.extend_from_slice(&strpool);

    let hash = sha256_128(&buf[0x1C..]);
    buf[0x0C..0x1C].copy_from_slice(&hash);
    buf
}

#[test]
fn key_and_ffi_paths_perform_zero_heap_allocations() {
    let raw = build_sample_graph();
    let graph = interp::load(&raw).expect("sample graph must load");
    let state = EditState::default();

    // 1. Rust API: interp::key 零堆分配验证（含 KeyIntent::PunctPair）
    tracking_begin();

    let r1 = interp::key(&graph, &state, 0x20, Mods::NONE, CapsMode::Lower);
    let r2 = interp::key(&graph, &state, 0xBE, Mods::NONE, CapsMode::Lower);
    let r2_pair = interp::key(&graph, &state, 0xDB, Mods::NONE, CapsMode::Lower);
    let r3 = interp::key(&graph, &state, 0x41, Mods::NONE, CapsMode::Lower);

    let (rust_allocs, _) = tracking_end();

    assert_eq!(r1, (KeyVerdict::EatAndStep, Some(KeyIntent::Confirm)));
    assert_eq!(r2, (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。'))));
    assert_eq!(
        r2_pair,
        (
            KeyVerdict::EatAndStep,
            Some(KeyIntent::PunctPair {
                open: '【',
                close: '】',
                caret_delta: -1,
            })
        )
    );
    assert_eq!(r3, (KeyVerdict::Pass, None));
    assert_eq!(
        rust_allocs, 0,
        "interp::key 路径发生意外堆分配: {rust_allocs} 次"
    );

    // 2. C FFI: taishen_interp_load / taishen_interp_key / taishen_interp_spec_match
    let handle = unsafe { interp::taishen_interp_load(raw.as_ptr(), raw.len()) };
    assert!(!handle.is_null(), "valid graph must return non-null handle");

    // 畸形输入与空指针必须安全返回 null / 0 / -1
    assert!(unsafe { interp::taishen_interp_load(core::ptr::null(), 0) }.is_null());
    assert!(unsafe { interp::taishen_interp_load(b"BAD!".as_ptr(), 4) }.is_null());
    assert_eq!(
        unsafe {
            interp::taishen_interp_spec_match(core::ptr::null(), 0, 0, 0, core::ptr::null(), 0)
        },
        -1
    );

    let mut state_buf = [0u8; 2048];
    let state_bytes = postcard::to_slice(&state, &mut state_buf).expect("encode EditState");
    let mut intent_out = [0u8; 64];
    let mut intent_len = 0usize;

    tracking_begin();

    // Space -> EatAndStep(2) + Confirm
    let v1 = unsafe {
        interp::taishen_interp_key(
            handle,
            state_bytes.as_ptr(),
            state_bytes.len(),
            0x20,
            0,
            0,
            intent_out.as_mut_ptr(),
            intent_out.len(),
            &mut intent_len,
        )
    };
    let intent1: KeyIntent =
        postcard::from_bytes(&intent_out[..intent_len]).expect("decode Confirm");

    // Period -> EatAndStep(2) + Char('。')
    let v2 = unsafe {
        interp::taishen_interp_key(
            handle,
            state_bytes.as_ptr(),
            state_bytes.len(),
            0xBE,
            0,
            0,
            intent_out.as_mut_ptr(),
            intent_out.len(),
            &mut intent_len,
        )
    };
    let intent2: KeyIntent = postcard::from_bytes(&intent_out[..intent_len]).expect("decode '。'");

    // LeftBracket -> EatAndStep(2) + PunctPair { open: '【', close: '】', caret_delta: -1 }
    let v2_pair = unsafe {
        interp::taishen_interp_key(
            handle,
            state_bytes.as_ptr(),
            state_bytes.len(),
            0xDB,
            0,
            0,
            intent_out.as_mut_ptr(),
            intent_out.len(),
            &mut intent_len,
        )
    };
    let intent2_pair: KeyIntent =
        postcard::from_bytes(&intent_out[..intent_len]).expect("decode PunctPair");

    // 损坏 state 字节流 -> fail-safe Pass(0)
    let v_bad = unsafe {
        interp::taishen_interp_key(
            handle,
            b"\xFF\xFF".as_ptr(),
            2,
            0x20,
            0,
            0,
            intent_out.as_mut_ptr(),
            intent_out.len(),
            &mut intent_len,
        )
    };

    // 空句柄 -> fail-safe Pass(0)
    let v_null = unsafe {
        interp::taishen_interp_key(
            core::ptr::null(),
            state_bytes.as_ptr(),
            state_bytes.len(),
            0x20,
            0,
            0,
            intent_out.as_mut_ptr(),
            intent_out.len(),
            &mut intent_len,
        )
    };

    let (ffi_allocs, _) = tracking_end();

    assert_eq!(v1, 2);
    assert_eq!(intent1, KeyIntent::Confirm);
    assert_eq!(v2, 2);
    assert_eq!(intent2, KeyIntent::Char('。'));
    assert_eq!(v2_pair, 2);
    assert_eq!(
        intent2_pair,
        KeyIntent::PunctPair {
            open: '【',
            close: '】',
            caret_delta: -1,
        }
    );
    assert_eq!(v_bad, 0);
    assert_eq!(v_null, 0);
    assert_eq!(intent_len, 0);
    assert_eq!(
        ffi_allocs, 0,
        "taishen_interp_key 路径发生意外堆分配: {ffi_allocs} 次"
    );

    // 3. P1-1 生命周期验证：
    //    (a) 相同 content_hash 重复 load 幂等返回同一句柄；
    //    (b) 损坏图 load 返回 null 且不破坏既有活跃图；
    //    (c) 反复加载 50 个不同合法图自动替换并释放旧图（净存活分配增量 == 0）；
    //    (d) 已替换的旧句柄传入 taishen_interp_key 必须 fail-safe 返回 0 (Pass) 且绝不 UAF。
    let handle_same = unsafe { interp::taishen_interp_load(raw.as_ptr(), raw.len()) };
    assert_eq!(
        handle_same, handle,
        "相同 content_hash 重复加载必须幂等返回原句柄"
    );

    assert!(unsafe { interp::taishen_interp_load(b"TSCG_BAD".as_ptr(), 8) }.is_null());
    let v_after_bad = unsafe {
        interp::taishen_interp_key(
            handle,
            state_bytes.as_ptr(),
            state_bytes.len(),
            0x20,
            0,
            0,
            intent_out.as_mut_ptr(),
            intent_out.len(),
            &mut intent_len,
        )
    };
    assert_eq!(v_after_bad, 2, "损坏图加载失败不得破坏既有活跃图");

    let build_variant = |target_code: u32| -> Vec<u8> {
        let mut g = raw.clone();
        // 修改 DAG[0].imm（位于 header(0x3C) + keymap(12) + 2）并重算 content_hash
        let imm_off = 0x3C + 12 + 2;
        g[imm_off..imm_off + 4].copy_from_slice(&target_code.to_le_bytes());
        let h = sha256_128(&g[0x1C..]);
        g[0x0C..0x1C].copy_from_slice(&h);
        g
    };

    // 先做一次预热替换，使堆上槽位处于稳定基线，再测 50 次不同图热替换净分配量
    let warm = build_variant(0x41);
    let mut prev_handle = unsafe { interp::taishen_interp_load(warm.as_ptr(), warm.len()) };
    assert!(!prev_handle.is_null());
    // 原 handle 已被替换，传入必须安全返回 Pass(0)
    let v_stale = unsafe {
        interp::taishen_interp_key(
            handle,
            state_bytes.as_ptr(),
            state_bytes.len(),
            0x20,
            0,
            0,
            intent_out.as_mut_ptr(),
            intent_out.len(),
            &mut intent_len,
        )
    };
    assert_eq!(v_stale, 0, "过期句柄必须安全返回 Pass(0)");

    let variants: Vec<Vec<u8>> = (0..50u32).map(|i| build_variant(0x42 + i)).collect();
    tracking_begin();
    for v in &variants {
        let next = unsafe { interp::taishen_interp_load(v.as_ptr(), v.len()) };
        assert!(!next.is_null());
        prev_handle = next;
    }
    let (reload_allocs, reload_deallocs) = tracking_end();
    assert_eq!(
        reload_allocs, reload_deallocs,
        "热替换 50 次不同图后存在内存泄漏: allocs={reload_allocs}, deallocs={reload_deallocs}"
    );
    assert!(!prev_handle.is_null());
}

/// WP-Q5（S4-2a）：`spec_match` 与 `taishen_interp_spec_match` 在命中 / 未命中 / 畸形三条路径
/// 全程零堆分配。测试数据为真实多帧 postcard 编码（含非空 `commit_text` 与 `preedit` 字符串）。
#[test]
fn spec_match_and_ffi_spec_paths_perform_zero_heap_allocations() {
    let epoch = 7u32;
    let frames = vec![
        SpecFrame {
            base_hash: 0xAAAA,
            epoch,
            intent: KeyIntent::Confirm,
            verdict: KeyVerdict::EatAndStep,
            host_tx: None,
            next_state: EditState::default(),
            next_hash: 0x11,
        },
        SpecFrame {
            base_hash: 0xBBBB,
            epoch,
            intent: KeyIntent::Char('a'),
            verdict: KeyVerdict::EatAndStep,
            host_tx: Some(HostTransaction {
                delete_before_caret: 1,
                commit_text: Some(String::from("你好世界")),
                preedit: Some(Preedit {
                    text: String::from("ni'haoshi"),
                    caret_grapheme: 4,
                }),
                caret_delta: -1,
            }),
            next_state: EditState::default(),
            next_hash: 0x22,
        },
        SpecFrame {
            base_hash: 0xCCCC,
            epoch,
            intent: KeyIntent::SelectDigit(3),
            verdict: KeyVerdict::EatAndStep,
            host_tx: Some(HostTransaction {
                delete_before_caret: 0,
                commit_text: None,
                preedit: None,
                caret_delta: 0,
            }),
            next_state: EditState::default(),
            next_hash: 0x33,
        },
    ];
    let frames_bytes = postcard::to_allocvec(&frames).expect("encode frames");
    let intent_a = postcard::to_allocvec(&KeyIntent::Char('a')).expect("encode intent");
    let intent_confirm = postcard::to_allocvec(&KeyIntent::Confirm).expect("encode intent");
    let bad_intent = [0x80u8]; // 不完整 varint → 畸形

    // ── spec_match（纯 Rust 入口）三条路径 ──
    tracking_begin();
    let hit = interp::spec_match(&frames_bytes, 0xBBBB, epoch, &KeyIntent::Char('a'));
    let (n, _) = tracking_end();
    assert_eq!(hit, 1);
    assert_eq!(n, 0, "spec_match 命中路径必须零堆分配");

    tracking_begin();
    let miss = interp::spec_match(&frames_bytes, 0x9999, epoch, &KeyIntent::Confirm);
    let (n, _) = tracking_end();
    assert_eq!(miss, -1);
    assert_eq!(n, 0, "spec_match 未命中路径必须零堆分配");

    tracking_begin();
    let bad = interp::spec_match(
        &frames_bytes[..frames_bytes.len() / 2],
        0xBBBB,
        epoch,
        &KeyIntent::Char('a'),
    );
    let (n, _) = tracking_end();
    assert_eq!(bad, -1);
    assert_eq!(n, 0, "spec_match 畸形/截断路径必须零堆分配");

    // ── taishen_interp_spec_match（C FFI 入口）三条路径 ──
    tracking_begin();
    // SAFETY: frames_bytes / intent_a 非空且指针有效。
    let ffi_hit = unsafe {
        interp::taishen_interp_spec_match(
            frames_bytes.as_ptr(),
            frames_bytes.len(),
            0xBBBB,
            epoch,
            intent_a.as_ptr(),
            intent_a.len(),
        )
    };
    let (n, _) = tracking_end();
    assert_eq!(ffi_hit, 1);
    assert_eq!(n, 0, "FFI spec_match 命中路径必须零堆分配");

    tracking_begin();
    // SAFETY: 指针有效，base_hash 不匹配。
    let ffi_miss = unsafe {
        interp::taishen_interp_spec_match(
            frames_bytes.as_ptr(),
            frames_bytes.len(),
            0x9999,
            epoch,
            intent_confirm.as_ptr(),
            intent_confirm.len(),
        )
    };
    let (n, _) = tracking_end();
    assert_eq!(ffi_miss, -1);
    assert_eq!(n, 0, "FFI spec_match 未命中路径必须零堆分配");

    tracking_begin();
    // SAFETY: bad_intent 为畸形 postcard，指针有效。
    let ffi_bad = unsafe {
        interp::taishen_interp_spec_match(
            frames_bytes.as_ptr(),
            frames_bytes.len(),
            0xBBBB,
            epoch,
            bad_intent.as_ptr(),
            bad_intent.len(),
        )
    };
    let (n, _) = tracking_end();
    assert_eq!(ffi_bad, -1);
    assert_eq!(n, 0, "FFI spec_match 畸形输入路径必须零堆分配");
}
