#![no_main]

use libfuzzer_sys::fuzz_target;
use protocol::{CapsMode, EditState, KeyIntent, ModeBits, Mods, PunctState, SpecialMode};

/// 最小 FIPS 180-4 SHA-256（前 128 位），用于构造穿透哈希检查的半结构化变异样本，
/// 让 libFuzzer 能够深入覆盖段表、DAG 校验、Mealy 边界与 `key()` 求值路径。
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

fn state_and_event_from_bytes(seed: &[u8]) -> (EditState, u32, Mods, CapsMode) {
    let b = |i: usize| seed.get(i).copied().unwrap_or(0);
    let mut st = EditState {
        mode: ModeBits(u16::from(b(0))),
        special: match b(1) % 4 {
            0 => SpecialMode::None,
            1 => SpecialMode::Calculator,
            2 => SpecialMode::NumberUpper,
            _ => SpecialMode::Unicode,
        },
        semicolon_active: (b(2) & 1) != 0,
        in_compose: (b(2) & 2) != 0,
        page_len: b(3) % 11,
        punct: PunctState {
            double_quote_open: (b(2) & 4) != 0,
            single_quote_open: (b(2) & 8) != 0,
            after_digit: (b(2) & 16) != 0,
        },
        ..EditState::default()
    };
    let buf_len = usize::from(b(4) % 8);
    for i in 0..buf_len {
        let ch = char::from(b'a' + (b(5 + i) % 26));
        let _ = st.buffer.push(ch);
    }
    st.cursor = b(5) % ((buf_len as u8) + 1);
    let code = u32::from_le_bytes([b(6), b(7), b(8), b(9)]);
    let mods = Mods(u16::from_le_bytes([b(10), b(11)]));
    let caps = match b(12) % 3 {
        0 => CapsMode::Lower,
        1 => CapsMode::ShiftUpper,
        _ => CapsMode::CapsLock,
    };
    (st, code, mods, caps)
}

