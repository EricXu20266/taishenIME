//! 零堆分配验证测试：`interp::key` 在求值期间绝不触发任何堆分配。

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::alloc::System;

use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, Mods};

struct CountingAlloc;

static TRACKING: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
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
    //   0: EQ(code=0x10, 0x20) -> 2 else 1
    //   1: EQ(code=0x10, 0xBE) -> 3 else 4
    //   2: RET_EAT_STEP(imm=0)
    //   3: EXEC_MEALY(key_code=1)
    //   4: RET_PASS
    // Mealy: key_code=1, guard_mask=0, guard_val=0 -> "。"
    let strpool = "。".as_bytes();
    let header_size = 0x3Cu32;
    let keymap_off = header_size;
    let keymap_len = 1u32;
    let dag_off = keymap_off + 12;
    let dag_len = 5u32;
    let mealy_off = dag_off + dag_len * 12;
    let mealy_len = 1u32;
    let strpool_off = mealy_off + 16;
    let strpool_len = strpool.len() as u32;

    let mut buf = Vec::new();
    buf.extend_from_slice(b"TSCG");
    buf.extend_from_slice(&1u16.to_le_bytes()); // isa_version = 1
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
    push_node(&mut buf, 0x01, 0x10, 0x20, 2, 1);
    push_node(&mut buf, 0x01, 0x10, 0xBE, 3, 4);
    push_node(&mut buf, 0x12, 0x00, 0, 0xFFFF, 0xFFFF);
    push_node(&mut buf, 0x13, 0x00, 1, 0xFFFF, 0xFFFF);
    push_node(&mut buf, 0x10, 0x00, 0, 0xFFFF, 0xFFFF);

    // Mealy entry
    buf.extend_from_slice(&1u16.to_le_bytes()); // key_code
    buf.push(0); // guard_mask
    buf.push(0); // guard_val
    buf.extend_from_slice(&0u32.to_le_bytes()); // str_off
    buf.extend_from_slice(&(strpool.len() as u16).to_le_bytes()); // str_len
    buf.push(0); // caret_delta
    buf.push(0); // state_xor
    buf.push(0); // state_clear
    buf.extend_from_slice(&[0u8; 3]); // pad

    buf.extend_from_slice(strpool);

    let hash = sha256_128(&buf[0x1C..]);
    buf[0x0C..0x1C].copy_from_slice(&hash);
    buf
}

#[test]
fn key_path_performs_zero_heap_allocations() {
    let raw = build_sample_graph();
    let graph = interp::load(&raw).expect("sample graph must load");
    let state = EditState::default();

    ALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);

    let r1 = interp::key(&graph, &state, 0x20, Mods::NONE, CapsMode::Lower);
    let r2 = interp::key(&graph, &state, 0xBE, Mods::NONE, CapsMode::Lower);
    let r3 = interp::key(&graph, &state, 0x41, Mods::NONE, CapsMode::Lower);

    TRACKING.store(false, Ordering::SeqCst);
    let allocs = ALLOC_COUNT.load(Ordering::SeqCst);

    assert_eq!(r1, (KeyVerdict::EatAndStep, Some(KeyIntent::Confirm)));
    assert_eq!(r2, (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。'))));
    assert_eq!(r3, (KeyVerdict::Pass, None));
    assert_eq!(allocs, 0, "interp::key 路径发生意外堆分配: {allocs} 次");
}
