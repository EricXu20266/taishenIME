//! `#![no_std]` 完整纯整数定点 `CharTransformer` 前向引擎与逐层追踪接口。
//!
//! 供单元测试、黄金向量跨架构对拍及 `engine/src/neural_lm.rs` 全路径调用。
//! 全程零浮点，输出确定性 `Q16.16` 中间张量与 `protocol::LogProb`（`1/1024 nat`）。

use alloc::vec;
use alloc::vec::Vec;
use protocol::LogProb;

use crate::fixed::{GROUP_SIZE, QuantizedMultiplier, q16_sum_to_log_prob};
use crate::gemm::{
    SimdKernel, emb_lookup_add_pos_q16, linear_w8a8_g32_batch, matvec_row_i8_g32,
    quantize_act_g32_q16,
};
use crate::ops::{
    add_inplace_q16, attn_acc_weighted_v_q46, attn_dot_q16, attn_finalize_q46_to_q16,
    attn_scale_qm, gelu_inplace_q16, layernorm_q16, logsumexp_block_q16, logsumexp_finalize_q16,
    logsumexp_merge_q16, softmax_q16_to_q30,
};

/// 词表分块流式 `log_Z` 标准分块大小（与 `neural_lm.rs` 和黄金生成器严格一致）。
pub const LOGZ_TILE_V_BLK: usize = 256;

/// 只读借用的 W8G32 定点 2D 权重矩阵视图（`[rows, cols]`）。
#[derive(Clone, Copy, Debug)]
pub struct FixedWeight2DView<'a> {
    pub rows: usize,
    pub cols: usize,
    /// `rows * cols` 个对称 INT8 权重（`[-127, 127]`）。
    pub q_w: &'a [i8],
    /// `rows * (cols / 32)` 个 gemmlowp 定点乘子（预折入 `/ 127`）。
    pub w_qms: &'a [QuantizedMultiplier],
}

impl<'a> FixedWeight2DView<'a> {
    /// 返回 `[row_start..row_start + row_count, cols]` 的零拷贝行切片视图。
    #[inline]
    pub fn row_slice(&self, row_start: usize, row_count: usize) -> Self {
        let k = self.cols;
        let ng = k / GROUP_SIZE;
        Self {
            rows: row_count,
            cols: k,
            q_w: &self.q_w[row_start * k..(row_start + row_count) * k],
            w_qms: &self.w_qms[row_start * ng..(row_start + row_count) * ng],
        }
    }

    /// 计算单行 `row` 与已量化激活 `(q_x, x_max_abs)` 的点积并加 `bias_q16`（输出 `Q16.16`）。
    #[inline]
    pub fn matvec_row(
        &self,
        row: usize,
        q_x: &[i8],
        x_max_abs: &[u32],
        bias_q16: i32,
        kernel: SimdKernel,
    ) -> i32 {
        let k = self.cols;
        let ng = k / GROUP_SIZE;
        matvec_row_i8_g32(
            &self.q_w[row * k..(row + 1) * k],
            &self.w_qms[row * ng..(row + 1) * ng],
            q_x,
            x_max_abs,
            bias_q16,
            kernel,
        )
    }

    /// 批量线性投影（内部先做动态分组 32 维激活量化，再调用 `linear_w8a8_g32_batch`）。
    #[allow(clippy::too_many_arguments)]
    pub fn linear_batch_q16(
        &self,
        bias_q16: Option<&[i32]>,
        x_q16: &[i32],
        y_q16: &mut [i32],
        bsz: usize,
        q_buf: &mut Vec<i8>,
        max_buf: &mut Vec<u32>,
        kernel: SimdKernel,
    ) {
        let k = self.cols;
        let ng = k / GROUP_SIZE;
        q_buf.resize(bsz * k, 0);
        max_buf.resize(bsz * ng, 0);
        for m in 0..bsz {
            quantize_act_g32_q16(
                &x_q16[m * k..(m + 1) * k],
                &mut q_buf[m * k..(m + 1) * k],
                &mut max_buf[m * ng..(m + 1) * ng],
            );
        }
        linear_w8a8_g32_batch(
            self.q_w,
            self.w_qms,
            self.rows,
            k,
            bias_q16,
            &q_buf[..bsz * k],
            &max_buf[..bsz * ng],
            y_q16,
            bsz,
            kernel,
        );
    }
}

/// 单层 Transformer Block 的只读定点权重视图。
#[derive(Clone, Copy, Debug)]
pub struct FixedBlockView<'a> {
    pub ln1_w: &'a [i32],
    pub ln1_b: &'a [i32],
    pub qkv_w: FixedWeight2DView<'a>,
    pub qkv_b: &'a [i32],
    pub proj_w: FixedWeight2DView<'a>,
    pub proj_b: &'a [i32],
    pub ln2_w: &'a [i32],
    pub ln2_b: &'a [i32],
    pub fc_in_w: FixedWeight2DView<'a>,
    pub fc_in_b: &'a [i32],
    pub fc_out_w: FixedWeight2DView<'a>,
    pub fc_out_b: &'a [i32],
}