fn exercise_loaded(graph: &interp::ClassifyGraph, raw_bytes: &[u8], seed: &[u8]) {
    let (state, code, mods, caps) = state_and_event_from_bytes(seed);
    let _ = interp::key(graph, &state, code, mods, caps);

    // 同步锤炼 C FFI 三入口（含合法与损坏的 postcard 状态缓冲区）
    let handle = unsafe { interp::taishen_interp_load(raw_bytes.as_ptr(), raw_bytes.len()) };
    if !handle.is_null() {
        let mut state_buf = [0u8; 2048];
        if let Ok(encoded) = postcard::to_slice(&state, &mut state_buf) {
            let mut out = [0u8; 64];
            let mut out_len = 0usize;
            let caps_u32 = match caps {
                CapsMode::Lower => 0,
                CapsMode::ShiftUpper => 1,
                CapsMode::CapsLock => 2,
            };
            let _ = unsafe {
                interp::taishen_interp_key(
                    handle,
                    encoded.as_ptr(),
                    encoded.len(),
                    code,
                    u32::from(mods.0),
                    caps_u32,
                    out.as_mut_ptr(),
                    out.len(),
                    &mut out_len,
                )
            };
        }
        // 畸形 postcard state 也绝不可 panic
        let mut out = [0u8; 16];
        let mut out_len = 0usize;
        let _ = unsafe {
            interp::taishen_interp_key(
                handle,
                seed.as_ptr(),
                seed.len(),
                code,
                u32::from(mods.0),
                0,
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        unsafe {
            drop(Box::from_raw(handle as *mut interp::ClassifyGraph));
        }
    }
}

/// 路径 C：从任意模糊字节构造结构合法的 TSCG 图，确保 libFuzzer 充分覆盖
/// `eval_key`、`lookup_keymap`、`eval_mealy` 与 `taishen_interp_key` 的全部指令与分支。
fn build_structured_graph(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 24 {
        return None;
    }
    let km_count = usize::from(data[0] % 8);
    let dag_count = usize::from(data[1] % 32) + 1;
    let mealy_count = usize::from(data[2] % 8);

    // 合法 UTF-8 标点字符串池
    const POOL: &str = ".。“”‘’（）——……，？！";
    let pool_bytes = POOL.as_bytes();
    let char_bounds: [usize; 14] = [0, 1, 4, 7, 10, 13, 16, 19, 22, 25, 28, 31, 34, 37];

    let mut keymap = Vec::with_capacity(km_count * 12);
    let mut cur_code = 0u32;
    for i in 0..km_count {
        let off = (3 + i * 3) % data.len();
        cur_code = cur_code.saturating_add(u32::from(data[off]) + 1);
        let mods = u16::from(data[(off + 1) % data.len()] & 0x0F);
        let keypad = data[(off + 2) % data.len()] & 1;
        let intent = u32::from((data[off] % 21) + 1); // 1..=21 均为合法 unit KeyIntent
        keymap.extend_from_slice(&cur_code.to_le_bytes());
        keymap.extend_from_slice(&mods.to_le_bytes());
        keymap.push(keypad);
        keymap.push(0);
        keymap.extend_from_slice(&intent.to_le_bytes());
    }

    const VALID_VARS: [u8; 20] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E,
        0x10, 0x11, 0x12, 0x13, 0x14,
    ];
    let mut dag = Vec::with_capacity(dag_count * 12);
    for i in 0..dag_count {
        let base = (4 + i * 5) % data.len();
        let b0 = data[base];
        let b1 = data[(base + 1) % data.len()];
        let b2 = data[(base + 2) % data.len()];
        let b3 = data[(base + 3) % data.len()];
        let b4 = data[(base + 4) % data.len()];
        let is_last = i + 1 == dag_count;
        if is_last || (b0 & 0x07) == 0 {
            // 终止节点：RET_PASS / RET_EAT / RET_EAT_STEP / EXEC_MEALY
            let (op, imm) = match b1 % 4 {
                0 => (0x10u8, 0u32),
                1 => (0x11u8, u32::from(b2 % 22)),
                2 => (0x12u8, u32::from(b2 % 22)),
                _ => (0x13u8, u32::from(b2 % 8)),
            };
            dag.push(op);
            dag.push(0);
            dag.extend_from_slice(&imm.to_le_bytes());
            dag.extend_from_slice(&0xFFFFu16.to_le_bytes());
            dag.extend_from_slice(&0xFFFFu16.to_le_bytes());
            dag.extend_from_slice(&0u16.to_le_bytes());
        } else {
            // 分支节点：严格前向跳转
            let op = (b0 % 6) + 1; // 0x01..=0x06
            let var_id = VALID_VARS[usize::from(b1) % VALID_VARS.len()];
            let rem = dag_count - 1 - i;
            let t_next = (i + 1 + (usize::from(b2) % rem)) as u16;
            let f_next = (i + 1 + (usize::from(b3) % rem)) as u16;
            let imm = u32::from_le_bytes([b2, b3, b4, 0]);
            dag.push(op);
            dag.push(var_id);
            dag.extend_from_slice(&imm.to_le_bytes());
            dag.extend_from_slice(&t_next.to_le_bytes());
            dag.extend_from_slice(&f_next.to_le_bytes());
            dag.extend_from_slice(&0u16.to_le_bytes());
        }
    }

    let mut mealy = Vec::with_capacity(mealy_count * 16);
    for i in 0..mealy_count {
        let base = (7 + i * 4) % data.len();
        let key_code = u16::from(data[base] % 8);
        let guard_mask = data[(base + 1) % data.len()] & 0x0F;
        let guard_val = data[(base + 2) % data.len()] & guard_mask;
        let s_idx = usize::from(data[(base + 3) % data.len()]) % (char_bounds.len() - 1);
        let e_idx = (s_idx + 1 + (usize::from(data[base]) % 2)).min(char_bounds.len() - 1);
        let str_off = char_bounds[s_idx] as u32;
        let str_len = (char_bounds[e_idx] - char_bounds[s_idx]) as u16;
        let caret_delta = if e_idx - s_idx == 2 { -1i8 } else { 0i8 };
        let state_xor = data[base] & 0x0E;
        let state_clear = data[(base + 1) % data.len()] & 0x0E;

        mealy.extend_from_slice(&key_code.to_le_bytes());
        mealy.push(guard_mask);
        mealy.push(guard_val);
        mealy.extend_from_slice(&str_off.to_le_bytes());
        mealy.extend_from_slice(&str_len.to_le_bytes());
        mealy.push(caret_delta as u8);
        mealy.push(state_xor);
        mealy.push(state_clear);
        mealy.extend_from_slice(&[0u8; 3]);
    }

    let mut out =
        Vec::with_capacity(0x3C + keymap.len() + dag.len() + mealy.len() + pool_bytes.len());
    out.extend_from_slice(b"TSCG");
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0x07u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);

    let mut cur = 0x3Cu32;
    let km_off = if keymap.is_empty() { 0 } else { cur };
    cur += keymap.len() as u32;
    let dag_off = cur;
    cur += dag.len() as u32;
    let mealy_off = if mealy.is_empty() { 0 } else { cur };
    cur += mealy.len() as u32;
    let str_off = cur;

    out.extend_from_slice(&km_off.to_le_bytes());
    out.extend_from_slice(&(km_count as u32).to_le_bytes());
    out.extend_from_slice(&dag_off.to_le_bytes());
    out.extend_from_slice(&(dag_count as u32).to_le_bytes());
    out.extend_from_slice(&mealy_off.to_le_bytes());
    out.extend_from_slice(&(mealy_count as u32).to_le_bytes());
    out.extend_from_slice(&str_off.to_le_bytes());
    out.extend_from_slice(&(pool_bytes.len() as u32).to_le_bytes());

    out.extend_from_slice(&keymap);
    out.extend_from_slice(&dag);
    out.extend_from_slice(&mealy);
    out.extend_from_slice(pool_bytes);

    let hash = sha256_128(&out[0x1C..]);
    out[0x0C..0x1C].copy_from_slice(&hash);
    Some(out)
}

