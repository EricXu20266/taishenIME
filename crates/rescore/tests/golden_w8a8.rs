//! B-2 / B-4 跨架构逐位一致黄金向量对拍测试（N5）。
//!
//! 锚点：`engine/tests/fixtures/neural_lm/tiny_tf_w8a8.tsnl` + `rescore_fixed_golden.json`。
//! 在 x86_64（AVX2 + Scalar）、i686（Scalar）、aarch64（NEON + Scalar, QEMU 实跑）上，
//! 必须与黄金 JSON 中的每一层定点中间值（`x0_q16`、`layer_out_q16`、`h_norm_q16`、
//! `step_log_z_q16`、`step_target_logit_q16`、`step_logprob_q16`）与最终 `LogProb` 逐位相等。

use std::collections::BTreeMap;
use std::path::PathBuf;

use rescore::{
    FIXED_POINT_SPEC_VERSION, FixedBlockView, FixedTransformerView, FixedWeight2DView, GROUP_SIZE,
    QuantizedMultiplier, SimdKernel, eval_sequence_fixed_trace, f32_bits_to_q16,
    f32_bits_to_q32_u32, quantize_multiplier_div127_from_bits,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct FixedGoldenBundle {
    spec_version: u32,
    quant_scheme: u32,
    vocab_size: usize,
    w8a8_model: String,
    sequences: Vec<FixedGoldenSequence>,
}

#[derive(Deserialize)]
struct FixedGoldenSequence {
    id: String,
    input_ids: Vec<u16>,
    target_ids: Vec<u16>,
    offset: isize,
    x0_q16: Vec<i32>,
    layer_out_q16: Vec<Vec<i32>>,
    h_norm_q16: Vec<i32>,
    step_log_z_q16: Vec<i32>,
    step_target_logit_q16: Vec<i32>,
    step_logprob_q16: Vec<i32>,
    total_logprob: i32,
}

fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_u64_le(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

struct OwnedW8G32 {
    rows: usize,
    cols: usize,
    q_w: Vec<i8>,
    w_qms: Vec<QuantizedMultiplier>,
}

impl OwnedW8G32 {
    fn view(&self) -> FixedWeight2DView<'_> {
        FixedWeight2DView {
            rows: self.rows,
            cols: self.cols,
            q_w: &self.q_w,
            w_qms: &self.w_qms,
        }
    }
}

struct LoadedW8A8Fixture {
    d_model: usize,
    n_layers: usize,
    n_heads: usize,
    max_seq_len: usize,
    vocab_size: usize,
    quant_scheme: u32,
    eps_q32: u32,
    use_tanh_gelu: bool,
    f32_q16: BTreeMap<String, Vec<i32>>,
    w8g32: BTreeMap<String, OwnedW8G32>,
}

fn load_w8a8_fixture(raw: &[u8]) -> LoadedW8A8Fixture {
    assert_eq!(&raw[..8], b"TSNL0001");
    let version = read_u32_le(raw, 8);
    assert_eq!(version, 1);
    let sec_cnt = read_u32_le(raw, 12) as usize;

    let mut secs = BTreeMap::<u32, &[u8]>::new();
    for i in 0..sec_cnt {
        let p = 32 + i * 24;
        let kind = read_u32_le(raw, p);
        let off = read_u64_le(raw, p + 8) as usize;
        let len = read_u64_le(raw, p + 16) as usize;
        assert_eq!(off % 64, 0);
        secs.insert(kind, &raw[off..off + len]);
    }

    let sm = secs[&40];
    let arch_id = read_u32_le(sm, 0);
    assert_eq!(arch_id, 1);
    let d_model = read_u32_le(sm, 4) as usize;
    let n_layers = read_u32_le(sm, 8) as usize;
    let n_heads = read_u32_le(sm, 12) as usize;
    let max_seq_len = read_u32_le(sm, 16) as usize;
    let vocab_size = read_u32_le(sm, 20) as usize;
    let quant_scheme = read_u32_le(sm, 24);
    let tensor_count = read_u32_le(sm, 28) as usize;
    let flags = read_u32_le(sm, 36);
    let ln_eps_bits = read_u32_le(sm, 104);

    let sw = secs[&42];
    let w_count = read_u32_le(sw, 0) as usize;
    assert_eq!(w_count, tensor_count);

    let mut f32_q16 = BTreeMap::new();
    let mut w8g32 = BTreeMap::new();
    for idx in 0..w_count {
        let p = 8 + idx * 64;
        let nlen = read_u32_le(sw, p) as usize;
        let name = core::str::from_utf8(&sw[p + 4..p + 4 + nlen])
            .expect("ascii tensor name")
            .to_string();
        let dtype = read_u32_le(sw, p + 36);
        let rows = read_u32_le(sw, p + 40) as usize;
        let cols = read_u32_le(sw, p + 44) as usize;
        let doff = read_u32_le(sw, p + 48) as usize;
        let soff = read_u32_le(sw, p + 56) as usize;

        match dtype {
            0 => {
                // F32 -> Q16.16 via pure-integer bit decoding
                let elems = rows * cols;
                let mut v = Vec::with_capacity(elems);
                for i in 0..elems {
                    v.push(f32_bits_to_q16(read_u32_le(sw, doff + i * 4)));
                }
                f32_q16.insert(name, v);
            }
            3 => {
                // I8_G32_SYM -> pure-integer QuantizedMultiplier(s_w / 127)
                let elems = rows * cols;
                let ng = cols / GROUP_SIZE;
                let mut q_w = Vec::with_capacity(elems);
                for &b in &sw[doff..doff + elems] {
                    q_w.push(b as i8);
                }
                let mut w_qms = Vec::with_capacity(rows * ng);
                for i in 0..rows * ng {
                    let bits = read_u32_le(sw, soff + i * 4);
                    w_qms.push(quantize_multiplier_div127_from_bits(bits));
                }
                w8g32.insert(
                    name,
                    OwnedW8G32 {
                        rows,
                        cols,
                        q_w,
                        w_qms,
                    },
                );
            }
            other => panic!("unexpected dtype {other} in w8a8 fixture for tensor {name}"),
        }
    }

    LoadedW8A8Fixture {
        d_model,
        n_layers,
        n_heads,
        max_seq_len,
        vocab_size,
        quant_scheme,
        eps_q32: f32_bits_to_q32_u32(ln_eps_bits),
        use_tanh_gelu: (flags & 1) != 0,
        f32_q16,
        w8g32,
    }
}

#[test]
fn test_w8a8_ci_fixture_bit_exact_against_golden_json() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("engine")
        .join("tests")
        .join("fixtures")
        .join("neural_lm");
    let golden_str = std::fs::read_to_string(dir.join("rescore_fixed_golden.json"))
        .expect("读取 rescore_fixed_golden.json 失败");
    let bundle: FixedGoldenBundle =
        serde_json::from_str(&golden_str).expect("解析 rescore_fixed_golden.json 失败");

    assert_eq!(bundle.spec_version, FIXED_POINT_SPEC_VERSION);
    assert_eq!(bundle.quant_scheme, 4);

    let raw = std::fs::read(dir.join(&bundle.w8a8_model)).expect("读取 tiny_tf_w8a8.tsnl 失败");
    let loaded = load_w8a8_fixture(&raw);
    assert_eq!(loaded.quant_scheme, 4);
    assert_eq!(loaded.vocab_size, bundle.vocab_size);

    let mut block_views = Vec::with_capacity(loaded.n_layers);
    for l in 0..loaded.n_layers {
        block_views.push(FixedBlockView {
            ln1_w: &loaded.f32_q16[&format!("blocks.{l}.ln1.weight")],
            ln1_b: &loaded.f32_q16[&format!("blocks.{l}.ln1.bias")],
            qkv_w: loaded.w8g32[&format!("blocks.{l}.attn.qkv.weight")].view(),
            qkv_b: &loaded.f32_q16[&format!("blocks.{l}.attn.qkv.bias")],
            proj_w: loaded.w8g32[&format!("blocks.{l}.attn.proj.weight")].view(),
            proj_b: &loaded.f32_q16[&format!("blocks.{l}.attn.proj.bias")],
            ln2_w: &loaded.f32_q16[&format!("blocks.{l}.ln2.weight")],
            ln2_b: &loaded.f32_q16[&format!("blocks.{l}.ln2.bias")],
            fc_in_w: loaded.w8g32[&format!("blocks.{l}.fc_in.weight")].view(),
            fc_in_b: &loaded.f32_q16[&format!("blocks.{l}.fc_in.bias")],
            fc_out_w: loaded.w8g32[&format!("blocks.{l}.fc_out.weight")].view(),
            fc_out_b: &loaded.f32_q16[&format!("blocks.{l}.fc_out.bias")],
        });
    }

    let model = FixedTransformerView {
        d_model: loaded.d_model,
        n_heads: loaded.n_heads,
        max_seq_len: loaded.max_seq_len,
        vocab_size: loaded.vocab_size,
        eps_q32: loaded.eps_q32,
        use_tanh_gelu: loaded.use_tanh_gelu,
        emb_w: loaded.w8g32["emb.weight"].view(),
        pos_emb_q16: &loaded.f32_q16["pos_emb.weight"],
        blocks: &block_views,
        ln_f_w: &loaded.f32_q16["ln_f.weight"],
        ln_f_b: &loaded.f32_q16["ln_f.bias"],
        out_bias_q16: &loaded.f32_q16["out_bias"],
    };

    let active = SimdKernel::detect();
    let kernels = if active == SimdKernel::Scalar {
        vec![SimdKernel::Scalar]
    } else {
        vec![SimdKernel::Scalar, active]
    };

    for &kernel in &kernels {
        let mut all_logprobs = Vec::with_capacity(bundle.sequences.len());
        for seq in &bundle.sequences {
            let trace = eval_sequence_fixed_trace(
                &model,
                &seq.input_ids,
                &seq.target_ids,
                seq.offset,
                kernel,
            );
            assert_eq!(
                trace.x0_q16, seq.x0_q16,
                "{}/{kernel:?}: x0_q16 mismatch",
                seq.id
            );
            assert_eq!(
                trace.layer_out_q16, seq.layer_out_q16,
                "{}/{kernel:?}: layer_out_q16 mismatch",
                seq.id
            );
            assert_eq!(
                trace.h_norm_q16, seq.h_norm_q16,
                "{}/{kernel:?}: h_norm_q16 mismatch",
                seq.id
            );
            assert_eq!(
                trace.step_log_z_q16, seq.step_log_z_q16,
                "{}/{kernel:?}: step_log_z_q16 mismatch",
                seq.id
            );
            assert_eq!(
                trace.step_target_logit_q16, seq.step_target_logit_q16,
                "{}/{kernel:?}: step_target_logit_q16 mismatch",
                seq.id
            );
            assert_eq!(
                trace.step_logprob_q16, seq.step_logprob_q16,
                "{}/{kernel:?}: step_logprob_q16 mismatch",
                seq.id
            );
            assert_eq!(
                trace.total_logprob, seq.total_logprob,
                "{}/{kernel:?}: total_logprob mismatch",
                seq.id
            );
            all_logprobs.push(trace.total_logprob);
        }
        let expected_all: Vec<i32> = bundle.sequences.iter().map(|s| s.total_logprob).collect();
        assert_eq!(
            all_logprobs, expected_all,
            "LogProb 序列在 {kernel:?} 上偏离黄金锚点"
        );
        eprintln!(
            "[golden_w8a8:{kernel:?}] PASS 20/20 sequences bit-exact (all intermediate layers + final LogProb)"
        );
    }
}
