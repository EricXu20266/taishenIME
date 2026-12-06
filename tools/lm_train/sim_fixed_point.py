"""B-0 纯整数定点 Transformer 模拟器与逐层量化误差归因工具。

设计严格对齐未来 Rust `crates/rescore` 实现（零运行时浮点，gemmlowp 定点乘，Q16.16 激活，
最终输出 `LogProb = i32` 1/1024 nat）：
- 仅在加载期（离线/初始化）将 FP32 scale / bias / pos_emb / ln 参数转换为定点整数与
  `QuantizedMultiplier { mult: i32, shift: i8 }`；
- 推理热路径全程整数（`int8` / `int32` / `int64` / `uint64` / 精确 128 位移位），零浮点运算；
- 支持逐层开关（`emb_lookup` / `emb_out` / `qkv` / `proj` / `fc_in` / `fc_out` / `ln` /
  `gelu` / `softmax` / `logsumexp` / `logprob_q10`），产出完整「量化误差归因表」。
"""

from __future__ import annotations

import argparse
import json
import math
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import numpy as np
import torch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import eval_diff
import export_tsnl
import models
import rerank_eval
from vocab import BOS_ID, CharVocab

# ============================================================================
# 1. 定点常量与 LUT（与未来 Rust crates/rescore 逐表逐位一致）
# ============================================================================

Q_FRAC = 16
Q_ONE = 1 << Q_FRAC  # 65536 (Q16.16)
I32_MIN = -(1 << 31)
I32_MAX = (1 << 31) - 1

# exp_neg_q16_to_q30: x <= 0 (Q16.16) -> round(exp(x) * 2^30)
EXP_LUT_BITS = 9
EXP_LUT_SIZE = 1 << EXP_LUT_BITS  # 512 区间，513 项，2052 B
EXP_MIN_X_Q16 = -20 * Q_ONE  # exp(-20) ~ 2.06e-9 < 2^-28 -> 0
INV_LN2_Q32 = int(round((1.0 / math.log(2.0)) * (1 << 32)))  # 6_196_328_018
EXP2_NEG_LUT_Q30 = np.array(
    [int(round((2.0 ** (-i / EXP_LUT_SIZE)) * (1 << 30))) for i in range(EXP_LUT_SIZE + 1)],
    dtype=np.int64,
)

# ln_u64_q30_to_q16: ln(1 + u), u in [0, 1] -> Q30
LN_LUT_BITS = 9
LN_LUT_SIZE = 1 << LN_LUT_BITS  # 512 区间，513 项，2052 B
LN2_Q30 = int(round(math.log(2.0) * (1 << 30)))  # 744_261_118
LN1P_LUT_Q30 = np.array(
    [int(round(math.log(1.0 + i / LN_LUT_SIZE) * (1 << 30))) for i in range(LN_LUT_SIZE + 1)],
    dtype=np.int64,
)

# GELU (exact erf, flags=0): phi(u) = 0.5 * (1 + erf(u / sqrt(2))) on u in [0, 8.0]
# step = 8.0 / 1024 = 1/128 = 512 (2^9) in Q16.16
GELU_DOMAIN_MAX_Q16 = 8 * Q_ONE  # 524_288
GELU_STEP_SHIFT = 9  # step = 512 in Q16.16
GELU_LUT_SIZE = GELU_DOMAIN_MAX_Q16 >> GELU_STEP_SHIFT  # 1024 区间，1025 项，4100 B
GELU_PHI_ERF_LUT_Q30 = np.array(
    [
        int(round(0.5 * (1.0 + math.erf((i / 128.0) / math.sqrt(2.0))) * (1 << 30)))
        for i in range(GELU_LUT_SIZE + 1)
    ],
    dtype=np.int64,
)
# 备选 tanh 近似 GELU（对应 flags=1）
_SQRT_2_OVER_PI = math.sqrt(2.0 / math.pi)
GELU_PHI_TANH_LUT_Q30 = np.array(
    [
        int(
            round(
                0.5
                * (1.0 + math.tanh(_SQRT_2_OVER_PI * ((i / 128.0) + 0.044715 * ((i / 128.0) ** 3))))
                * (1 << 30)
            )
        )
        for i in range(GELU_LUT_SIZE + 1)
    ],
    dtype=np.int64,
)


# ============================================================================
# 2. gemmlowp / TFLite QuantizedMultiplier（加载期编码 + 运行时纯整数）
# ============================================================================


@dataclass(frozen=True)
class QuantizedMultiplier:
    """gemmlowp / TFLite 标准定点乘子：real_scale = (mult / 2^31) * 2^shift。

    - mult == 0, shift == 0 表示零缩放；
    - 否则 mult in [2^30, 2^31 - 1]，shift in [-63, 63]。
    """

    mult: int
    shift: int


def quantize_multiplier(real_scale: float) -> QuantizedMultiplier:
    """仅加载期调用：对齐 TFLite QuantizeMultiplier。"""
    if real_scale <= 0.0 or not math.isfinite(real_scale):
        return QuantizedMultiplier(0, 0)
    q, shift = math.frexp(real_scale)  # real_scale = q * 2^shift, q in [0.5, 1.0)
    q_fixed = int(round(q * (1 << 31)))
    if q_fixed == (1 << 31):
        q_fixed >>= 1
        shift += 1
    assert (1 << 30) <= q_fixed <= (1 << 31) - 1
    return QuantizedMultiplier(q_fixed, shift)


def quantize_multiplier_from_f32_bits(bits: int) -> QuantizedMultiplier:
    """严格对齐 Rust `rescore::quantize_multiplier_from_bits` 的纯整数位级解码。"""
    bits &= 0xFFFF_FFFF
    sign = (bits >> 31) != 0
    exp = (bits >> 23) & 0xFF
    mant = bits & 0x007F_FFFF
    if sign or exp == 255 or (exp == 0 and mant == 0):
        return QuantizedMultiplier(0, 0)
    if exp > 0:
        mult = (0x0080_0000 | mant) << 7
        shift = exp - 126
        if shift < -126:
            return QuantizedMultiplier(0, 0)
        return QuantizedMultiplier(mult, min(shift, 127))
    lz = 32 - mant.bit_length()
    shift_left = lz - 1
    mult = mant << shift_left
    shift = 31 - shift_left - 149
    if shift < -126:
        return QuantizedMultiplier(0, 0)
    return QuantizedMultiplier(mult, shift)


def quantize_multiplier_div127_from_f32_bits(bits: int) -> QuantizedMultiplier:
    """严格对齐 Rust `rescore::quantize_multiplier_div127_from_bits`。"""
    raw = quantize_multiplier_from_f32_bits(bits)
    if raw.mult == 0:
        return QuantizedMultiplier(0, 0)
    q = ((raw.mult << 7) + 63) // 127
    if q >= (1 << 31):
        mult = (q + 1) >> 1
        shift = raw.shift - 6
    else:
        mult = q
        shift = raw.shift - 7
    if shift < -126:
        return QuantizedMultiplier(0, 0)
    return QuantizedMultiplier(mult, shift)


def f32_bits_to_q16(bits: int) -> int:
    """严格对齐 Rust `rescore::f32_bits_to_q16`（纯整数 IEEE-754 位解码）。"""
    bits &= 0xFFFF_FFFF
    sign = (bits >> 31) != 0
    exp = (bits >> 23) & 0xFF
    mant = bits & 0x007F_FFFF
    if exp == 255:
        return I32_MIN if (mant != 0 or sign) else I32_MAX
    if exp == 0:
        return 0
    sig = 0x0080_0000 | mant
    e = exp - 134
    if e >= 8:
        mag = 0x8000_0000
    elif e >= 0:
        mag = sig << e
    elif e >= -24:
        rs = -e
        mag = (sig + (1 << (rs - 1))) >> rs
    else:
        mag = 0
    if sign:
        return I32_MIN if mag >= 0x8000_0000 else -mag
    return I32_MAX if mag >= 0x7FFF_FFFF else mag


def f32_bits_to_q32_u32(bits: int) -> int:
    """严格对齐 Rust `rescore::f32_bits_to_q32_u32`。"""
    bits &= 0xFFFF_FFFF
    sign = (bits >> 31) != 0
    exp = (bits >> 23) & 0xFF
    mant = bits & 0x007F_FFFF
    if sign or exp == 255 or exp == 0:
        return 0
    sig = 0x0080_0000 | mant
    e = exp - 118
    if e >= 9:
        return 0xFFFF_FFFF
    if e >= 0:
        mag = sig << e
    elif e >= -24:
        rs = -e
        mag = (sig + (1 << (rs - 1))) >> rs
    else:
        mag = 0
    return min(mag, 0xFFFF_FFFF)


def quantize_ratio_u64_pow2(num: int, den: int, exp2: int) -> QuantizedMultiplier:
    """严格对齐 Rust `rescore::quantize_ratio_u64_pow2`。"""
    if num == 0 or den == 0:
        return QuantizedMultiplier(0, 0)
    k = num.bit_length() - den.bit_length()
    n128 = num
    d128 = den
    if k > 0:
        d128 <<= k
    elif k < 0:
        n128 <<= -k
    while n128 >= d128:
        d128 <<= 1
        k += 1
    while (n128 << 1) < d128:
        n128 <<= 1
        k -= 1
    q = ((n128 << 31) + (d128 >> 1)) // d128
    if q >= (1 << 31):
        mult = (q + 1) >> 1
        shift = exp2 + k + 1
    else:
        mult = q
        shift = exp2 + k
    if shift < -126:
        return QuantizedMultiplier(0, 0)
    return QuantizedMultiplier(mult, min(shift, 127))


def attn_scale_qm_exact(head_dim: int) -> QuantizedMultiplier:
    """严格对齐 Rust `rescore::attn_scale_qm(head_dim)`。"""
    if head_dim == 0:
        return QuantizedMultiplier(0, 0)
    sqrt_q32 = math.isqrt(head_dim << 64)
    return quantize_ratio_u64_pow2(1, sqrt_q32, 16)