/// 完整定点 `CharTransformer` 模型视图（零浮点、零所有权约束）。
#[derive(Clone, Copy, Debug)]
pub struct FixedTransformerView<'a> {
    pub d_model: usize,
    pub n_heads: usize,
    pub max_seq_len: usize,
    pub vocab_size: usize,
    pub eps_q32: u32,
    pub use_tanh_gelu: bool,
    pub emb_w: FixedWeight2DView<'a>,
    pub pos_emb_q16: &'a [i32],
    pub blocks: &'a [FixedBlockView<'a>],
    pub ln_f_w: &'a [i32],
    pub ln_f_b: &'a [i32],
    pub out_bias_q16: &'a [i32],
}

/// 单条序列的逐层定点中间值追踪（供 B-2/B-4 跨平台黄金向量逐位对拍）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixedSequenceTrace {
    /// `emb[tok] + pos_emb[pos]`（长度 `seq_len * d_model`，Q16.16）
    pub x0_q16: Vec<i32>,
    /// 每层残差后的隐状态（`n_layers` 个，每个长度 `seq_len * d_model`，Q16.16）
    pub layer_out_q16: Vec<Vec<i32>>,
    /// 最终 `ln_f` 输出（长度 `seq_len * d_model`，Q16.16）
    pub h_norm_q16: Vec<i32>,
    /// 各预测位置的 `log_Z`（长度 `target_ids.len()`，Q16.16，使用 `LOGZ_TILE_V_BLK=256` 归并）
    pub step_log_z_q16: Vec<i32>,
    /// 各预测位置目标 token 的 `logit`（长度 `target_ids.len()`，Q16.16）
    pub step_target_logit_q16: Vec<i32>,
    /// 各预测位置 `step_lp_q16 = logit - log_z`（Q16.16）
    pub step_logprob_q16: Vec<i32>,
    /// 整句最终定点对数概率（`LogProb = i32`，`1/1024 nat`）
    pub total_logprob: LogProb,
}

