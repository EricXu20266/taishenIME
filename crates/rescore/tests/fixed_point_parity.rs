use rescore::{
    FIXED_POINT_SPEC_VERSION, FixedBlockView, FixedTransformerView, FixedWeight2DView, GROUP_SIZE,
    LOGZ_TILE_V_BLK, MAX_SAFE_DOT_LEN, Q_ONE, QuantizedMultiplier, SimdKernel, add_inplace_q16,
    apply_multiplier, apply_multiplier_i64, attn_scale_qm, dot_i8, dot_i8_g32_groups,
    dot_i8_g32_scaled, dot_i8_scalar, emb_lookup_add_pos_q16, eval_sequence_fixed_trace,
    exp_neg_q16_to_q30, f16_bits_to_q16, f32_bits_to_q16, f32_bits_to_q32_u32, gelu_inplace_q16,
    isqrt_u128, layernorm_q16, linear_w8a8_g32_batch, ln_sum_q30_to_q16, logsumexp_q16,
    logsumexp_tiled_q16, matvec_row_i8_g32, q16_sum_to_log_prob, quantize_act_g32_q16,
    quantize_multiplier, quantize_multiplier_div127_from_bits, quantize_q16_row_to_w8g32,
    round_shift_right_i64, sat_i32, softmax_q16_to_q30,
};

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_i8(&mut self) -> i8 {
        (self.next_u64() & 0xFF) as i8
    }

    fn next_sym_i8(&mut self) -> i8 {
        // 对称 [-127, +127]
        let v = (self.next_u64() % 255) as i32 - 127;
        v as i8
    }

    fn next_q16(&mut self, max_abs_units: i32) -> i32 {
        let span = (max_abs_units as i64) * (Q_ONE as i64);
        let r = (self.next_u64() % ((2 * span + 1) as u64)) as i64 - span;
        r as i32
    }
}