fuzz_target!(|data: &[u8]| {
    // 路径 A：完全未信任原始字节（校验任何畸形输入不 panic、不越界）
    if let Some(g) = interp::load(data) {
        exercise_loaded(&g, data, data);
    }
    assert_eq!(interp::spec_match(data, 0, 0, &KeyIntent::Confirm), -1);

    // 路径 B：自动修复 magic / version / flags / content_hash，让 fuzzer 穿透哈希直达段表与 DAG/Mealy 校验
    if data.len() >= 0x3C {
        let mut repaired = data.to_vec();
        repaired[0..4].copy_from_slice(b"TSCG");
        repaired[4..6].copy_from_slice(&1u16.to_le_bytes());
        repaired[6..8].copy_from_slice(&0u16.to_le_bytes());
        if (data[0] & 1) == 0 {
            let feat =
                u32::from_le_bytes([repaired[8], repaired[9], repaired[10], repaired[11]]) & 0x07;
            repaired[8..12].copy_from_slice(&feat.to_le_bytes());
        }
        let hash = sha256_128(&repaired[0x1C..]);
        repaired[0x0C..0x1C].copy_from_slice(&hash);

        if let Some(g) = interp::load(&repaired) {
            exercise_loaded(&g, &repaired, data);
        }
    }

    // 路径 C：结构化合法图 + 随机状态/按键/FFI 锤炼全求值路径
    if let Some(structured) = build_structured_graph(data) {
        if let Some(g) = interp::load(&structured) {
            exercise_loaded(&g, &structured, data);
        }
    }
});