def logsumexp_merge_q16_scalar(acc_max: int, acc_sum: int, blk_max: int, blk_sum: int) -> tuple[int, int]:
    """严格对齐 Rust `rescore::logsumexp_merge_q16`。"""
    if acc_sum == 0:
        return blk_max, blk_sum
    if blk_sum == 0:
        return acc_max, acc_sum
    if blk_max > acc_max:
        diff = max(I32_MIN, min(I32_MAX, acc_max - blk_max))
        sc = int(exp_neg_q16_to_q30(np.array([diff], dtype=np.int64))[0])
        scaled = (acc_sum * sc + (1 << 29)) >> 30
        return blk_max, scaled + blk_sum
    diff = max(I32_MIN, min(I32_MAX, blk_max - acc_max))
    sc = int(exp_neg_q16_to_q30(np.array([diff], dtype=np.int64))[0])
    scaled = (blk_sum * sc + (1 << 29)) >> 30
    return acc_max, acc_sum + scaled


def logsumexp_tiled_q16_row(logits_q16_row: np.ndarray, tile_size: int = 256) -> int:
    """严格对齐 Rust `rescore::logsumexp_tiled_q16(..., 256)`。"""
    v = logits_q16_row.shape[0]
    acc_max = I32_MIN
    acc_sum = 0
    off = 0
    while off < v:
        end = min(v, off + tile_size)
        blk = logits_q16_row[off:end]
        bm = int(blk.max())
        dx = blk.astype(np.int64) - bm
        bs = int(exp_neg_q16_to_q30(dx).sum(dtype=np.uint64))
        acc_max, acc_sum = logsumexp_merge_q16_scalar(acc_max, acc_sum, bm, bs)
        off = end
    return max(I32_MIN, min(I32_MAX, acc_max + ln_sum_q30_to_q16_scalar(acc_sum)))


def trace_w8a8_tsnl_golden(tsnl_path: Path, sequences: list[tuple[str, str, str]]) -> dict[str, Any]:
    """直接从落盘的 W8A8 TSNL0001 容器解析原始 INT8/scale 字节并跑全定点追踪，产出与 Rust 逐位一致的黄金 JSON。"""
    import struct as _st

    raw = Path(tsnl_path).read_bytes()
    version, sec_count, _, _ = _st.unpack_from("<IIQQ", raw, 8)
    assert raw[:8] == export_tsnl.TSNL_MAGIC and version == export_tsnl.TSNL_VERSION
    secs: dict[int, bytes] = {}
    for i in range(sec_count):
        kind, _, off, ln = _st.unpack_from("<IIQQ", raw, 32 + i * 24)
        secs[kind] = raw[off : off + ln]

    sm = secs[export_tsnl.SEC_NL_META]
    (
        arch_id, d_model, n_layers, n_heads, max_seq_len, vocab_size,
        quant_scheme, tensor_count, _w_nn_bits, flags, vocab_sha_bytes,
        _c20, _tt, _ts, ln_eps_bits, _pad,
    ) = _st.unpack("<IIIIIIIIII32s20sQII20s", sm)
    assert arch_id == export_tsnl.ARCH_TRANSFORMER
    vocab = export_tsnl._decode_vocab_section(secs[export_tsnl.SEC_NL_VOCAB])
    sw = secs[export_tsnl.SEC_NL_WEIGHTS]
    w_count, _ = _st.unpack_from("<II", sw, 0)
    assert w_count == tensor_count

    raw_f32_q16: dict[str, np.ndarray] = {}
    raw_w8g32: dict[str, QuantWeight2D] = {}
    for idx in range(w_count):
        p = 8 + idx * export_tsnl.TENSOR_DESC_LEN
        nlen, nraw, dt, rows, cols, doff, dbytes, soff, sbytes = _st.unpack_from("<I32sIIIIIII", sw, p)
        name = nraw[:nlen].decode("ascii")
        if dt == export_tsnl.DTYPE_F32:
            u32s = np.frombuffer(sw, dtype="<u4", count=rows * cols, offset=doff)
            q16 = np.array([f32_bits_to_q16(int(b)) for b in u32s], dtype=np.int32)
            raw_f32_q16[name] = q16.reshape((rows,) if cols == 1 else (rows, cols))
        elif dt == export_tsnl.DTYPE_I8_G32_SYM:
            ng = cols // 32
            q_w = np.frombuffer(sw, dtype=np.int8, count=rows * cols, offset=doff).reshape(rows, cols).copy()
            s_u32 = np.frombuffer(sw, dtype="<u4", count=rows * ng, offset=soff)
            mults = np.empty(rows * ng, dtype=np.int64)
            shifts = np.empty(rows * ng, dtype=np.int32)
            for i_s, b in enumerate(s_u32):
                qm = quantize_multiplier_div127_from_f32_bits(int(b))
                mults[i_s] = qm.mult
                shifts[i_s] = qm.shift
            raw_w8g32[name] = QuantWeight2D(
                q_w=q_w,
                w_mult=mults.reshape(rows, ng),
                w_shift=shifts.reshape(rows, ng),
                group_size=32,
                fp32_ref=None,
            )
        else:
            raise ValueError(f"trace_w8a8_tsnl_golden 仅支持 F32 / I8_G32_SYM 张量，实际 {name} dtype={dt}")

    eps_q32 = f32_bits_to_q32_u32(ln_eps_bits)
    use_tanh = (flags & 1) != 0
    head_dim = d_model // n_heads
    scale_qm = attn_scale_qm_exact(head_dim)
    sc_m = np.array(scale_qm.mult, dtype=np.int64)
    sc_s = np.array(scale_qm.shift, dtype=np.int64)

    emb_w = raw_w8g32["emb.weight"]
    pos_emb = raw_f32_q16["pos_emb.weight"]
    ln_f_w = raw_f32_q16["ln_f.weight"]
    ln_f_b = raw_f32_q16["ln_f.bias"]
    out_bias = raw_f32_q16["out_bias"]

    seq_records: list[dict[str, Any]] = []
    for cid, ctx, text in sequences:
        ctx_ids = vocab.encode(ctx) if ctx else []
        cand_ids = vocab.encode(text)
        inp = [BOS_ID] + ctx_ids + cand_ids[:-1]
        offset = len(ctx_ids)
        if len(inp) > max_seq_len:
            trim = len(inp) - max_seq_len
            inp = inp[trim:]
            offset -= trim

        seq_len = len(inp)
        tok_arr = np.array(inp, dtype=np.intp)
        pos_arr = np.arange(seq_len, dtype=np.intp)

        x = emb_lookup_q16(tok_arr, pos_arr, emb_w, pos_emb)
        x0_flat = x.reshape(-1).tolist()
        layer_outs: list[list[int]] = []

        for l in range(n_layers):
            norm = layernorm_q16(x, raw_f32_q16[f"blocks.{l}.ln1.weight"], raw_f32_q16[f"blocks.{l}.ln1.bias"], eps_q32)
            qkv = linear_w8a8_q16(norm, raw_w8g32[f"blocks.{l}.attn.qkv.weight"], raw_f32_q16[f"blocks.{l}.attn.qkv.bias"], "per_group32", use_exact_blas_dot=False)
            q_all = qkv[:, :d_model].reshape(seq_len, n_heads, head_dim).astype(np.int64)
            k_all = qkv[:, d_model : 2 * d_model].reshape(seq_len, n_heads, head_dim).astype(np.int64)
            v_all = qkv[:, 2 * d_model :].reshape(seq_len, n_heads, head_dim).astype(np.int64)
            attn_out = np.zeros((seq_len, n_heads, head_dim), dtype=np.int32)
            for i in range(seq_len):
                qi = q_all[i]
                ka = k_all[: i + 1]
                va = v_all[: i + 1]
                dots = np.einsum("hd,thd->ht", qi, ka)
                scores_q16 = apply_multiplier_i64_vec(dots, sc_m, sc_s)
                max_s = scores_q16.max(axis=-1, keepdims=True)
                exps = exp_neg_q16_to_q30(scores_q16 - max_s)
                sum_e = exps.sum(axis=-1, dtype=np.uint64)
                w_q30 = np.empty_like(exps, dtype=np.int64)
                for hh in range(n_heads):
                    se = int(sum_e[hh])
                    half_se = se >> 1
                    for tt in range(i + 1):
                        w_q30[hh, tt] = ((int(exps[hh, tt]) << 30) + half_se) // se
                weighted = np.einsum("ht,thd->hd", w_q30, va)
                attn_out[i] = sat_i32(round_shift_right_i64(weighted, 30))
            attn_out2 = attn_out.reshape(seq_len, d_model)
            proj = linear_w8a8_q16(attn_out2, raw_w8g32[f"blocks.{l}.attn.proj.weight"], raw_f32_q16[f"blocks.{l}.attn.proj.bias"], "per_group32", use_exact_blas_dot=False)
            x = sat_i32(x.astype(np.int64) + proj.astype(np.int64))

            norm2 = layernorm_q16(x, raw_f32_q16[f"blocks.{l}.ln2.weight"], raw_f32_q16[f"blocks.{l}.ln2.bias"], eps_q32)
            fc_in = linear_w8a8_q16(norm2, raw_w8g32[f"blocks.{l}.fc_in.weight"], raw_f32_q16[f"blocks.{l}.fc_in.bias"], "per_group32", use_exact_blas_dot=False)
            g_out = gelu_q16(fc_in, use_tanh=use_tanh)
            fc_out = linear_w8a8_q16(g_out, raw_w8g32[f"blocks.{l}.fc_out.weight"], raw_f32_q16[f"blocks.{l}.fc_out.bias"], "per_group32", use_exact_blas_dot=False)
            x = sat_i32(x.astype(np.int64) + fc_out.astype(np.int64))
            layer_outs.append(x.reshape(-1).tolist())

        h_norm = layernorm_q16(x, ln_f_w, ln_f_b, eps_q32)
        h_norm_flat = h_norm.reshape(-1).tolist()

        logits_all = linear_w8a8_q16(h_norm, emb_w, out_bias, "per_group32", use_exact_blas_dot=False)
        step_lzs: list[int] = []
        step_logits: list[int] = []
        step_lps: list[int] = []
        tot_q16 = 0
        for t, tok in enumerate(cand_ids):
            pos = offset + t
            if 0 <= pos < seq_len:
                lz = logsumexp_tiled_q16_row(logits_all[pos], tile_size=256)
                tl = int(logits_all[pos, tok])
                lp = max(I32_MIN, min(I32_MAX, tl - lz))
                step_lzs.append(lz)
                step_logits.append(tl)
                step_lps.append(lp)
                tot_q16 += lp

        tot_lp = int(round_shift_right_i64(np.array([tot_q16], dtype=np.int64), 6)[0])
        tot_lp = max(I32_MIN, min(I32_MAX, tot_lp))

        seq_records.append(
            {
                "id": cid,
                "context": ctx,
                "text": text,
                "input_ids": inp,
                "target_ids": cand_ids,
                "offset": offset,
                "x0_q16": x0_flat,
                "layer_out_q16": layer_outs,
                "h_norm_q16": h_norm_flat,
                "step_log_z_q16": step_lzs,
                "step_target_logit_q16": step_logits,
                "step_logprob_q16": step_lps,
                "total_logprob": tot_lp,
            }
        )

    return {
        "spec_version": 1,
        "quant_scheme": quant_scheme,
        "vocab_size": vocab_size,
        "vocab_sha256": vocab_sha_bytes.hex(),
        "sequences": seq_records,
    }