fn fnv1a_i32_slice(seed: u64, data: &[i32]) -> u64 {
    let mut h = seed;
    for &v in data {
        for b in v.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

#[test]
fn test_dot_i8_bit_exact_boundary_and_random_across_kernels() {
    let active = SimdKernel::detect();
    let lengths = [
        0usize, 1, 2, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 65, 127, 128, 255, 256,
        513, 1024, 4096,
    ];

    for &len in &lengths {
        let cases: [(&str, Vec<i8>, Vec<i8>); 5] = [
            ("all_zero", vec![0; len], vec![0; len]),
            ("all_pos127", vec![127; len], vec![127; len]),
            ("all_neg127", vec![-127; len], vec![127; len]),
            ("all_neg128", vec![-128; len], vec![-128; len]),
            (
                "alternating",
                (0..len)
                    .map(|i| if i % 2 == 0 { 127 } else { -128 })
                    .collect(),
                (0..len)
                    .map(|i| if i % 3 == 0 { -128 } else { 127 })
                    .collect(),
            ),
        ];
        for (name, a, b) in cases {
            let s = dot_i8_scalar(&a, &b);
            let k = dot_i8(&a, &b, active);
            assert_eq!(
                k, s,
                "dot_i8 mismatch ({name}, len={len}, kernel={active:?})"
            );
            let mut expected: i64 = 0;
            for (&x, &y) in a.iter().zip(&b) {
                expected += (x as i64) * (y as i64);
            }
            assert_eq!(
                s as i64, expected,
                "scalar vs i64 mismatch ({name}, len={len})"
            );
        }
    }

    // 最大安全无溢出上界实测（全 -128 * -128）
    let a_max = vec![-128i8; MAX_SAFE_DOT_LEN];
    let b_max = vec![-128i8; MAX_SAFE_DOT_LEN];
    let expected_max = (MAX_SAFE_DOT_LEN as i32) * 16_384;
    assert_eq!(expected_max, 2_147_467_264);
    assert_eq!(dot_i8_scalar(&a_max, &b_max), expected_max);
    assert_eq!(dot_i8(&a_max, &b_max, active), expected_max);

    // 200 组随机长度与随机内容对拍
    let mut rng = XorShift64(0x2026_1207_CAFE_BABE);
    for trial in 0..200 {
        let len = (rng.next_u64() % 1050) as usize;
        let a: Vec<i8> = (0..len).map(|_| rng.next_i8()).collect();
        let b: Vec<i8> = (0..len).map(|_| rng.next_i8()).collect();
        let s = dot_i8_scalar(&a, &b);
        let k = dot_i8(&a, &b, active);
        assert_eq!(k, s, "random dot_i8 mismatch at trial={trial}, len={len}");
    }
}

#[test]
fn test_g32_gemm_batch_bit_exact_across_kernels() {
    let active = SimdKernel::detect();
    let mut rng = XorShift64(0x9E37_79B9_7F4A_7C15);

    for &(bsz, n, k) in &[
        (1, 1, 32),
        (1, 4, 32),
        (1, 7, 64),
        (2, 5, 64),
        (3, 9, 128),
        (4, 16, 256),
        (5, 130, 256),
        (6, 129, 256),
        (7, 35, 1024),
        (8, 33, 256),
        (9, 5, 1056),
        (11, 19, 256),
        (12, 17, 256),
        (13, 257, 64),
        (14, 15, 512),
        (15, 19, 256),
        (16, 33, 256),
        (17, 21, 256),
        (29, 37, 256),
        (31, 13, 1024),
        (32, 25, 256),
    ] {
        let ng = k / GROUP_SIZE;
        let w_q: Vec<i8> = (0..n * k).map(|_| rng.next_sym_i8()).collect();
        let w_qms: Vec<QuantizedMultiplier> = (0..n * ng)
            .map(|i| {
                let scale = if i % 29 == 0 {
                    0.0f32
                } else if i % 43 == 0 {
                    // 触发 shift > -2 回退路径，验证与标量逐位一致
                    200.0f32
                } else {
                    0.0005f32 + ((rng.next_u64() % 1000) as f32) * 0.00004f32
                };
                quantize_multiplier_div127_from_bits(scale.to_bits())
            })
            .collect();
        let bias: Vec<i32> = (0..n).map(|_| rng.next_q16(8)).collect();
        let x_q16: Vec<i32> = (0..bsz * k).map(|_| rng.next_q16(12)).collect();
        let mut q_x = vec![0i8; bsz * k];
        let mut x_max = vec![0u32; bsz * ng];
        for m in 0..bsz {
            quantize_act_g32_q16(
                &x_q16[m * k..(m + 1) * k],
                &mut q_x[m * k..(m + 1) * k],
                &mut x_max[m * ng..(m + 1) * ng],
            );
        }

        // 单行分组点积对拍
        let mut g_scalar = vec![0i32; ng];
        let mut g_active = vec![0i32; ng];
        dot_i8_g32_groups(&w_q[..k], &q_x[..k], &mut g_scalar, SimdKernel::Scalar);
        dot_i8_g32_groups(&w_q[..k], &q_x[..k], &mut g_active, active);
        assert_eq!(g_active, g_scalar);

        let scaled_s = dot_i8_g32_scaled(
            &w_q[..k],
            &w_qms[..ng],
            &q_x[..k],
            &x_max[..ng],
            SimdKernel::Scalar,
        );
        let scaled_a = dot_i8_g32_scaled(&w_q[..k], &w_qms[..ng], &q_x[..k], &x_max[..ng], active);
        assert_eq!(scaled_a, scaled_s);

        let mut y_scalar = vec![0i32; bsz * n];
        let mut y_active = vec![0i32; bsz * n];
        linear_w8a8_g32_batch(
            &w_q,
            &w_qms,
            n,
            k,
            Some(&bias),
            &q_x,
            &x_max,
            &mut y_scalar,
            bsz,
            SimdKernel::Scalar,
        );
        linear_w8a8_g32_batch(
            &w_q,
            &w_qms,
            n,
            k,
            Some(&bias),
            &q_x,
            &x_max,
            &mut y_active,
            bsz,
            active,
        );
        assert_eq!(
            y_active, y_scalar,
            "linear_w8a8_g32_batch mismatch for bsz={bsz}, n={n}, k={k}, kernel={active:?}"
        );

        // 与逐行 matvec_row_i8_g32 严格逐位一致（杜绝冷/热缓存漂移）
        for m in 0..bsz {
            for row in 0..n {
                let single = matvec_row_i8_g32(
                    &w_q[row * k..(row + 1) * k],
                    &w_qms[row * ng..(row + 1) * ng],
                    &q_x[m * k..(m + 1) * k],
                    &x_max[m * ng..(m + 1) * ng],
                    bias[row],
                    active,
                );
                assert_eq!(single, y_scalar[m * n + row]);
            }
        }
    }
}

#[test]
fn test_quantized_multiplier_and_special_values() {
    assert_eq!(quantize_multiplier(0.0), QuantizedMultiplier::ZERO);
    assert_eq!(quantize_multiplier(-1.0), QuantizedMultiplier::ZERO);
    assert_eq!(quantize_multiplier(f32::NAN), QuantizedMultiplier::ZERO);
    assert_eq!(
        quantize_multiplier(f32::INFINITY),
        QuantizedMultiplier::ZERO
    );
    assert_eq!(
        quantize_multiplier(f32::NEG_INFINITY),
        QuantizedMultiplier::ZERO
    );

    let one = quantize_multiplier(1.0);
    assert_eq!(one, QuantizedMultiplier::ONE);
    assert_eq!(apply_multiplier(123_456, one), 123_456);
    assert_eq!(apply_multiplier(-123_456, one), -123_456);
    assert_eq!(apply_multiplier(i32::MAX, one), i32::MAX);
    assert_eq!(apply_multiplier(i32::MIN, one), i32::MIN);

    // 饱和行为验证
    let big = quantize_multiplier(1024.0);
    assert_eq!(apply_multiplier(10_000_000, big), i32::MAX);
    assert_eq!(apply_multiplier(-10_000_000, big), i32::MIN);

    // f32_bits_to_q16 特殊值与普通值
    assert_eq!(f32_bits_to_q16(f32::NAN.to_bits()), i32::MIN);
    assert_eq!(f32_bits_to_q16(f32::NEG_INFINITY.to_bits()), i32::MIN);
    assert_eq!(f32_bits_to_q16(f32::INFINITY.to_bits()), i32::MAX);
    assert_eq!(f32_bits_to_q16(0.0f32.to_bits()), 0);
    assert_eq!(f32_bits_to_q16((-0.0f32).to_bits()), 0);
    assert_eq!(f32_bits_to_q16(1.0f32.to_bits()), Q_ONE);
    assert_eq!(f32_bits_to_q16((-1.5f32).to_bits()), -(Q_ONE + Q_ONE / 2));
    assert_eq!(f32_bits_to_q16(100_000.0f32.to_bits()), i32::MAX);
    assert_eq!(f32_bits_to_q16((-100_000.0f32).to_bits()), i32::MIN);

    // f16_bits_to_q16
    assert_eq!(f16_bits_to_q16(0x0000), 0); // +0.0
    assert_eq!(f16_bits_to_q16(0x8000), 0); // -0.0
    assert_eq!(f16_bits_to_q16(0x3C00), Q_ONE); // +1.0
    assert_eq!(f16_bits_to_q16(0xBE00), -(Q_ONE + Q_ONE / 2)); // -1.5
    assert_eq!(f16_bits_to_q16(0x7C00), i32::MAX); // +Inf
    assert_eq!(f16_bits_to_q16(0xFC00), i32::MIN); // -Inf
    assert_eq!(f16_bits_to_q16(0x7E00), i32::MIN); // NaN

    // eps = 1e-5 -> Q0.32 ≈ 42950
    let eps_q32 = f32_bits_to_q32_u32(1e-5f32.to_bits());
    assert!((eps_q32 as i64 - 42_950).abs() <= 1, "eps_q32={eps_q32}");

    // 精度对照 f64
    let mut rng = XorShift64(0x1234_5678_9ABC_DEF0);
    for _ in 0..5000 {
        let exp = (rng.next_u64() % 20) as i32 - 12; // 2^-12 .. 2^7
        let frac = 0.5f64 + ((rng.next_u64() % 10_000) as f64) / 20_000.0;
        let scale = (frac * 2.0f64.powi(exp)) as f32;
        let qm = quantize_multiplier_div127_from_bits(scale.to_bits());
        let x = ((rng.next_u64() % 1_000_000_000) as i64) - 500_000_000;
        let got = apply_multiplier_i64(x, qm);
        let expected = ((x as f64) * (scale as f64 / 127.0)).round() as i64;
        assert!(
            (got - expected).abs() <= 2,
            "scale={scale}, x={x}, got={got}, expected={expected}"
        );
    }

    // round_shift_right_i64 与 q16_sum_to_log_prob 边界
    assert_eq!(round_shift_right_i64(32, 6), 1);
    assert_eq!(round_shift_right_i64(-32, 6), -1);
    assert_eq!(round_shift_right_i64(31, 6), 0);
    assert_eq!(q16_sum_to_log_prob(Q_ONE as i64), 1024);
    assert_eq!(q16_sum_to_log_prob(-(Q_ONE as i64)), -1024);
    assert_eq!(q16_sum_to_log_prob(i64::MAX), i32::MAX);
    assert_eq!(q16_sum_to_log_prob(i64::MIN), i32::MIN);
    assert_eq!(sat_i32(i64::MAX), i32::MAX);
    assert_eq!(sat_i32(i64::MIN), i32::MIN);
}

#[test]
fn test_isqrt_u128_exactness() {
    for n in 0u128..10_000 {
        let r = isqrt_u128(n) as u128;
        assert!(r * r <= n && (r + 1) * (r + 1) > n, "n={n}, r={r}");
        assert_eq!(r, n.isqrt());
    }
    let edges = [
        u64::MAX as u128,
        (u64::MAX as u128) + 1,
        1u128 << 64,
        1u128 << 80,
        1u128 << 126,
        u128::MAX - 1,
        u128::MAX,
    ];
    for n in edges {
        let r = isqrt_u128(n);
        assert_eq!(r as u128, n.isqrt(), "edge n={n}");
    }
    let mut rng = XorShift64(0xDEAD_BEEF_F00D_CAFE);
    for _ in 0..2000 {
        let lo = rng.next_u64() as u128;
        let hi = rng.next_u64() as u128;
        let n = (hi << 64) | lo;
        assert_eq!(isqrt_u128(n) as u128, n.isqrt());
    }
}

#[test]
fn test_nonlinear_ops_precision_and_overflow_safety() {
    // 1. exp_neg_q16_to_q30 精度与单调性
    assert_eq!(exp_neg_q16_to_q30(0), 1 << 30);
    assert_eq!(exp_neg_q16_to_q30(100), 1 << 30);
    assert_eq!(exp_neg_q16_to_q30(i32::MIN), 0);
    let mut prev = u32::MAX;
    let mut max_exp_err = 0.0f64;
    for step in 0..=4000 {
        let dx = -step * 327; // 0 .. -19.96
        let got_u = exp_neg_q16_to_q30(dx);
        assert!(got_u <= prev, "exp 非单调 at dx={dx}: {got_u} > {prev}");
        prev = got_u;
        let got = (got_u as f64) / ((1u64 << 30) as f64);
        let expected = ((dx as f64) / (Q_ONE as f64)).exp();
        let err = (got - expected).abs();
        if err > max_exp_err {
            max_exp_err = err;
        }
    }
    assert!(max_exp_err < 5e-7, "exp max_err={max_exp_err}");

    // 2. ln_sum_q30_to_q16 精度
    assert_eq!(ln_sum_q30_to_q16(0), 0);
    assert_eq!(ln_sum_q30_to_q16(1 << 30), 0);
    let mut max_ln_err = 0.0f64;
    for k in 0..1000 {
        let v = 1.0f64 + (k as f64) * 7.5; // 1 .. 7500
        let s_q30 = (v * ((1u64 << 30) as f64)).round() as u64;
        let got = (ln_sum_q30_to_q16(s_q30) as f64) / (Q_ONE as f64);
        let expected = ((s_q30 as f64) / ((1u64 << 30) as f64)).ln();
        let err = (got - expected).abs();
        if err > max_ln_err {
            max_ln_err = err;
        }
    }
    assert!(max_ln_err < 2e-5, "ln max_err={max_ln_err}");

    // 3. GELU (erf & tanh) 精度与极值饱和
    let mut g_vec: Vec<i32> = (-2000..=2000).map(|i| i * 328).collect(); // -10.0 .. +10.0
    let g_orig = g_vec.clone();
    gelu_inplace_q16(&mut g_vec, false);
    let mut max_gelu_err = 0.0f64;
    for (&x_q, &y_q) in g_orig.iter().zip(&g_vec) {
        let x = (x_q as f64) / (Q_ONE as f64);
        // 高精度 erf (A&S 7.1.26)
        let ax = (x * core::f64::consts::FRAC_1_SQRT_2).abs();
        let t = 1.0 / (1.0 + 0.3275911 * ax);
        let poly = (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
            + 0.254829592)
            * t;
        let erf_v = if x < 0.0 {
            -(1.0 - poly * (-ax * ax).exp())
        } else {
            1.0 - poly * (-ax * ax).exp()
        };
        let expected = 0.5 * x * (1.0 + erf_v);
        let got = (y_q as f64) / (Q_ONE as f64);
        let err = (got - expected).abs();
        if err > max_gelu_err {
            max_gelu_err = err;
        }
    }
    assert!(max_gelu_err < 3e-5, "gelu(erf) max_err={max_gelu_err}");

    let mut extreme = [i32::MIN, -10 * Q_ONE, 0, 10 * Q_ONE, i32::MAX];
    gelu_inplace_q16(&mut extreme, false);
    assert_eq!(extreme, [0, 0, 0, 10 * Q_ONE, i32::MAX]);

    // 4. LayerNorm 精度与全零安全
    let d = 256usize;
    let mut rng = XorShift64(0xABCD_1234_5678_90EF);
    let inp: Vec<i32> = (0..d).map(|_| rng.next_q16(120)).collect();
    let ln_w: Vec<i32> = (0..d).map(|_| Q_ONE / 2 + (rng.next_q16(1) / 4)).collect();
    let ln_b: Vec<i32> = (0..d).map(|_| rng.next_q16(1)).collect();
    let mut out = vec![0i32; d];
    let eps_q32 = f32_bits_to_q32_u32(1e-5f32.to_bits());
    layernorm_q16(&inp, &mut out, &ln_w, &ln_b, 1, d, eps_q32);

    let inp_f: Vec<f64> = inp.iter().map(|&v| (v as f64) / (Q_ONE as f64)).collect();
    let mean = inp_f.iter().sum::<f64>() / (d as f64);
    let var = inp_f.iter().map(|&v| (v - mean) * (v - mean)).sum::<f64>() / (d as f64);
    let inv_std = 1.0 / (var + 1e-5).sqrt();
    let mut max_ln_op_err = 0.0f64;
    for i in 0..d {
        let exp_y = (inp_f[i] - mean) * inv_std * (ln_w[i] as f64 / Q_ONE as f64)
            + (ln_b[i] as f64 / Q_ONE as f64);
        let got_y = (out[i] as f64) / (Q_ONE as f64);
        let err = (got_y - exp_y).abs();
        if err > max_ln_op_err {
            max_ln_op_err = err;
        }
    }
    assert!(max_ln_op_err < 5e-5, "layernorm max_err={max_ln_op_err}");

    let zeros = vec![0i32; d];
    let mut zero_out = vec![0i32; d];
    layernorm_q16(&zeros, &mut zero_out, &ln_w, &ln_b, 1, d, eps_q32);
    assert_eq!(zero_out, ln_b);

    // 5. Softmax & LogSumExp (V=7396)
    let scores = [3 * Q_ONE, -2 * Q_ONE, 5 * Q_ONE, -100 * Q_ONE, 5 * Q_ONE];
    let mut w_q30 = [0i64; 5];
    softmax_q16_to_q30(&scores, &mut w_q30);
    let w_sum: i64 = w_q30.iter().sum();
    assert!((w_sum - (1i64 << 30)).abs() <= 4, "softmax sum={w_sum}");
    assert_eq!(w_q30[2], w_q30[4]);
    assert_eq!(w_q30[3], 0);

    let logits: Vec<i32> = (0..7396).map(|_| rng.next_q16(15)).collect();
    let lse_full = logsumexp_q16(&logits);
    let lse_tiled = logsumexp_tiled_q16(&logits, LOGZ_TILE_V_BLK);
    assert!(
        (lse_full - lse_tiled).abs() <= 1,
        "full={lse_full}, tiled={lse_tiled}"
    );
    let max_f = logits
        .iter()
        .map(|&v| v as f64 / Q_ONE as f64)
        .fold(f64::NEG_INFINITY, f64::max);
    let sum_f: f64 = logits
        .iter()
        .map(|&v| ((v as f64 / Q_ONE as f64) - max_f).exp())
        .sum();
    let exp_lse = max_f + sum_f.ln();
    let got_lse = (lse_tiled as f64) / (Q_ONE as f64);
    assert!(
        (got_lse - exp_lse).abs() < 3e-5,
        "lse diff: got={got_lse}, exp={exp_lse}"
    );

    // 6. add_inplace_q16 饱和安全
    let mut sat_dst = [i32::MAX - 5, i32::MIN + 5];
    add_inplace_q16(&mut sat_dst, &[100, -100]);
    assert_eq!(sat_dst, [i32::MAX, i32::MIN]);

    // 7. attn_scale_qm(32) 精度验证
    let sc = attn_scale_qm(32);
    let got_sc = (apply_multiplier_i64(1i64 << 40, sc) as f64) / ((1u64 << 40) as f64);
    let exp_sc = 1.0 / (32.0f64.sqrt() * (Q_ONE as f64));
    assert!(((got_sc - exp_sc) / exp_sc).abs() < 1e-6);
}

#[test]
fn test_synthetic_transformer_end_to_end_bit_exact_and_stable_digest() {
    assert_eq!(FIXED_POINT_SPEC_VERSION, 1);

    // 构造小型确定性合成 CharTransformer (d=32, L=2, H=4, V=170, max_len=32)
    let d = 32usize;
    let l_cnt = 2usize;
    let n_heads = 4usize;
    let v = 170usize;
    let max_len = 32usize;
    let mut rng = XorShift64(0x2026_1130_512B_0001);

    let make_w =
        |rng: &mut XorShift64, rows: usize, cols: usize| -> (Vec<i8>, Vec<QuantizedMultiplier>) {
            let ng = cols / GROUP_SIZE;
            let mut q = vec![0i8; rows * cols];
            let mut qms = vec![QuantizedMultiplier::ZERO; rows * ng];
            let mut row_buf = vec![0i32; cols];
            for r in 0..rows {
                for c in &mut row_buf {
                    *c = rng.next_q16(1) / 3;
                }
                quantize_q16_row_to_w8g32(
                    &row_buf,
                    &mut q[r * cols..(r + 1) * cols],
                    &mut qms[r * ng..(r + 1) * ng],
                );
            }
            (q, qms)
        };

    let (emb_q, emb_qm) = make_w(&mut rng, v, d);
    let pos_emb: Vec<i32> = (0..max_len * d).map(|_| rng.next_q16(1) / 4).collect();
    let ln_f_w: Vec<i32> = (0..d).map(|_| Q_ONE).collect();
    let ln_f_b: Vec<i32> = (0..d).map(|_| rng.next_q16(1) / 8).collect();
    let out_bias: Vec<i32> = (0..v).map(|_| rng.next_q16(2)).collect();

    struct OwnedBlock {
        ln1_w: Vec<i32>,
        ln1_b: Vec<i32>,
        qkv_q: Vec<i8>,
        qkv_qm: Vec<QuantizedMultiplier>,
        qkv_b: Vec<i32>,
        proj_q: Vec<i8>,
        proj_qm: Vec<QuantizedMultiplier>,
        proj_b: Vec<i32>,
        ln2_w: Vec<i32>,
        ln2_b: Vec<i32>,
        fc_in_q: Vec<i8>,
        fc_in_qm: Vec<QuantizedMultiplier>,
        fc_in_b: Vec<i32>,
        fc_out_q: Vec<i8>,
        fc_out_qm: Vec<QuantizedMultiplier>,
        fc_out_b: Vec<i32>,
    }

    let mut owned_blocks = Vec::with_capacity(l_cnt);
    for _ in 0..l_cnt {
        let (qkv_q, qkv_qm) = make_w(&mut rng, 3 * d, d);
        let (proj_q, proj_qm) = make_w(&mut rng, d, d);
        let (fc_in_q, fc_in_qm) = make_w(&mut rng, 4 * d, d);
        let (fc_out_q, fc_out_qm) = make_w(&mut rng, d, 4 * d);
        owned_blocks.push(OwnedBlock {
            ln1_w: (0..d).map(|_| Q_ONE).collect(),
            ln1_b: (0..d).map(|_| rng.next_q16(1) / 10).collect(),
            qkv_q,
            qkv_qm,
            qkv_b: (0..3 * d).map(|_| rng.next_q16(1) / 8).collect(),
            proj_q,
            proj_qm,
            proj_b: (0..d).map(|_| rng.next_q16(1) / 8).collect(),
            ln2_w: (0..d).map(|_| Q_ONE).collect(),
            ln2_b: (0..d).map(|_| rng.next_q16(1) / 10).collect(),
            fc_in_q,
            fc_in_qm,
            fc_in_b: (0..4 * d).map(|_| rng.next_q16(1) / 8).collect(),
            fc_out_q,
            fc_out_qm,
            fc_out_b: (0..d).map(|_| rng.next_q16(1) / 8).collect(),
        });
    }

    let block_views: Vec<FixedBlockView<'_>> = owned_blocks
        .iter()
        .map(|b| FixedBlockView {
            ln1_w: &b.ln1_w,
            ln1_b: &b.ln1_b,
            qkv_w: FixedWeight2DView {
                rows: 3 * d,
                cols: d,
                q_w: &b.qkv_q,
                w_qms: &b.qkv_qm,
            },
            qkv_b: &b.qkv_b,
            proj_w: FixedWeight2DView {
                rows: d,
                cols: d,
                q_w: &b.proj_q,
                w_qms: &b.proj_qm,
            },
            proj_b: &b.proj_b,
            ln2_w: &b.ln2_w,
            ln2_b: &b.ln2_b,
            fc_in_w: FixedWeight2DView {
                rows: 4 * d,
                cols: d,
                q_w: &b.fc_in_q,
                w_qms: &b.fc_in_qm,
            },
            fc_in_b: &b.fc_in_b,
            fc_out_w: FixedWeight2DView {
                rows: d,
                cols: 4 * d,
                q_w: &b.fc_out_q,
                w_qms: &b.fc_out_qm,
            },
            fc_out_b: &b.fc_out_b,
        })
        .collect();

    let model = FixedTransformerView {
        d_model: d,
        n_heads,
        max_seq_len: max_len,
        vocab_size: v,
        eps_q32: f32_bits_to_q32_u32(1e-5f32.to_bits()),
        use_tanh_gelu: false,
        emb_w: FixedWeight2DView {
            rows: v,
            cols: d,
            q_w: &emb_q,
            w_qms: &emb_qm,
        },
        pos_emb_q16: &pos_emb,
        blocks: &block_views,
        ln_f_w: &ln_f_w,
        ln_f_b: &ln_f_b,
        out_bias_q16: &out_bias,
    };

    let input_ids = [1u16, 10, 25, 42, 88, 120, 7, 99];
    let target_ids = [10u16, 25, 42, 88, 120, 7, 99, 155];
    let trace_scalar =
        eval_sequence_fixed_trace(&model, &input_ids, &target_ids, 0, SimdKernel::Scalar);
    let active = SimdKernel::detect();
    let trace_active = eval_sequence_fixed_trace(&model, &input_ids, &target_ids, 0, active);

    // 标量 vs 当前架构 SIMD（AVX2 / NEON）逐层、逐元素、逐位完全一致
    assert_eq!(trace_active, trace_scalar);

    // 验证 emb_lookup_add_pos_q16 独立调用一致
    let mut emb_dst = vec![0i32; d];
    emb_lookup_add_pos_q16(&emb_q[d..2 * d], &emb_qm[1..2], &pos_emb[..d], &mut emb_dst);
    assert_eq!(&emb_dst[..], &trace_scalar.x0_q16[..d]);

    // 输出确定性摘要（跨平台锚点，B-2 还将接入导出器生成的黄金 JSON）
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    h = fnv1a_i32_slice(h, &trace_scalar.x0_q16);
    for l_out in &trace_scalar.layer_out_q16 {
        h = fnv1a_i32_slice(h, l_out);
    }
    h = fnv1a_i32_slice(h, &trace_scalar.h_norm_q16);
    h = fnv1a_i32_slice(h, &trace_scalar.step_log_z_q16);
    h = fnv1a_i32_slice(h, &trace_scalar.step_target_logit_q16);
    h = fnv1a_i32_slice(h, &trace_scalar.step_logprob_q16);
    h = fnv1a_i32_slice(h, &[trace_scalar.total_logprob]);
    assert_ne!(h, 0);
    assert!(
        trace_scalar.total_logprob < 0,
        "total_logprob 应为负值: {}",
        trace_scalar.total_logprob
    );
}