/// 纯整数执行一条因果序列前向并记录每层中间定点值与最终 `LogProb`。
///
/// 约定：
/// - `input_ids`: `[BOS, ctx..., target[0..T-1]]`，长度 `seq_len <= model.max_seq_len`；
/// - `target_ids`: 待打分目标字序列；
/// - `offset`: `target_ids[0]` 对应的输入位置下标（无左截断时 `offset = ctx.len()`）。
pub fn eval_sequence_fixed_trace(
    model: &FixedTransformerView<'_>,
    input_ids: &[u16],
    target_ids: &[u16],
    offset: isize,
    kernel: SimdKernel,
) -> FixedSequenceTrace {
    let seq_len = input_ids.len();
    let d = model.d_model;
    let v = model.vocab_size;
    let n_heads = model.n_heads;
    let head_dim = d / n_heads;
    let scale_qm = attn_scale_qm(head_dim);

    let mut x = vec![0i32; seq_len * d];
    let emb_ng = d / GROUP_SIZE;
    for (pos, &tok) in input_ids.iter().enumerate() {
        let row = tok as usize;
        emb_lookup_add_pos_q16(
            &model.emb_w.q_w[row * d..(row + 1) * d],
            &model.emb_w.w_qms[row * emb_ng..(row + 1) * emb_ng],
            &model.pos_emb_q16[pos * d..(pos + 1) * d],
            &mut x[pos * d..(pos + 1) * d],
        );
    }
    let x0_q16 = x.clone();

    let mut norm = vec![0i32; seq_len * d];
    let mut qkv = vec![0i32; seq_len * 3 * d];
    let mut attn_out = vec![0i32; seq_len * d];
    let mut proj_out = vec![0i32; seq_len * d];
    let mut mlp_mid = vec![0i32; seq_len * 4 * d];
    let mut mlp_out = vec![0i32; seq_len * d];
    let mut q_buf = Vec::new();
    let mut max_buf = Vec::new();
    let mut scores = vec![0i32; seq_len];
    let mut weights_q30 = vec![0i64; seq_len];
    let mut acc_q46 = vec![0i64; head_dim];

    let mut layer_out_q16 = Vec::with_capacity(model.blocks.len());

    for blk in model.blocks {
        layernorm_q16(
            &x,
            &mut norm,
            blk.ln1_w,
            blk.ln1_b,
            seq_len,
            d,
            model.eps_q32,
        );
        blk.qkv_w.linear_batch_q16(
            Some(blk.qkv_b),
            &norm,
            &mut qkv,
            seq_len,
            &mut q_buf,
            &mut max_buf,
            kernel,
        );

        attn_out.fill(0);
        for i in 0..seq_len {
            let t_len = i + 1;
            let q_all = &qkv[i * 3 * d..i * 3 * d + d];
            let out_all = &mut attn_out[i * d..(i + 1) * d];
            for h in 0..n_heads {
                let h_off = h * head_dim;
                let q_h = &q_all[h_off..h_off + head_dim];
                for (j, sc_slot) in scores.iter_mut().enumerate().take(t_len) {
                    let k_base = j * 3 * d + d + h_off;
                    *sc_slot = attn_dot_q16(q_h, &qkv[k_base..k_base + head_dim], scale_qm);
                }
                softmax_q16_to_q30(&scores[..t_len], &mut weights_q30[..t_len]);
                acc_q46.fill(0);
                for (j, &w_q30) in weights_q30.iter().enumerate().take(t_len) {
                    let v_base = j * 3 * d + 2 * d + h_off;
                    attn_acc_weighted_v_q46(&mut acc_q46, w_q30, &qkv[v_base..v_base + head_dim]);
                }
                attn_finalize_q46_to_q16(&acc_q46, &mut out_all[h_off..h_off + head_dim]);
            }
        }

        blk.proj_w.linear_batch_q16(
            Some(blk.proj_b),
            &attn_out,
            &mut proj_out,
            seq_len,
            &mut q_buf,
            &mut max_buf,
            kernel,
        );
        add_inplace_q16(&mut x, &proj_out);

        layernorm_q16(
            &x,
            &mut norm,
            blk.ln2_w,
            blk.ln2_b,
            seq_len,
            d,
            model.eps_q32,
        );
        blk.fc_in_w.linear_batch_q16(
            Some(blk.fc_in_b),
            &norm,
            &mut mlp_mid,
            seq_len,
            &mut q_buf,
            &mut max_buf,
            kernel,
        );
        gelu_inplace_q16(&mut mlp_mid, model.use_tanh_gelu);
        blk.fc_out_w.linear_batch_q16(
            Some(blk.fc_out_b),
            &mlp_mid,
            &mut mlp_out,
            seq_len,
            &mut q_buf,
            &mut max_buf,
            kernel,
        );
        add_inplace_q16(&mut x, &mlp_out);
        layer_out_q16.push(x.clone());
    }

    let mut h_norm_q16 = vec![0i32; seq_len * d];
    layernorm_q16(
        &x,
        &mut h_norm_q16,
        model.ln_f_w,
        model.ln_f_b,
        seq_len,
        d,
        model.eps_q32,
    );

    // 与 compute_tiled_log_z 完全相同的 V_BLK=256 流式分块计算，保证 0 LSB 偏差
    let mut step_log_z_q16 = Vec::with_capacity(target_ids.len());
    let mut step_target_logit_q16 = Vec::with_capacity(target_ids.len());
    let mut step_logprob_q16 = Vec::with_capacity(target_ids.len());
    let mut total_q16: i64 = 0;

    let mut logits_blk = vec![0i32; LOGZ_TILE_V_BLK];
    for (t, &tok) in target_ids.iter().enumerate() {
        let pos = offset + (t as isize);
        if pos < 0 || (pos as usize) >= seq_len {
            continue;
        }
        let p = pos as usize;
        let h_slice = &h_norm_q16[p * d..(p + 1) * d];
        let mut acc_max = i32::MIN;
        let mut acc_sum: u64 = 0;
        let mut tgt_logit = 0i32;

        let mut row_start = 0usize;
        while row_start < v {
            let blk_len = (v - row_start).min(LOGZ_TILE_V_BLK);
            let emb_slice = model.emb_w.row_slice(row_start, blk_len);
            emb_slice.linear_batch_q16(
                Some(&model.out_bias_q16[row_start..row_start + blk_len]),
                h_slice,
                &mut logits_blk[..blk_len],
                1,
                &mut q_buf,
                &mut max_buf,
                kernel,
            );
            let (bm, bs) = logsumexp_block_q16(&logits_blk[..blk_len]);
            (acc_max, acc_sum) = logsumexp_merge_q16(acc_max, acc_sum, bm, bs);
            let ti = tok as usize;
            if ti >= row_start && ti < row_start + blk_len {
                tgt_logit = logits_blk[ti - row_start];
            }
            row_start += blk_len;
        }
        let lz = logsumexp_finalize_q16(acc_max, acc_sum);
        let lp = tgt_logit.saturating_sub(lz);
        step_log_z_q16.push(lz);
        step_target_logit_q16.push(tgt_logit);
        step_logprob_q16.push(lp);
        total_q16 = total_q16.saturating_add(lp as i64);
    }

    FixedSequenceTrace {
        x0_q16,
        layer_out_q16,
        h_norm_q16,
        step_log_z_q16,
        step_target_logit_q16,
        step_logprob_q16,
        total_logprob: q16_sum_to_log_prob(total_q16),
    }
}