def quantize_multipliers_array(scales: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """批量加载期转换：返回 (mults: int64, shifts: int32)。"""
    flat = np.asarray(scales, dtype=np.float64).ravel()
    mults = np.empty(flat.shape, dtype=np.int64)
    shifts = np.empty(flat.shape, dtype=np.int32)
    for i, s in enumerate(flat):
        qm = quantize_multiplier(float(s))
        mults[i] = qm.mult
        shifts[i] = qm.shift
    return mults.reshape(scales.shape), shifts.reshape(scales.shape)


def apply_multiplier_scalar_exact(val: int, mult: int, shift: int) -> int:
    """严格 Python 大整数参考实现（等价于 Rust i128，half-away-from-zero）。"""
    if mult == 0 or val == 0:
        return 0
    neg = val < 0
    mag = -val if neg else val
    prod = mag * mult
    rshift = 31 - shift
    if rshift > 0:
        res = (prod + (1 << (rshift - 1))) >> rshift
    elif rshift < 0:
        res = prod << (-rshift)
    else:
        res = prod
    return -res if neg else res


def apply_multiplier_i64_vec(
    val: np.ndarray,
    mult: np.ndarray,
    shift: np.ndarray,
) -> np.ndarray:
    """向量化 100% 逐位精确 i64 × i32(mult) >> (31 - shift)（零浮点，与 i128 逐位相等）。

    约束：|val| < 2^52，0 <= mult < 2^31，shift in [-31, 30]（即 rshift in [1, 62]）。
    通过 30 位低高拆分在纯 int64/uint64 内完成精确 128 位舍入右移。
    """
    val64 = np.asarray(val, dtype=np.int64)
    mult64 = np.asarray(mult, dtype=np.int64)
    rshift_in = 31 - np.asarray(shift, dtype=np.int64)

    neg = val64 < 0
    mag = np.abs(val64).astype(np.uint64)
    m_u = mult64.astype(np.uint64)

    # 快路径：全部 rshift in [31, 62] 且 mult > 0（覆盖全部常规权重缩放，零布尔花式索引）
    rs_min = int(rshift_in.min())
    rs_max = int(rshift_in.max())
    if rs_min >= 31 and rs_max < 63:
        lo = mag & np.uint64(0x3FFF_FFFF)
        hi = mag >> np.uint64(30)
        top = hi * m_u + ((lo * m_u) >> np.uint64(30))
        k = (rshift_in - 30).astype(np.uint64)
        out_u = (top + (np.uint64(1) << (k - np.uint64(1)))) >> k
        if int(m_u.min()) == 0:
            out_u = np.where(m_u == 0, np.uint64(0), out_u)
        out_i = out_u.astype(np.int64)
        return np.where(neg, -out_i, out_i)

    val64, mult64, rshift = np.broadcast_arrays(val64, mult64, rshift_in)
    neg = val64 < 0
    mag = np.abs(val64).astype(np.uint64)
    m_u = mult64.astype(np.uint64)

    lo = mag & np.uint64(0x3FFF_FFFF)  # < 2^30
    hi = mag >> np.uint64(30)  # < 2^22
    lo_m = lo * m_u  # < 2^61
    hi_m = hi * m_u  # < 2^53
    c = lo_m >> np.uint64(30)  # < 2^31
    rem_lo = lo_m & np.uint64(0x3FFF_FFFF)  # < 2^30
    top = hi_m + c  # mag * mult = (top << 30) + rem_lo, top < 2^54

    out_u = np.zeros_like(top)

    m_ge31 = rshift >= 31
    if np.any(m_ge31):
        rs = rshift[m_ge31]
        k = (rs - 30).astype(np.uint64)
        valid = k < np.uint64(63)
        sub_top = top[m_ge31]
        res = np.zeros_like(sub_top)
        if np.any(valid):
            kv = k[valid]
            res[valid] = (sub_top[valid] + (np.uint64(1) << (kv - np.uint64(1)))) >> kv
        out_u[m_ge31] = res

    m_eq30 = rshift == 30
    if np.any(m_eq30):
        out_u[m_eq30] = top[m_eq30] + (rem_lo[m_eq30] >> np.uint64(29))

    m_mid = (rshift > 0) & (rshift < 30)
    if np.any(m_mid):
        rs = rshift[m_mid].astype(np.uint64)
        out_u[m_mid] = (top[m_mid] << (np.uint64(30) - rs)) + (
            (rem_lo[m_mid] + (np.uint64(1) << (rs - np.uint64(1)))) >> rs
        )

    m_le0 = rshift <= 0
    if np.any(m_le0):
        ls = (-rshift[m_le0]).astype(np.uint64)
        out_u[m_le0] = ((top[m_le0] << np.uint64(30)) + rem_lo[m_le0]) << ls

    out_u = np.where(m_u == 0, np.uint64(0), out_u)
    out_i = out_u.astype(np.int64)
    return np.where(neg, -out_i, out_i)


def sat_i32(x: np.ndarray) -> np.ndarray:
    return np.clip(x, I32_MIN, I32_MAX).astype(np.int32)


def round_shift_right_i64(x: np.ndarray, shift: int) -> np.ndarray:
    """对称 half-away-from-zero 右移（零浮点，与 Rust 逐位一致）。"""
    x64 = np.asarray(x, dtype=np.int64)
    neg = x64 < 0
    mag = np.where(neg, -x64, x64)
    res = (mag + (1 << (shift - 1))) >> shift
    return np.where(neg, -res, res)


# ============================================================================
# 3. 纯整数非线性算子（LayerNorm / GELU / exp / ln / Softmax / LogSumExp）
# ============================================================================


def isqrt_u64_vec(n: np.ndarray) -> np.ndarray:
    """向量化精确整数平方根 floor(sqrt(n))（纯整数，与 Rust bit-by-bit/Newton 逐位一致）。

    对非负 uint64 数组逐元素精确求 floor(sqrt(n))，并用 2 步整数校验保证 100% 精确。
    """
    arr = np.asarray(n, dtype=np.uint64)
    flat = arr.ravel()
    out = np.empty(flat.shape, dtype=np.uint64)
    for i in range(flat.size):
        out[i] = math.isqrt(int(flat[i]))
    return out.reshape(arr.shape)


def isqrt_u128_scalar(n: int) -> int:
    return math.isqrt(n)


def layernorm_q16(
    x_q16: np.ndarray,
    w_q16: np.ndarray,
    b_q16: np.ndarray,
    eps_q32: int,
) -> np.ndarray:
    """纯整数定点 LayerNorm（Q16.16 -> Q16.16）。

    步骤（每行长度 d）：
    1. mean = round_div(sum(x), d)
    2. diff = x - mean (i64)
    3. var_q32 = round_div(sum(diff^2), d) (u128)
    4. std_q24 = isqrt((var_q32 + eps_q32) << 16) (u128 -> u64)
    5. norm_q24 = round_div(diff << 32, std_q24)
    6. y = round_shift_24(norm_q24 * w_q16) + b_q16 -> sat_i32
    """
    orig_shape = x_q16.shape
    d = orig_shape[-1]
    x2 = x_q16.reshape(-1, d).astype(np.int64)
    rows = x2.shape[0]
    w64 = w_q16.astype(np.int64)
    b64 = b_q16.astype(np.int64)
    out = np.empty((rows, d), dtype=np.int32)

    half_d = d >> 1
    for r in range(rows):
        row = x2[r]
        s = int(row.sum())
        if s >= 0:
            mean = (s + half_d) // d
        else:
            mean = -((-s + half_d) // d)
        diff = row - mean
        max_abs_diff = int(np.abs(diff).max())
        if max_abs_diff < (1 << 26):
            # diff^2 < 2^52, sum over d <= 1024 < 2^62，纯 int64 零溢出精确累加
            var_sum = int((diff * diff).sum(dtype=np.int64))
        else:
            var_sum = 0
            for v in diff.tolist():
                var_sum += v * v
        var_q32 = (var_sum + half_d) // d
        denom_q32 = var_q32 + eps_q32
        std_q24 = math.isqrt(denom_q32 << 16)
        if std_q24 == 0:
            std_q24 = 1
        half_std = std_q24 >> 1
        if max_abs_diff < (1 << 30) and std_q24 < (1 << 62):
            abs_d = np.abs(diff)
            q_mag = ((abs_d << 32) + half_std) // std_q24
            norms = np.where(diff < 0, -q_mag, q_mag)
        else:
            norms = np.empty(d, dtype=np.int64)
            for i, dv in enumerate(diff.tolist()):
                if dv >= 0:
                    norms[i] = ((dv << 32) + half_std) // std_q24
                else:
                    norms[i] = -((((-dv) << 32) + half_std) // std_q24)
        prod = norms * w64  # Q40 (norm_q24 * w_q16)
        y = round_shift_right_i64(prod, 24) + b64
        out[r] = sat_i32(y)
    return out.reshape(orig_shape)


def gelu_q16(x_q16: np.ndarray, use_tanh: bool = False) -> np.ndarray:
    """纯整数定点 GELU（Q16.16 -> Q16.16），基于 1025 项 Q30 CDF LUT + 线性插值。"""
    lut = GELU_PHI_TANH_LUT_Q30 if use_tanh else GELU_PHI_ERF_LUT_Q30
    x64 = x_q16.astype(np.int64)
    neg = x64 < 0
    ax = np.where(neg, -x64, x64)

    in_dom = ax < GELU_DOMAIN_MAX_Q16
    ax_clamped = np.minimum(ax, GELU_DOMAIN_MAX_Q16 - 1)
    idx = (ax_clamped >> GELU_STEP_SHIFT).astype(np.intp)
    frac = ax_clamped & ((1 << GELU_STEP_SHIFT) - 1)

    y0 = lut[idx]
    y1 = lut[idx + 1]
    phi_pos = y0 + (((y1 - y0) * frac + (1 << (GELU_STEP_SHIFT - 1))) >> GELU_STEP_SHIFT)
    phi_pos = np.where(in_dom, phi_pos, 1 << 30)
    phi = np.where(neg, (1 << 30) - phi_pos, phi_pos)

    prod = x64 * phi  # Q46
    res = round_shift_right_i64(prod, 30)
    return sat_i32(res)


def exp_neg_q16_to_q30(dx_q16: np.ndarray) -> np.ndarray:
    """纯整数定点 exp(x)，输入 dx_q16 <= 0（Q16.16），输出 Q30 uint64 in [0, 2^30]。"""
    dx = np.asarray(dx_q16, dtype=np.int64)
    under = dx <= EXP_MIN_X_Q16
    u = np.where(under, 0, np.maximum(-dx, 0)).astype(np.uint64)  # Q16.16 >= 0

    # t_q32 = (u * INV_LN2_Q32) >> 16，表示 -x / ln(2) 的 Q32.32
    t_q32 = (u * np.uint64(INV_LN2_Q32)) >> np.uint64(16)
    k = t_q32 >> np.uint64(32)  # 整数部分 [0..29]
    frac_q32 = t_q32 & np.uint64(0xFFFF_FFFF)  # 小数部分 f in [0, 1)

    # 高 EXP_LUT_BITS 位作索引，低 (32 - EXP_LUT_BITS) 位作线性插值
    rem_bits = 32 - EXP_LUT_BITS  # 23
    idx = (frac_q32 >> np.uint64(rem_bits)).astype(np.intp)
    rem = (frac_q32 & np.uint64((1 << rem_bits) - 1)).astype(np.int64)

    y0 = EXP2_NEG_LUT_Q30[idx]
    y1 = EXP2_NEG_LUT_Q30[idx + 1]
    # y1 <= y0，所以 y0 - ((y0 - y1) * rem + half) >> rem_bits
    diff = y0 - y1
    interp = y0 - ((diff * rem + (1 << (rem_bits - 1))) >> rem_bits)

    # 右移 k 位（四舍五入，无布尔花式索引）
    k_i = k.astype(np.int64)
    k_safe = np.clip(k_i, 1, 31)
    shifted = (interp + (np.int64(1) << (k_safe - 1))) >> k_safe
    out = np.where(under | (k_i >= 31), np.int64(0), np.where(k_i == 0, interp, shifted))
    return out.astype(np.uint64)


def ln_sum_q30_to_q16_scalar(s_q30: int) -> int:
    """纯整数定点 ln(s_q30 / 2^30) -> Q16.16 i32，要求 s_q30 >= 2^30。"""
    if s_q30 <= (1 << 30):
        return 0
    msb = s_q30.bit_length() - 1  # >= 30
    e = msb - 30
    lz = 63 - msb
    s_norm = s_q30 << lz  # bit 63 == 1, Q1.63 in [1.0, 2.0)
    u_q63 = s_norm - (1 << 63)  # in [0, 2^63)
    # 高 LN_LUT_BITS 位索引，接下来 24 位插值
    shift_idx = 63 - LN_LUT_BITS  # 54
    idx = u_q63 >> shift_idx
    rem24 = (u_q63 >> (shift_idx - 24)) & ((1 << 24) - 1)
    y0 = int(LN1P_LUT_Q30[idx])
    y1 = int(LN1P_LUT_Q30[idx + 1])
    ln_m_q30 = y0 + (((y1 - y0) * rem24 + (1 << 23)) >> 24)
    ln_total_q30 = e * LN2_Q30 + ln_m_q30
    # Q30 -> Q16 (右移 14 位，四舍五入)
    return (ln_total_q30 + (1 << 13)) >> 14


def logsumexp_q16_rows(logits_q16: np.ndarray) -> np.ndarray:
    """纯整数定点 LogSumExp（[M, V] Q16.16 -> [M] Q16.16）。"""
    max_z = logits_q16.max(axis=-1)  # [M] int32
    dx = logits_q16.astype(np.int64) - max_z[:, None].astype(np.int64)
    exps = exp_neg_q16_to_q30(dx)  # [M, V] uint64
    sums = exps.sum(axis=-1, dtype=np.uint64)  # [M] uint64, <= V * 2^30 < 2^46
    out = np.empty(logits_q16.shape[0], dtype=np.int32)
    for i in range(logits_q16.shape[0]):
        ln_s = ln_sum_q30_to_q16_scalar(int(sums[i]))
        out[i] = max(I32_MIN, min(I32_MAX, int(max_z[i]) + ln_s))
    return out


# ============================================================================
# 4. 动态对称 INT8 激活量化（纯整数）与 W8A8 线性层
# ============================================================================


def quantize_act_dynamic_q16(
    x_q16: np.ndarray,
    granularity: str = "per_group32",
    group_size: int = 32,
) -> tuple[np.ndarray, np.ndarray]:
    """纯整数动态对称 INT8 激活量化（Q16.16 -> int8 + max_abs_q16）。

    返回：
    - q_x: int8, shape [M, K]
    - max_abs: int64, shape [M, ng]（每组对应的原始 Q16.16 最大绝对值；per_token 时各组共享同值）

    量化公式（纯整数，无浮点）：
      q_x[j] = clamp(round_div(x_q16[j] * 127, max_abs), -127, 127)
    """
    m, k = x_q16.shape
    ng = k // group_size
    x64 = x_q16.astype(np.int64).reshape(m, ng, group_size)
    abs_x = np.abs(x64)

    if granularity == "per_group32":
        max_abs = abs_x.max(axis=2)  # [M, ng]
    elif granularity == "per_token":
        tok_max = abs_x.max(axis=(1, 2), keepdims=False)  # [M]
        max_abs = np.broadcast_to(tok_max[:, None], (m, ng)).copy()
    else:
        raise ValueError(f"未知激活粒度: {granularity!r}")

    # 纯整数精确对称四舍五入除法：sign(x) * ((|x| * 127 + max_abs // 2) // max_abs)
    # 与 Rust: ((x.unsigned_abs() as u64 * 127 + (max_abs >> 1)) / max_abs) 逐位一致
    denom = np.where(max_abs > 0, max_abs, 1)
    num = abs_x * 127 + (denom[:, :, None] >> 1)
    q_mag = np.where(max_abs[:, :, None] > 0, num // denom[:, :, None], 0)
    q_mag = np.minimum(q_mag, 127)
    q_x = np.where(x64 < 0, -q_mag, q_mag).astype(np.int8).reshape(m, k)
    return q_x, max_abs


@dataclass
class QuantWeight2D:
    """加载期准备好的纯整数 2D 权重（group-32 或 per-row 对称 INT8 + QuantizedMultiplier）。"""

    q_w: np.ndarray  # [N, K] int8
    w_mult: np.ndarray  # [N, ng] int64 (QuantizedMultiplier.mult for s_w / 127)
    w_shift: np.ndarray  # [N, ng] int32 (QuantizedMultiplier.shift for s_w / 127)
    group_size: int
    # 仅用于 FP32 误差归因对照，推理热路径绝不读取
    fp32_ref: np.ndarray | None = None


def prepare_quant_weight(
    w_fp32: np.ndarray,
    group_size: int = 32,
    per_row: bool = False,
) -> QuantWeight2D:
    """加载期离线量化：FP32 -> i8 + QuantizedMultiplier(s_w / 127)。"""
    n, k = w_fp32.shape
    ng = k // group_size
    if per_row:
        q, scales_row, _ = export_tsnl.quantize_per_row_int8(w_fp32)
        scales_g = np.broadcast_to(scales_row[:, None], (n, ng)).copy()
    else:
        q, scales_g, _ = export_tsnl.quantize_group32_int8(w_fp32, group_size=group_size)
    # 预先将 / 127.0 折入 QuantizedMultiplier，运行时零浮点
    w_mult, w_shift = quantize_multipliers_array(scales_g.astype(np.float64) / 127.0)
    return QuantWeight2D(
        q_w=q,
        w_mult=w_mult,
        w_shift=w_shift,
        group_size=group_size,
        fp32_ref=w_fp32,
    )


def linear_w8a8_q16(
    x_q16: np.ndarray,
    w: QuantWeight2D,
    bias_q16: np.ndarray | None,
    act_granularity: str = "per_group32",
    use_exact_blas_dot: bool = True,
) -> np.ndarray:
    """纯整数 W8A8 线性层（[M, K] Q16.16 -> [M, N] Q16.16）。

    注意：`use_exact_blas_dot=True` 仅在离线 Python 评测中加速每组 32 维 `i8×i8→i32` 内积：
    因为 `|dot_g| <= 127*127*32 = 516,128 << 2^53`，IEEE-754 f64 中间和与精确 int32 累加
    在数学上 100% 逐位相等（由自检函数强制验证 `max_diff == 0`）。
    """
    m, k = x_q16.shape
    n, wk = w.q_w.shape
    assert k == wk
    gs = w.group_size
    ng = k // gs

    q_x, act_max_abs = quantize_act_dynamic_q16(x_q16, granularity=act_granularity, group_size=gs)
    qx_g = q_x.reshape(m, ng, gs)
    qw_g = w.q_w.reshape(n, ng, gs)

    acc = np.zeros((m, n), dtype=np.int64)
    if bias_q16 is not None:
        acc += bias_q16[None, :].astype(np.int64)

    for g in range(ng):
        if use_exact_blas_dot:
            # 精确等价于 sum_{j=0..gs-1} int32(qx[m,g,j]) * int32(qw[n,g,j])
            dot_g = np.matmul(
                qx_g[:, g, :].astype(np.float64),
                qw_g[:, g, :].T.astype(np.float64),
            ).astype(np.int64)
        else:
            dot_g = np.einsum(
                "mj,nj->mn",
                qx_g[:, g, :].astype(np.int32),
                qw_g[:, g, :].astype(np.int32),
            ).astype(np.int64)

        scaled_dot = dot_g * act_max_abs[:, g : g + 1]  # |val| <= 516128 * 2^31 < 2^51
        contrib = apply_multiplier_i64_vec(
            scaled_dot,
            w.w_mult[None, :, g],
            w.w_shift[None, :, g],
        )
        acc += contrib

    return sat_i32(acc)


def emb_lookup_q16(
    tok_ids: np.ndarray,
    pos_ids: np.ndarray,
    emb_w: QuantWeight2D,
    pos_emb_q16: np.ndarray,
) -> np.ndarray:
    """纯整数 Embedding 查表 + PosEmb（输出 Q16.16）。

    复用 `emb_w` 的单一 `QuantizedMultiplier(s_w / 127)`：
      emb_q16[j] = apply_multiplier(q_w[j] * (127 * 65536), w_qm_g)
    """
    m = tok_ids.shape[0]
    d = emb_w.q_w.shape[1]
    gs = emb_w.group_size
    ng = d // gs

    q_rows = emb_w.q_w[tok_ids].reshape(m, ng, gs).astype(np.int64)
    w_m = emb_w.w_mult[tok_ids][:, :, None]  # [M, ng, 1]
    w_s = emb_w.w_shift[tok_ids][:, :, None]  # [M, ng, 1]
    scaled = q_rows * (127 * Q_ONE)  # |val| <= 127 * 127 * 65536 ~ 1.06e9
    emb_vals = apply_multiplier_i64_vec(
        scaled,
        np.broadcast_to(w_m, scaled.shape),
        np.broadcast_to(w_s, scaled.shape),
    ).reshape(m, d)
    pos_vals = pos_emb_q16[pos_ids].astype(np.int64)
    return sat_i32(emb_vals + pos_vals)


# ============================================================================
# 5. 混合/全定点可配置 Transformer 模拟器（支持逐层归因消融）
# ============================================================================


@dataclass(frozen=True)
class SimConfig:
    """逐算子定点/FP32 开关配置（全 True = 100% 纯整数零浮点定点推理）。"""

    emb_lookup: bool = True
    emb_out: bool = True
    qkv: bool = True
    proj: bool = True
    fc_in: bool = True
    fc_out: bool = True
    ln: bool = True
    gelu: bool = True
    softmax: bool = True
    logsumexp: bool = True
    logprob_q10: bool = True
    act_granularity: str = "per_group32"  # "per_group32" | "per_token"
    weight_group_size: int = 32  # 32 | 16 | 8
    emb_group_size: int = 32  # 32 | 16 | 8 (可单独调 emb 分组粒度)
    weight_per_row: bool = False
    use_tanh_gelu: bool = False
    use_exact_blas_dot: bool = True


def _fp32_to_q16(x: np.ndarray) -> np.ndarray:
    return np.clip(np.rint(x.astype(np.float64) * Q_ONE), I32_MIN, I32_MAX).astype(np.int32)


def _q16_to_fp32(x: np.ndarray) -> np.ndarray:
    return (x.astype(np.float64) / Q_ONE).astype(np.float32)


class FixedPointTransformerSim:
    """可逐层切换 FP32 / 纯整数定点的 CharTransformer 模拟器。"""

    def __init__(self, ckpt: dict[str, Any], cfg_sim: SimConfig) -> None:
        self.cfg_sim = cfg_sim
        cfg = ckpt["config"]
        self.d_model = int(cfg["d_model"])
        self.n_layers = int(cfg["num_layers"])
        self.n_heads = int(cfg["n_heads"])
        self.head_dim = self.d_model // self.n_heads
        self.max_len = int(cfg["max_len"])
        self.vocab_size = int(cfg["vocab_size"])
        self.ln_eps = 1e-5
        self.eps_q32 = int(round(self.ln_eps * (1 << 32)))

        # Attention scale = 1 / sqrt(head_dim), 转为 QuantizedMultiplier
        # 注意：Q·K 在 Q16.16 * Q16.16 = Q32.32，因此我们需要 (q·k) * (scale / 2^16) -> Q16.16
        self.attn_scale_f = 1.0 / math.sqrt(self.head_dim)
        self.attn_scale_qm = quantize_multiplier(self.attn_scale_f / Q_ONE)

        sd = ckpt["model_state_dict"]

        def get_np(name: str) -> np.ndarray:
            return sd[name].detach().cpu().float().contiguous().numpy()

        emb_f = get_np("emb.weight")
        self.emb_w = prepare_quant_weight(
            emb_f,
            group_size=cfg_sim.emb_group_size,
            per_row=cfg_sim.weight_per_row,
        )
        self.pos_emb_f = get_np("pos_emb.weight")
        self.pos_emb_q16 = _fp32_to_q16(self.pos_emb_f)
        self.ln_f_w_f = get_np("ln_f.weight")
        self.ln_f_b_f = get_np("ln_f.bias")
        self.ln_f_w_q16 = _fp32_to_q16(self.ln_f_w_f)
        self.ln_f_b_q16 = _fp32_to_q16(self.ln_f_b_f)
        self.out_bias_f = get_np("out_bias")
        self.out_bias_q16 = _fp32_to_q16(self.out_bias_f)

        self.blocks: list[dict[str, Any]] = []
        for l in range(self.n_layers):
            blk: dict[str, Any] = {}
            for sub in ("ln1.weight", "ln1.bias", "ln2.weight", "ln2.bias"):
                arr = get_np(f"blocks.{l}.{sub}")
                blk[sub + "_f"] = arr
                blk[sub + "_q16"] = _fp32_to_q16(arr)
            for proj_name in ("attn.qkv", "attn.proj", "fc_in", "fc_out"):
                w_arr = get_np(f"blocks.{l}.{proj_name}.weight")
                b_arr = get_np(f"blocks.{l}.{proj_name}.bias")
                blk[proj_name + ".w"] = prepare_quant_weight(
                    w_arr,
                    group_size=cfg_sim.weight_group_size,
                    per_row=cfg_sim.weight_per_row,
                )
                blk[proj_name + ".b_f"] = b_arr
                blk[proj_name + ".b_q16"] = _fp32_to_q16(b_arr)
            self.blocks.append(blk)

    def _is_pure_fixed(self) -> bool:
        c = self.cfg_sim
        return (
            c.emb_lookup
            and c.emb_out
            and c.qkv
            and c.proj
            and c.fc_in
            and c.fc_out
            and c.ln
            and c.gelu
            and c.softmax
            and c.logsumexp
            and c.logprob_q10
        )

    def _run_linear(
        self,
        x_q16: np.ndarray,
        x_f: np.ndarray | None,
        w: QuantWeight2D,
        b_q16: np.ndarray,
        b_f: np.ndarray,
        use_fixed: bool,
    ) -> tuple[np.ndarray, np.ndarray | None]:
        if use_fixed:
            y_q16 = linear_w8a8_q16(
                x_q16,
                w,
                b_q16,
                act_granularity=self.cfg_sim.act_granularity,
                use_exact_blas_dot=self.cfg_sim.use_exact_blas_dot,
            )
            return y_q16, (None if self._is_pure_fixed() else _q16_to_fp32(y_q16))
        else:
            xf = x_f if x_f is not None else _q16_to_fp32(x_q16)
            assert w.fp32_ref is not None
            yf = (xf.astype(np.float32) @ w.fp32_ref.T) + b_f
            return _fp32_to_q16(yf), yf

    def _run_ln(
        self,
        x_q16: np.ndarray,
        x_f: np.ndarray | None,
        w_q16: np.ndarray,
        b_q16: np.ndarray,
        w_f: np.ndarray,
        b_f: np.ndarray,
    ) -> tuple[np.ndarray, np.ndarray | None]:
        if self.cfg_sim.ln:
            y_q16 = layernorm_q16(x_q16, w_q16, b_q16, self.eps_q32)
            return y_q16, (None if self._is_pure_fixed() else _q16_to_fp32(y_q16))
        else:
            xf = (x_f if x_f is not None else _q16_to_fp32(x_q16)).astype(np.float64)
            mean = xf.mean(axis=-1, keepdims=True)
            var = ((xf - mean) ** 2).mean(axis=-1, keepdims=True)
            yf = ((xf - mean) / np.sqrt(var + self.ln_eps)).astype(np.float32) * w_f + b_f
            return _fp32_to_q16(yf), yf

    def _run_gelu(
        self, x_q16: np.ndarray, x_f: np.ndarray | None
    ) -> tuple[np.ndarray, np.ndarray | None]:
        if self.cfg_sim.gelu:
            y_q16 = gelu_q16(x_q16, use_tanh=self.cfg_sim.use_tanh_gelu)
            return y_q16, (None if self._is_pure_fixed() else _q16_to_fp32(y_q16))
        else:
            xf = x_f if x_f is not None else _q16_to_fp32(x_q16)
            t = torch.from_numpy(xf)
            approx = "tanh" if self.cfg_sim.use_tanh_gelu else "none"
            yf = torch.nn.functional.gelu(t, approximate=approx).numpy()
            return _fp32_to_q16(yf), yf

    def forward_dag(
        self,
        tok_ids: np.ndarray,
        pos_ids: np.ndarray,
        ancestors_list: list[list[int]],
        output_node_indices: list[int],
    ) -> tuple[np.ndarray, np.ndarray]:
        """对拓扑有序前缀 Trie DAG 批量前向，返回 `(logits_q16/f, log_z_q16/f)`。

        当 `self._is_pure_fixed()` 为 True 时，全过程零浮点运算，返回 `(logits_q16 [K, V], log_z_q16 [K])` (int32)。
        """
        pure = self._is_pure_fixed()
        m = tok_ids.shape[0]
        d = self.d_model
        h_cnt = self.n_heads
        hd = self.head_dim

        # Step 0: Embedding + PosEmb
        if self.cfg_sim.emb_lookup:
            x_q16 = emb_lookup_q16(tok_ids, pos_ids, self.emb_w, self.pos_emb_q16)
            x_f = None if pure else _q16_to_fp32(x_q16)
        else:
            assert self.emb_w.fp32_ref is not None
            x_f = self.emb_w.fp32_ref[tok_ids] + self.pos_emb_f[pos_ids]
            x_q16 = _fp32_to_q16(x_f)

        # Step 1: L 层 Pre-LN Transformer Block
        for blk in self.blocks:
            # 1a. LN1
            norm_q16, norm_f = self._run_ln(
                x_q16, x_f, blk["ln1.weight_q16"], blk["ln1.bias_q16"], blk["ln1.weight_f"], blk["ln1.bias_f"]
            )
            # 1b. QKV
            qkv_q16, qkv_f = self._run_linear(
                norm_q16, norm_f, blk["attn.qkv.w"], blk["attn.qkv.b_q16"], blk["attn.qkv.b_f"], self.cfg_sim.qkv
            )
            # 1c. Causal Multi-Head Self-Attention
            if self.cfg_sim.softmax:
                q_all = qkv_q16[:, :d].reshape(m, h_cnt, hd).astype(np.int64)
                k_all = qkv_q16[:, d : 2 * d].reshape(m, h_cnt, hd).astype(np.int64)
                v_all = qkv_q16[:, 2 * d :].reshape(m, h_cnt, hd).astype(np.int64)
                attn_out_q16 = np.zeros((m, h_cnt, hd), dtype=np.int32)
                sc_m = np.array(self.attn_scale_qm.mult, dtype=np.int64)
                sc_s = np.array(self.attn_scale_qm.shift, dtype=np.int64)

                for i in range(m):
                    anc = ancestors_list[i]
                    # q_i: [H, hd], k_anc: [T, H, hd] -> dots: [H, T] (i64, Q32.32)
                    qi = q_all[i]  # [H, hd]
                    ka = k_all[anc]  # [T, H, hd]
                    va = v_all[anc]  # [T, H, hd]
                    dots = np.einsum("hd,thd->ht", qi, ka)  # exact int64
                    scores_q16 = apply_multiplier_i64_vec(dots, sc_m, sc_s)  # [H, T] Q16.16
                    max_s = scores_q16.max(axis=-1, keepdims=True)
                    exps = exp_neg_q16_to_q30(scores_q16 - max_s)  # [H, T] uint64
                    sum_e = exps.sum(axis=-1, dtype=np.uint64)  # [H] uint64
                    # w_q30 = round_div(exps << 30, sum_e) -> [H, T] int64
                    # 逐头精确整数除法（T <= 64, H = 8）
                    w_q30 = np.empty_like(exps, dtype=np.int64)
                    for hh in range(h_cnt):
                        se = int(sum_e[hh])
                        half_se = se >> 1
                        for tt in range(len(anc)):
                            w_q30[hh, tt] = ((int(exps[hh, tt]) << 30) + half_se) // se
                    # out_h = round_shift_30(sum_t w_q30[h, t] * v[t, h, d])
                    weighted = np.einsum("ht,thd->hd", w_q30, va)  # exact int64 (< 2^54)
                    attn_out_q16[i] = sat_i32(round_shift_right_i64(weighted, 30))

                attn_out_q16 = attn_out_q16.reshape(m, d)
                attn_out_f = None if pure else _q16_to_fp32(attn_out_q16)
            else:
                qkv_fl = qkv_f if qkv_f is not None else _q16_to_fp32(qkv_q16)
                q_all_f = qkv_fl[:, :d].reshape(m, h_cnt, hd)
                k_all_f = qkv_fl[:, d : 2 * d].reshape(m, h_cnt, hd)
                v_all_f = qkv_fl[:, 2 * d :].reshape(m, h_cnt, hd)
                attn_out_f = np.zeros((m, h_cnt, hd), dtype=np.float32)
                for i in range(m):
                    anc = ancestors_list[i]
                    qi = q_all_f[i]
                    ka = k_all_f[anc]
                    va = v_all_f[anc]
                    sc = np.einsum("hd,thd->ht", qi, ka) * self.attn_scale_f
                    sc = sc - sc.max(axis=-1, keepdims=True)
                    ex = np.exp(sc)
                    pr = ex / ex.sum(axis=-1, keepdims=True)
                    attn_out_f[i] = np.einsum("ht,thd->hd", pr, va)
                attn_out_f = attn_out_f.reshape(m, d)
                attn_out_q16 = _fp32_to_q16(attn_out_f)

            # 1d. Proj + residual
            proj_q16, proj_f = self._run_linear(
                attn_out_q16, attn_out_f, blk["attn.proj.w"], blk["attn.proj.b_q16"], blk["attn.proj.b_f"], self.cfg_sim.proj
            )
            if pure:
                x_q16 = sat_i32(x_q16.astype(np.int64) + proj_q16.astype(np.int64))
            else:
                assert x_f is not None and proj_f is not None
                x_f = x_f + proj_f
                x_q16 = _fp32_to_q16(x_f)

            # 1e. LN2 + MLP + residual
            norm2_q16, norm2_f = self._run_ln(
                x_q16, x_f, blk["ln2.weight_q16"], blk["ln2.bias_q16"], blk["ln2.weight_f"], blk["ln2.bias_f"]
            )
            fc_in_q16, fc_in_f = self._run_linear(
                norm2_q16, norm2_f, blk["fc_in.w"], blk["fc_in.b_q16"], blk["fc_in.b_f"], self.cfg_sim.fc_in
            )
            gelu_out_q16, gelu_out_f = self._run_gelu(fc_in_q16, fc_in_f)
            fc_out_q16, fc_out_f = self._run_linear(
                gelu_out_q16, gelu_out_f, blk["fc_out.w"], blk["fc_out.b_q16"], blk["fc_out.b_f"], self.cfg_sim.fc_out
            )
            if pure:
                x_q16 = sat_i32(x_q16.astype(np.int64) + fc_out_q16.astype(np.int64))
            else:
                assert x_f is not None and fc_out_f is not None
                x_f = x_f + fc_out_f
                x_q16 = _fp32_to_q16(x_f)

        # Step 2: Final LN
        h_norm_q16, h_norm_f = self._run_ln(
            x_q16, x_f, self.ln_f_w_q16, self.ln_f_b_q16, self.ln_f_w_f, self.ln_f_b_f
        )

        # Step 3: Output head (仅对需要的输出节点投影)
        sel = np.array(output_node_indices, dtype=np.intp)
        h_sel_q16 = h_norm_q16[sel]
        h_sel_f = None if h_norm_f is None else h_norm_f[sel]
        logits_q16, logits_f = self._run_linear(
            h_sel_q16, h_sel_f, self.emb_w, self.out_bias_q16, self.out_bias_f, self.cfg_sim.emb_out
        )

        # Step 4: LogSumExp
        if self.cfg_sim.logsumexp:
            log_z_q16 = logsumexp_q16_rows(logits_q16)
            return logits_q16, log_z_q16
        else:
            lf = logits_f if logits_f is not None else _q16_to_fp32(logits_q16)
            lf64 = lf.astype(np.float64)
            mx = lf64.max(axis=-1, keepdims=True)
            lz = (mx[:, 0] + np.log(np.exp(lf64 - mx).sum(axis=-1))).astype(np.float32)
            return lf, lz

    def score_candidates_trie(
        self, vocab: CharVocab, candidates: list[str], context_prefix: str = ""
    ) -> tuple[list[float], list[int], int]:
        """前缀 Trie 批量打分，返回 `(float_scores, logprob_i32_scores, trie_nodes)`。"""
        if not candidates:
            return [], [], 0
        encoded_cands = [vocab.encode(c) for c in candidates]
        if all(len(c) == 0 for c in encoded_cands):
            return [0.0] * len(candidates), [0] * len(candidates), 0

        node_tok, node_parent, node_depth, _, cand_steps = rerank_eval._build_internal_prefix_trie(encoded_cands)
        num_nodes = len(node_tok)
        prefix = [BOS_ID] + (vocab.encode(context_prefix) if context_prefix else [])
        root_dag_idx = len(prefix) - 1
        max_seq_needed = len(prefix) + max(node_depth)
        if max_seq_needed > self.max_len:
            # 截断回退：逐条评测
            f_scores: list[float] = []
            i_scores: list[int] = []
            for c_ids in encoded_cands:
                if not c_ids:
                    f_scores.append(0.0)
                    i_scores.append(0)
                    continue
                inp = prefix + c_ids[:-1]
                off = len(prefix) - 1
                if len(inp) > self.max_len:
                    trim = len(inp) - self.max_len
                    inp = inp[trim:]
                    off -= trim
                tok_arr = np.array(inp, dtype=np.intp)
                pos_arr = np.arange(len(inp), dtype=np.intp)
                anc = [list(range(i + 1)) for i in range(len(inp))]
                out_idx = [i for i in range(len(inp)) if i >= off]
                logits, log_z = self.forward_dag(tok_arr, pos_arr, anc, out_idx)
                pos_to_out = {p: k for k, p in enumerate(out_idx)}
                if self.cfg_sim.logsumexp:
                    tot_q16 = 0
                    for t, tok in enumerate(c_ids):
                        p = off + t
                        if p >= 0:
                            oi = pos_to_out[p]
                            tot_q16 += int(logits[oi, tok]) - int(log_z[oi])
                    lp_q10 = int(round_shift_right_i64(np.array([tot_q16], dtype=np.int64), 6)[0])
                    lp_q10 = max(I32_MIN, min(I32_MAX, lp_q10))
                    i_scores.append(lp_q10)
                    f_scores.append(lp_q10 / 1024.0 if self.cfg_sim.logprob_q10 else tot_q16 / float(Q_ONE))
                else:
                    tot_f = 0.0
                    for t, tok in enumerate(c_ids):
                        p = off + t
                        if p >= 0:
                            oi = pos_to_out[p]
                            tot_f += float(logits[oi, tok]) - float(log_z[oi])
                    lp_q10 = max(I32_MIN, min(I32_MAX, int(round(tot_f * 1024.0))))
                    i_scores.append(lp_q10)
                    f_scores.append(lp_q10 / 1024.0 if self.cfg_sim.logprob_q10 else tot_f)
            return f_scores, i_scores, num_nodes

        total_nodes = root_dag_idx + num_nodes
        toks = np.empty(total_nodes, dtype=np.intp)
        poss = np.empty(total_nodes, dtype=np.intp)
        parents: list[int | None] = [None] * total_nodes
        for i, tk in enumerate(prefix):
            toks[i] = tk
            poss[i] = i
            parents[i] = None if i == 0 else i - 1
        for u in range(1, num_nodes):
            p_dag = root_dag_idx + node_parent[u]
            d_idx = root_dag_idx + u
            toks[d_idx] = node_tok[u]
            poss[d_idx] = poss[p_dag] + 1
            parents[d_idx] = p_dag

        ancestors_list: list[list[int]] = []
        for idx in range(total_nodes):
            chain: list[int] = []
            cur: int | None = idx
            while cur is not None:
                chain.append(cur)
                cur = parents[cur]
            chain.reverse()
            ancestors_list.append(chain)

        out_indices = list(range(root_dag_idx, total_nodes))
        logits, log_z = self.forward_dag(toks, poss, ancestors_list, out_indices)

        f_scores = []
        i_scores = []
        if self.cfg_sim.logsumexp:
            for steps in cand_steps:
                tot_q16 = 0
                for u, tok in steps:
                    tot_q16 += int(logits[u, tok]) - int(log_z[u])
                lp_q10 = int(round_shift_right_i64(np.array([tot_q16], dtype=np.int64), 6)[0])
                lp_q10 = max(I32_MIN, min(I32_MAX, lp_q10))
                i_scores.append(lp_q10)
                f_scores.append(lp_q10 / 1024.0 if self.cfg_sim.logprob_q10 else tot_q16 / float(Q_ONE))
        else:
            for steps in cand_steps:
                tot_f = 0.0
                for u, tok in steps:
                    tot_f += float(logits[u, tok]) - float(log_z[u])
                lp_q10 = max(I32_MIN, min(I32_MAX, int(round(tot_f * 1024.0))))
                i_scores.append(lp_q10)
                f_scores.append(lp_q10 / 1024.0 if self.cfg_sim.logprob_q10 else tot_f)
        return f_scores, i_scores, num_nodes


# ============================================================================
# 6. 自检：证明向量化加速路径与严格纯整数标量参考逐位一致
# ============================================================================


def run_bit_exact_self_test() -> None:
    rng = np.random.default_rng(20261207)
    # 1. apply_multiplier_i64_vec vs Python exact i128
    vals = rng.integers(-(1 << 50), (1 << 50), size=20000, dtype=np.int64)
    vals[:10] = [0, 1, -1, 516128, -516128, (1 << 50) - 1, -(1 << 50) + 1, 127 * 65536, -127 * 65536, 1 << 30]
    scales = 10.0 ** rng.uniform(-7.0, 2.0, size=20000)
    scales[0] = 0.0
    mults, shifts = quantize_multipliers_array(scales)
    vec_out = apply_multiplier_i64_vec(vals, mults, shifts)
    for i in range(len(vals)):
        ref = apply_multiplier_scalar_exact(int(vals[i]), int(mults[i]), int(shifts[i]))
        assert int(vec_out[i]) == ref, f"mul mismatch at {i}: vec={vec_out[i]} ref={ref}"

    # 2. linear_w8a8_q16 BLAS-dot vs strict int32 einsum
    x = rng.integers(-200 * Q_ONE, 200 * Q_ONE, size=(7, 256), dtype=np.int32)
    w_f = rng.normal(0.0, 0.3, size=(64, 256)).astype(np.float32)
    b_q = rng.integers(-10 * Q_ONE, 10 * Q_ONE, size=(64,), dtype=np.int32)
    qw = prepare_quant_weight(w_f, group_size=32)
    y_fast = linear_w8a8_q16(x, qw, b_q, "per_group32", use_exact_blas_dot=True)
    y_strict = linear_w8a8_q16(x, qw, b_q, "per_group32", use_exact_blas_dot=False)
    assert np.array_equal(y_fast, y_strict), "BLAS-dot 与严格 int32 累加不一致!"

    # 3. exp_neg_q16_to_q30 & ln_sum_q30_to_q16 精度界核验
    xs = np.linspace(-18.0, 0.0, 4097)
    xs_q16 = np.rint(xs * Q_ONE).astype(np.int64)
    got_exp = exp_neg_q16_to_q30(xs_q16).astype(np.float64) / (1 << 30)
    ref_exp = np.exp(xs_q16 / float(Q_ONE))
    max_exp_err = float(np.max(np.abs(got_exp - ref_exp)))
    assert max_exp_err < 1e-6, f"exp max err too large: {max_exp_err}"

    # ln check on [1, 7396]
    max_ln_err = 0.0
    for s_val in np.geomspace(1.0, 7396.0, 2000):
        s_q30 = int(round(s_val * (1 << 30)))
        got_ln = ln_sum_q30_to_q16_scalar(s_q30) / float(Q_ONE)
        ref_ln = math.log(s_q30 / float(1 << 30))
        max_ln_err = max(max_ln_err, abs(got_ln - ref_ln))
    assert max_ln_err < 2e-5, f"ln max err too large: {max_ln_err}"

    # gelu check on [-10, 10]
    gx = np.linspace(-10.0, 10.0, 4097)
    gx_q16 = np.rint(gx * Q_ONE).astype(np.int32)
    got_gelu = gelu_q16(gx_q16, use_tanh=False).astype(np.float64) / Q_ONE
    ref_gelu = torch.nn.functional.gelu(torch.from_numpy((gx_q16 / float(Q_ONE)).astype(np.float32))).numpy()
    max_gelu_err = float(np.max(np.abs(got_gelu - ref_gelu)))
    assert max_gelu_err < 3e-5, f"gelu max err too large: {max_gelu_err}"

    print(
        f"[SELF-TEST PASS] mul_i128_diff=0 | gemm_dot_diff=0 | "
        f"exp_max_err={max_exp_err:.2e} | ln_max_err={max_ln_err:.2e} | gelu_max_err={max_gelu_err:.2e}"
    )


# ============================================================================
# 7. nbest 评测与逐层误差归因
# ============================================================================


def evaluate_sim_on_nbest(
    sim: FixedPointTransformerSim,
    vocab: CharVocab,
    cases: list[dict[str, Any]],
    fp32_hits_fixed_w: list[bool] | None = None,
    fixed_w: float = 1.2,
    w_grid: list[float] | None = None,
) -> dict[str, Any]:
    weights = list(w_grid) if w_grid is not None else list(rerank_eval.DEFAULT_W_GRID)
    if 0.0 not in weights:
        weights = [0.0] + weights

    t0 = time.perf_counter()
    all_nn_scores: list[list[float]] = []
    all_coarse: list[list[float]] = []
    all_ranks: list[list[int]] = []
    all_texts: list[list[str]] = []

    for case in cases:
        cands = case["cands"]
        texts = [c["text"] for c in cands]
        coarse = [c["score"] for c in cands]
        ranks = [c["rank"] for c in cands]
        nn_sc, _, _ = sim.score_candidates_trie(vocab, texts)
        all_texts.append(texts)
        all_coarse.append(coarse)
        all_nn_scores.append(nn_sc)
        all_ranks.append(ranks)

    elapsed = time.perf_counter() - t0
    base_texts = [
        all_texts[i][rerank_eval._pick_candidate_idx(all_coarse[i], all_nn_scores[i], all_ranks[i], 0.0)]
        for i in range(len(cases))
    ]

    picks_by_w: dict[float, list[str]] = {}
    hits_by_w: dict[float, list[int]] = {}
    eds_by_w: dict[float, list[int]] = {}
    best_row: tuple[int, float, float] | None = None
    best_w = 0.0

    for w in weights:
        picked: list[str] = []
        hits: list[int] = []
        eds: list[int] = []
        for i, case in enumerate(cases):
            idx = rerank_eval._pick_candidate_idx(all_coarse[i], all_nn_scores[i], all_ranks[i], w)
            txt = all_texts[i][idx]
            picked.append(txt)
            exp = case["expected"]
            hits.append(int(txt == exp))
            eds.append(rerank_eval.char_edit_distance(txt, exp))
        picks_by_w[w] = picked
        hits_by_w[w] = hits
        eds_by_w[w] = eds
        key = (sum(hits), -float(sum(eds)), -w)
        if best_row is None or key > best_row:
            best_row = key
            best_w = w

    # 5-fold OOF
    oof_texts = [""] * len(cases)
    fold_ws: list[float] = []
    for fold in range(5):
        train_idx = [i for i in range(len(cases)) if i % 5 != fold]
        test_idx = [i for i in range(len(cases)) if i % 5 == fold]
        fw = max(
            weights,
            key=lambda w: (sum(hits_by_w[w][i] for i in train_idx), -sum(eds_by_w[w][i] for i in train_idx), -w),
        )
        fold_ws.append(fw)
        for i in test_idx:
            oof_texts[i] = picks_by_w[fw][i]

    oof_sum = rerank_eval._summarize_picks(cases, base_texts, oof_texts)
    full_sum = rerank_eval._summarize_picks(cases, base_texts, picks_by_w[best_w])
    fixed_picked = picks_by_w[fixed_w] if fixed_w in picks_by_w else [
        all_texts[i][rerank_eval._pick_candidate_idx(all_coarse[i], all_nn_scores[i], all_ranks[i], fixed_w)]
        for i in range(len(cases))
    ]
    fixed_hits = [t == c["expected"] for t, c in zip(fixed_picked, cases)]
    fixed_pct = sum(fixed_hits) * 100.0 / len(cases)

    mc_vs_fp32 = None
    b_cnt = c_cnt = 0
    if fp32_hits_fixed_w is not None:
        b_cnt = sum(1 for h1, h2 in zip(fp32_hits_fixed_w, fixed_hits) if (not h1) and h2)
        c_cnt = sum(1 for h1, h2 in zip(fp32_hits_fixed_w, fixed_hits) if h1 and (not h2))
        mc_vs_fp32 = eval_diff.mcnemar_test(b_cnt, c_cnt)["p_exact"]

    return {
        "n": len(cases),
        "base_top1_pct": round(oof_sum["base_top1_pct"], 3),
        "oof_top1_pct": round(oof_sum["nn_top1_pct"], 3),
        "oof_hits": oof_sum["nn_hits"],
        "full_best_top1_pct": round(full_sum["nn_top1_pct"], 3),
        "best_w": best_w,
        "fold_ws": fold_ws,
        "fixed_w": fixed_w,
        "fixed_w_top1_pct": round(fixed_pct, 3),
        "fixed_w_hits": sum(fixed_hits),
        "fixed_w_vs_fp32_b": b_cnt,
        "fixed_w_vs_fp32_c": c_cnt,
        "fixed_w_vs_fp32_mcnemar_p": mc_vs_fp32,
        "oof_1_cer_pct": round(oof_sum["nn_1_cer_pct"], 3),
        "elapsed_s": round(elapsed, 2),
        "_fixed_hits": fixed_hits,
    }


def eval_golden_drift(
    fp32_model: torch.nn.Module,
    sim: FixedPointTransformerSim,
    vocab: CharVocab,
) -> dict[str, float]:
    g_fp32 = export_tsnl.compute_golden_outputs(fp32_model, vocab)
    seq_diffs: list[float] = []
    trie_diffs: list[float] = []
    for rec in g_fp32["sequences"]:
        sc_f, _, _ = sim.score_candidates_trie(vocab, [rec["text"]], context_prefix=rec["context"])
        seq_diffs.append(abs(sc_f[0] - rec["total_logprob"]))
    for b in g_fp32["trie_batches"]:
        sc_f, _, _ = sim.score_candidates_trie(vocab, b["candidates"], context_prefix=b["context"])
        for a, exp in zip(sc_f, b["scores"]):
            trie_diffs.append(abs(a - exp))
    return {
        "seq_total_rmse": round(math.sqrt(sum(d * d for d in seq_diffs) / len(seq_diffs)), 5),
        "seq_total_max_abs_diff": round(max(seq_diffs), 5),
        "trie_max_abs_diff": round(max(trie_diffs), 5),
    }


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="B-0 纯整数定点 Transformer 模拟器与误差归因")
    parser.add_argument("--checkpoint", type=Path, required=True)
    parser.add_argument("--vocab", type=Path, required=True)
    parser.add_argument("--nbest-b500", type=Path, required=True)
    parser.add_argument("--nbest-dev2000", type=Path, default=None)
    parser.add_argument("--top-n", type=int, default=16)
    parser.add_argument("--fixed-w", type=float, default=1.2)
    parser.add_argument("--skip-ablation", action="store_true")
    parser.add_argument("--out-json", type=Path, default=None)
    args = parser.parse_args()

    run_bit_exact_self_test()

    vocab = CharVocab.load(args.vocab)
    ckpt = torch.load(args.checkpoint, map_location="cpu", weights_only=False)
    fp32_model = models.build_model(ckpt["config"])
    fp32_model.load_state_dict(ckpt["model_state_dict"], strict=True)
    fp32_model.eval()

    cases_b500 = rerank_eval.load_nbest_cases(args.nbest_b500, top_n=args.top_n)

    # 1. FP32 精确基线（用模拟器全 False 模式 + 与 PyTorch 核对）
    fp32_cfg = SimConfig(
        emb_lookup=False,
        emb_out=False,
        qkv=False,
        proj=False,
        fc_in=False,
        fc_out=False,
        ln=False,
        gelu=False,
        softmax=False,
        logsumexp=False,
        logprob_q10=False,
    )
    sim_fp32 = FixedPointTransformerSim(ckpt, fp32_cfg)
    drift_fp32 = eval_golden_drift(fp32_model, sim_fp32, vocab)
    print(f"[FP32 sanity vs PyTorch] {drift_fp32}", flush=True)
    assert drift_fp32["seq_total_max_abs_diff"] < 1e-4, f"FP32 模拟器与 PyTorch 不一致: {drift_fp32}"

    res_fp32_b500 = evaluate_sim_on_nbest(sim_fp32, vocab, cases_b500, fixed_w=args.fixed_w)
    fp32_hits_b500 = res_fp32_b500.pop("_fixed_hits")
    print(f"[FP32 b500] {res_fp32_b500}", flush=True)

    # 2. 两套全定点方案对比：per-token 动态 INT8 vs per-group-32 动态 INT8
    configs_main: list[tuple[str, SimConfig]] = [
        ("full_fixed_w8g32_a8token", SimConfig(act_granularity="per_token")),
        ("full_fixed_w8g32_a8g32", SimConfig(act_granularity="per_group32")),
    ]
    main_results: dict[str, Any] = {"fp32_b500": res_fp32_b500}
    for name, scfg in configs_main:
        sim = FixedPointTransformerSim(ckpt, scfg)
        drift = eval_golden_drift(fp32_model, sim, vocab)
        r = evaluate_sim_on_nbest(sim, vocab, cases_b500, fp32_hits_fixed_w=fp32_hits_b500, fixed_w=args.fixed_w)
        r.pop("_fixed_hits")
        r["oof_delta_pp"] = round(r["oof_top1_pct"] - res_fp32_b500["oof_top1_pct"], 3)
        r["fixed_w_delta_pp"] = round(r["fixed_w_top1_pct"] - res_fp32_b500["fixed_w_top1_pct"], 3)
        r["golden_drift"] = drift
        main_results[name + "_b500"] = r
        print(f"[{name} b500] {r}", flush=True)

    # 3. 逐层误差归因表（在 b500 上：单层开启定点 Leave-One-Fixed + 静态激活/per-row/tanh-GELU 对比）
    ablation_layers = [
        "emb_lookup",
        "emb_out",
        "qkv",
        "proj",
        "fc_in",
        "fc_out",
        "ln",
        "gelu",
        "softmax",
        "logsumexp",
        "logprob_q10",
    ]
    linear_layers = ["emb_out", "qkv", "proj", "fc_in", "fc_out"]
    attribution: dict[str, Any] = {}
    if not args.skip_ablation:
        for gran, layer_subset in (("per_group32", ablation_layers), ("per_token", linear_layers)):
            attr_gran: dict[str, Any] = {}
            for layer in layer_subset:
                kw = {f: False for f in ablation_layers}
                kw[layer] = True
                scfg = SimConfig(**kw, act_granularity=gran)  # type: ignore[arg-type]
                sim = FixedPointTransformerSim(ckpt, scfg)
                drift = eval_golden_drift(fp32_model, sim, vocab)
                r = evaluate_sim_on_nbest(sim, vocab, cases_b500, fp32_hits_fixed_w=fp32_hits_b500, fixed_w=args.fixed_w)
                r.pop("_fixed_hits")
                entry = {
                    "oof_top1_pct": r["oof_top1_pct"],
                    "oof_delta_pp": round(r["oof_top1_pct"] - res_fp32_b500["oof_top1_pct"], 3),
                    "fixed_w_top1_pct": r["fixed_w_top1_pct"],
                    "fixed_w_delta_pp": round(r["fixed_w_top1_pct"] - res_fp32_b500["fixed_w_top1_pct"], 3),
                    "b": r["fixed_w_vs_fp32_b"],
                    "c": r["fixed_w_vs_fp32_c"],
                    "golden_seq_rmse": drift["seq_total_rmse"],
                    "golden_seq_max": drift["seq_total_max_abs_diff"],
                }
                attr_gran[layer] = entry
                print(f"[ATTR {gran:11s} | {layer:11s}] {entry}", flush=True)
            attribution[gran] = attr_gran

        extra: dict[str, Any] = {}
        for label, scfg in [
            ("full_fixed_w8row_a8g32", SimConfig(act_granularity="per_group32", weight_per_row=True)),
            ("full_fixed_w8g32_embg16_a8g32", SimConfig(act_granularity="per_group32", emb_group_size=16)),
            ("full_fixed_w8g32_a8g32_tanh_gelu", SimConfig(act_granularity="per_group32", use_tanh_gelu=True)),
        ]:
            sim = FixedPointTransformerSim(ckpt, scfg)
            drift = eval_golden_drift(fp32_model, sim, vocab)
            r = evaluate_sim_on_nbest(sim, vocab, cases_b500, fp32_hits_fixed_w=fp32_hits_b500, fixed_w=args.fixed_w)
            r.pop("_fixed_hits")
            r["oof_delta_pp"] = round(r["oof_top1_pct"] - res_fp32_b500["oof_top1_pct"], 3)
            r["fixed_w_delta_pp"] = round(r["fixed_w_top1_pct"] - res_fp32_b500["fixed_w_top1_pct"], 3)
            r["golden_drift"] = drift
            extra[label] = r
            print(f"[EXTRA {label}] {r}", flush=True)
        attribution["extra"] = extra

    # 4. dev2000 验证（FP32 vs 最优全定点方案）
    dev2000_results: dict[str, Any] = {}
    if args.nbest_dev2000 is not None and args.nbest_dev2000.exists():
        cases_dev = rerank_eval.load_nbest_cases(args.nbest_dev2000, top_n=args.top_n)
        res_fp32_dev = evaluate_sim_on_nbest(sim_fp32, vocab, cases_dev, fixed_w=args.fixed_w)
        fp32_hits_dev = res_fp32_dev.pop("_fixed_hits")
        dev2000_results["fp32"] = res_fp32_dev
        print(f"[FP32 dev2000] {res_fp32_dev}", flush=True)
        for name, scfg in configs_main:
            sim = FixedPointTransformerSim(ckpt, scfg)
            r = evaluate_sim_on_nbest(sim, vocab, cases_dev, fp32_hits_fixed_w=fp32_hits_dev, fixed_w=args.fixed_w)
            r.pop("_fixed_hits")
            r["oof_delta_pp"] = round(r["oof_top1_pct"] - res_fp32_dev["oof_top1_pct"], 3)
            r["fixed_w_delta_pp"] = round(r["fixed_w_top1_pct"] - res_fp32_dev["fixed_w_top1_pct"], 3)
            dev2000_results[name] = r
            print(f"[{name} dev2000] {r}", flush=True)

    full_report = {
        "b500": main_results,
        "attribution_b500": attribution,
        "dev2000": dev2000_results,
    }
    if args.out_json is not None:
        args.out_json.parent.mkdir(parents=True, exist_ok=True)
        args.out_json.write_text(json.dumps(full_report, ensure_ascii=False, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
