use super::{GROUP_SIZE_G32, WeightMatrix2D, read_f32_le};
use std::arch::aarch64::*;
use std::arch::asm;

#[target_feature(enable = "neon")]
pub(super) unsafe fn linear_batch<const GROUPED: bool>(
    backing: &[u8],
    mat: &WeightMatrix2D,
    bias: Option<&[f32]>,
    x: &[f32],
    y: &mut [f32],
    batch: usize,
) {
    const TILE: usize = 6;
    for start in (0..batch).step_by(TILE) {
        let count = (batch - start).min(TILE);
        let inputs = &x[start * mat.cols..(start + count) * mat.cols];
        let outputs = &mut y[start * mat.rows..(start + count) * mat.rows];
        unsafe {
            match count {
                6 => linear_tile::<GROUPED, 6>(backing, mat, bias, inputs, outputs),
                5 => linear_tile::<GROUPED, 5>(backing, mat, bias, inputs, outputs),
                4 => linear_tile::<GROUPED, 4>(backing, mat, bias, inputs, outputs),
                3 => linear_tile::<GROUPED, 3>(backing, mat, bias, inputs, outputs),
                2 => linear_tile::<GROUPED, 2>(backing, mat, bias, inputs, outputs),
                _ => linear_tile::<GROUPED, 1>(backing, mat, bias, inputs, outputs),
            }
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn linear_tile<const GROUPED: bool, const BATCH: usize>(
    backing: &[u8],
    mat: &WeightMatrix2D,
    bias: Option<&[f32]>,
    x: &[f32],
    y: &mut [f32],
) {
    let weights = &backing[mat.data_off..mat.data_off + mat.data_len];
    let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
    let bytes_per_weight = if GROUPED { 1 } else { 2 };
    let scales_per_row = mat.cols / GROUP_SIZE_G32;
    let inputs: [&[f32]; BATCH] = std::array::from_fn(|index| &x[index * mat.cols..][..mat.cols]);
    for (row, weight_row) in weights
        .chunks_exact(mat.cols * bytes_per_weight)
        .enumerate()
    {
        let mut acc_low = [vdupq_n_f32(0.0); BATCH];
        let mut acc_high = acc_low;
        let mut scale = 0.0;
        for (block, weight_block) in weight_row.chunks_exact(8 * bytes_per_weight).enumerate() {
            unsafe {
                let (weight_low, weight_high) = if GROUPED {
                    let group = block * 8 / GROUP_SIZE_G32;
                    if (block * 8).is_multiple_of(GROUP_SIZE_G32) {
                        scale = read_f32_le(scales, (row * scales_per_row + group) * 4);
                    }
                    let packed = vreinterpret_s8_u8(vld1_u8(weight_block.as_ptr()));
                    let signed = vmovl_s8(packed);
                    let low = vcvtq_f32_s32(vmovl_s16(vget_low_s16(signed)));
                    let high = vcvtq_f32_s32(vmovl_high_s16(signed));
                    (vmulq_n_f32(low, scale), vmulq_n_f32(high, scale))
                } else {
                    let (low, high): (float32x4_t, float32x4_t);
                    let packed = vld1q_u8(weight_block.as_ptr());
                    asm!(
                        "fcvtl {low:v}.4s, {packed:v}.4h",
                        "fcvtl2 {high:v}.4s, {packed:v}.8h",
                        packed = in(vreg) packed,
                        low = out(vreg) low,
                        high = lateout(vreg) high,
                        options(pure, nomem, nostack, preserves_flags),
                    );
                    (low, high)
                };
                for index in 0..BATCH {
                    let input = inputs[index].as_ptr().add(block * 8);
                    acc_low[index] = vfmaq_f32(acc_low[index], weight_low, vld1q_f32(input));
                    acc_high[index] =
                        vfmaq_f32(acc_high[index], weight_high, vld1q_f32(input.add(4)));
                }
            }
        }
        let row_bias = bias.map_or(0.0, |bias| bias[row]);
        for index in 0..BATCH {
            y[index * mat.rows + row] =
                vaddvq_f32(vaddq_f32(acc_low[index], acc_high[index])) + row_bias;
        }
    }
}
