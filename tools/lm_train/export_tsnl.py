"""TSNL0001 零拷贝神经 LM 容器导出、Weight-only INT8 量化验收与黄金测试包生成器（G3-2）。

对齐规范：
- LM-HANDBOOK-2026-11-29.md §6.2（TSNL0001 段式容器）、§6.3（Weight-only INT8 量化与 ≤0.2pp 验收）、§6.4（跨端黄金测试包）
- engine/src/dictionary/mapped.rs（32B 容器头 + 24B 段目录项 + 64B 对齐段载荷）
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import struct
import sys
import time
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn.functional as F

sys.path.insert(0, str(Path(__file__).resolve().parent))

import eval_diff
import models
import rerank_eval
from vocab import BOS_ID, CharVocab, compute_vocab_sha256

# 对齐 engine/src/dictionary/mapped.rs
TSNL_MAGIC = b"TSNL0001"
TSNL_VERSION = 1
CONTAINER_HEADER_LEN = 32
SECTION_DIR_LEN = 24

SEC_NL_META = 40
SEC_NL_VOCAB = 41
SEC_NL_WEIGHTS = 42

ARCH_TRANSFORMER = 1
ARCH_GRU = 2

QUANT_FP32 = 0
QUANT_INT8_PER_ROW_SYM = 1
QUANT_HYBRID_FP16_I8G32 = 2  # emb.weight=FP16 + 骨干 2D 权重=group-32 对称 INT8（G3-2 实测最优：5.47 MB 且零退化）
QUANT_INT8_G32_SYM = 3       # 全部 2D 权重（除 pos_emb）=group-32 对称 INT8
QUANT_W8A8_G32_FIXED = 4     # S1-2 全链路零浮点定点 W8A8：全部 2D 权重 group-32 对称 INT8 + 运行时组 32 动态 INT8 激活

DTYPE_F32 = 0
DTYPE_I8_PER_ROW_SYM = 1
DTYPE_F16 = 2
DTYPE_I8_G32_SYM = 3

GROUP_SIZE_G32 = 32

META_LEN = 128
TENSOR_DESC_LEN = 64


def tensor_target_dtype(name: str, arr: np.ndarray, quant_scheme: int) -> int:
    """按量化方案决定每个张量的存储 dtype（pos_emb / out_bias / LayerNorm / bias 始终保持 FP32）。"""
    if quant_scheme == QUANT_FP32 or arr.ndim != 2 or name == "pos_emb.weight":
        return DTYPE_F32
    if quant_scheme == QUANT_INT8_PER_ROW_SYM:
        return DTYPE_I8_PER_ROW_SYM
    if quant_scheme == QUANT_HYBRID_FP16_I8G32:
        if name == "emb.weight":
            return DTYPE_F16
        return DTYPE_I8_G32_SYM if (arr.shape[1] % GROUP_SIZE_G32 == 0) else DTYPE_I8_PER_ROW_SYM
    if quant_scheme in (QUANT_INT8_G32_SYM, QUANT_W8A8_G32_FIXED):
        return DTYPE_I8_G32_SYM if (arr.shape[1] % GROUP_SIZE_G32 == 0) else DTYPE_I8_PER_ROW_SYM
    raise ValueError(f"未知 quant_scheme={quant_scheme}")


def align64(n: int) -> int:
    return (n + 63) & ~63


def quantize_per_row_int8(w: np.ndarray) -> tuple[np.ndarray, np.ndarray, dict[str, float]]:
    """按行（输出通道）对称 INT8 量化至 [-127, +127]，返回 (q_i8, scales_f32, 误差统计)。"""
    wf = np.asarray(w, dtype=np.float32)
    if wf.ndim != 2:
        raise ValueError(f"per-row INT8 仅支持 2D 张量，实得 shape={wf.shape}")
    max_abs = np.max(np.abs(wf), axis=1)  # [rows]
    scales = np.where(max_abs > 0.0, max_abs / 127.0, 0.0).astype(np.float32)
    inv = np.divide(1.0, scales, out=np.zeros_like(scales), where=scales > 0.0).astype(np.float32)
    q = np.clip(np.rint(wf * inv[:, None]), -127.0, 127.0).astype(np.int8)
    recon = q.astype(np.float32) * scales[:, None]
    diff = wf - recon
    stats = {
        "rmse": float(np.sqrt(np.mean(diff * diff))),
        "max_abs_err": float(np.max(np.abs(diff))) if diff.size else 0.0,
    }
    return q, scales, stats


def quantize_group32_int8(w: np.ndarray, group_size: int = GROUP_SIZE_G32) -> tuple[np.ndarray, np.ndarray, dict[str, float]]:
    """按 32 维分组对称 INT8 量化至 [-127, +127]，返回 (q_i8 [rows, cols], scales_f32 [rows, cols/32], 误差统计)。"""
    wf = np.asarray(w, dtype=np.float32)
    if wf.ndim != 2 or wf.shape[1] % group_size != 0:
        raise ValueError(f"group-{group_size} INT8 要求 2D 且列数整除 {group_size}，实得 shape={wf.shape}")
    rows, cols = wf.shape
    ng = cols // group_size
    wg = wf.reshape(rows, ng, group_size)
    max_abs = np.max(np.abs(wg), axis=2)  # [rows, ng]
    scales = np.where(max_abs > 0.0, max_abs / 127.0, 0.0).astype(np.float32)
    inv = np.divide(1.0, scales, out=np.zeros_like(scales), where=scales > 0.0).astype(np.float32)
    q = np.clip(np.rint(wg * inv[:, :, None]), -127.0, 127.0).astype(np.int8).reshape(rows, cols)
    recon = (q.reshape(rows, ng, group_size).astype(np.float32) * scales[:, :, None]).reshape(rows, cols)
    diff = wf - recon
    stats = {
        "rmse": float(np.sqrt(np.mean(diff * diff))),
        "max_abs_err": float(np.max(np.abs(diff))) if diff.size else 0.0,
    }
    return q, scales, stats


def quantize_fp16(w: np.ndarray) -> tuple[np.ndarray, dict[str, float]]:
    """转换至 IEEE-754 float16 并返回重构误差统计。"""
    wf = np.asarray(w, dtype=np.float32)
    h = wf.astype("<f2")
    recon = h.astype(np.float32)
    diff = wf - recon
    stats = {
        "rmse": float(np.sqrt(np.mean(diff * diff))),
        "max_abs_err": float(np.max(np.abs(diff))) if diff.size else 0.0,
    }
    return h, stats


def _encode_commit_20(git_commit: str) -> bytes:
    s = (git_commit or "").strip()
    if len(s) == 40:
        try:
            return bytes.fromhex(s)
        except ValueError:
            pass
    raw = s.encode("utf-8", errors="ignore")[:20]
    return raw.ljust(20, b"\x00")


def _build_container_64(magic: bytes, version: int, sections: list[tuple[int, bytes]]) -> bytes:
    """写出兼容 mapped::ContainerView::parse_with_header 且段偏移 64 字节对齐的零拷贝容器。"""
    if len(magic) != 8:
        raise ValueError(f"magic 必须为 8 字节，实得 {magic!r}")
    dir_end = CONTAINER_HEADER_LEN + len(sections) * SECTION_DIR_LEN
    cursor = align64(dir_end)
    offsets: list[int] = []
    for _, data in sections:
        cursor = align64(cursor)
        offsets.append(cursor)
        cursor += len(data)
    total = align64(cursor)

    buf = bytearray(total)
    struct.pack_into("<8sIIQQ", buf, 0, magic, version, len(sections), 0, 0)
    for idx, ((kind, data), off) in enumerate(zip(sections, offsets)):
        p = CONTAINER_HEADER_LEN + idx * SECTION_DIR_LEN
        struct.pack_into("<IIQQ", buf, p, kind, 0, off, len(data))
        buf[off : off + len(data)] = data
    return bytes(buf)


def _encode_vocab_section(vocab: CharVocab) -> bytes:
    tokens = vocab.id_to_char
    pool = bytearray()
    offsets: list[int] = [0]
    for tok in tokens:
        pool.extend(tok.encode("utf-8"))
        offsets.append(len(pool))
    header = struct.pack("<II", len(tokens), 0)
    off_bytes = struct.pack(f"<{len(offsets)}I", *offsets)
    return header + off_bytes + bytes(pool)


def _decode_vocab_section(sec: bytes) -> CharVocab:
    if len(sec) < 8:
        raise ValueError("VOCAB 段过短")
    vocab_size, _ = struct.unpack_from("<II", sec, 0)
    off_end = 8 + (vocab_size + 1) * 4
    if off_end > len(sec):
        raise ValueError("VOCAB 偏移表越界")
    offsets = struct.unpack_from(f"<{vocab_size + 1}I", sec, 8)
    pool = sec[off_end:]
    if offsets[-1] > len(pool):
        raise ValueError("VOCAB 字符池越界")
    tokens = [pool[offsets[i] : offsets[i + 1]].decode("utf-8") for i in range(vocab_size)]
    return CharVocab(tokens)


def export_tsnl(
    ckpt: dict[str, Any],
    vocab: CharVocab,
    out_path: Path,
    *,
    quant_mode: str = "int8",
    default_w_nn: float = 3.0,
    ln_eps: float = 1e-5,
) -> dict[str, Any]:
    """将 PyTorch checkpoint 量化并打包为 64B 对齐的 TSNL0001 零拷贝容器。"""
    cfg = ckpt["config"]
    arch_str = str(cfg["arch"]).lower()
    if arch_str in ("tf", "transformer"):
        arch_id = ARCH_TRANSFORMER
    elif arch_str == "gru":
        arch_id = ARCH_GRU
    else:
        raise ValueError(f"不支持的导出架构: {arch_str!r}")

    quant_map = {
        "fp32": QUANT_FP32,
        "int8": QUANT_INT8_PER_ROW_SYM,
        "hybrid": QUANT_HYBRID_FP16_I8G32,
        "int8_g32": QUANT_INT8_G32_SYM,
        "w8a8": QUANT_W8A8_G32_FIXED,
    }
    if quant_mode not in quant_map:
        raise ValueError(f"不支持的量化模式: {quant_mode!r}（支持 {', '.join(quant_map)}）")
    quant_scheme = quant_map[quant_mode]

    ckpt_vsha = ckpt.get("vocab_sha256")
    if ckpt_vsha and ckpt_vsha != vocab.vocab_sha256:
        raise ValueError(f"checkpoint vocab_sha256={ckpt_vsha} 与词表 {vocab.vocab_sha256} 不一致")
    if int(cfg["vocab_size"]) != vocab.vocab_size:
        raise ValueError(f"config vocab_size={cfg['vocab_size']} 与词表大小 {vocab.vocab_size} 不一致")

    sd: dict[str, torch.Tensor] = ckpt["model_state_dict"]
    # 确定性张量顺序：先固定排序所有 key，确保跨平台导出字节一致
    tensor_names = sorted(sd.keys())

    # 准备 Sec 42 [WEIGHTS]
    dir_size = 8 + len(tensor_names) * TENSOR_DESC_LEN
    cursor = align64(dir_size)
    descs: list[bytes] = []
    blobs: list[tuple[int, bytes]] = []
    tensor_stats: list[dict[str, Any]] = []

    for name in tensor_names:
        name_b = name.encode("ascii")
        if len(name_b) > 32:
            raise ValueError(f"张量名超过 32 字节上限: {name!r}")
        arr = sd[name].detach().cpu().float().contiguous().numpy()
        if arr.ndim == 1:
            rows, cols = int(arr.shape[0]), 1
        elif arr.ndim == 2:
            rows, cols = int(arr.shape[0]), int(arr.shape[1])
        else:
            raise ValueError(f"不支持 >=3D 张量导出: {name} shape={arr.shape}")

        dtype_code = tensor_target_dtype(name, arr, quant_scheme)
        if dtype_code == DTYPE_I8_PER_ROW_SYM:
            q, scales, q_err = quantize_per_row_int8(arr)
            data_bytes = q.tobytes(order="C")
            scale_bytes = scales.astype("<f4", copy=False).tobytes(order="C")
            data_off = align64(cursor)
            cursor = data_off + len(data_bytes)
            scale_off = align64(cursor)
            cursor = scale_off + len(scale_bytes)
            blobs.append((data_off, data_bytes))
            blobs.append((scale_off, scale_bytes))
            dtype_label = "int8_per_row"
        elif dtype_code == DTYPE_I8_G32_SYM:
            q, scales, q_err = quantize_group32_int8(arr, GROUP_SIZE_G32)
            data_bytes = q.tobytes(order="C")
            scale_bytes = scales.astype("<f4", copy=False).tobytes(order="C")
            data_off = align64(cursor)
            cursor = data_off + len(data_bytes)
            scale_off = align64(cursor)
            cursor = scale_off + len(scale_bytes)
            blobs.append((data_off, data_bytes))
            blobs.append((scale_off, scale_bytes))
            dtype_label = "int8_g32"
        elif dtype_code == DTYPE_F16:
            h16, q_err = quantize_fp16(arr)
            data_bytes = h16.tobytes(order="C")
            scale_bytes = b""
            data_off = align64(cursor)
            cursor = data_off + len(data_bytes)
            scale_off = 0
            blobs.append((data_off, data_bytes))
            dtype_label = "f16"
        else:
            data_bytes = arr.astype("<f4", copy=False).tobytes(order="C")
            scale_bytes = b""
            data_off = align64(cursor)
            cursor = data_off + len(data_bytes)
            scale_off = 0
            blobs.append((data_off, data_bytes))
            q_err = {"rmse": 0.0, "max_abs_err": 0.0}
            dtype_label = "f32"

        tensor_stats.append(
            {
                "name": name,
                "shape": [rows, cols] if arr.ndim == 2 else [rows],
                "dtype": dtype_label,
                "bytes": len(data_bytes) + len(scale_bytes),
                "rmse": round(q_err["rmse"], 6),
                "max_abs_err": round(q_err["max_abs_err"], 6),
            }
        )

        desc = struct.pack(
            "<I32sIIIIIII",
            len(name_b),
            name_b.ljust(32, b"\x00"),
            dtype_code,
            rows,
            cols,
            data_off,
            len(data_bytes),
            scale_off,
            len(scale_bytes),
        )
        assert len(desc) == TENSOR_DESC_LEN
        descs.append(desc)

    sec_weights = bytearray(align64(cursor))
    struct.pack_into("<II", sec_weights, 0, len(tensor_names), 0)
    for idx, d in enumerate(descs):
        p = 8 + idx * TENSOR_DESC_LEN
        sec_weights[p : p + TENSOR_DESC_LEN] = d
    for off, data in blobs:
        sec_weights[off : off + len(data)] = data

    # 准备 Sec 40 [META]（固定 128 字节）
    vocab_sha_bytes = bytes.fromhex(vocab.vocab_sha256)
    commit_20 = _encode_commit_20(str(ckpt.get("git_commit", "")))
    w_nn_bits = struct.unpack("<I", struct.pack("<f", float(default_w_nn)))[0]
    eps_bits = struct.unpack("<I", struct.pack("<f", float(ln_eps)))[0]
    sec_meta = struct.pack(
        "<IIIIIIIIII32s20sQII20s",
        arch_id,
        int(cfg["d_model"]),
        int(cfg["num_layers"]),
        int(cfg.get("n_heads", 0)),
        int(cfg.get("max_len", 64)),
        int(vocab.vocab_size),
        quant_scheme,
        len(tensor_names),
        w_nn_bits,
        0,  # flags: bit0=0 表示精确 erf GELU（PyTorch F.gelu 默认）
        vocab_sha_bytes,
        commit_20,
        int(ckpt.get("tokens_seen", 0)),
        int(ckpt.get("step", 0)),
        eps_bits,
        b"\x00" * 20,
    )
    assert len(sec_meta) == META_LEN

    sec_vocab = _encode_vocab_section(vocab)
    container_bytes = _build_container_64(
        TSNL_MAGIC,
        TSNL_VERSION,
        [
            (SEC_NL_META, sec_meta),
            (SEC_NL_VOCAB, sec_vocab),
            (SEC_NL_WEIGHTS, bytes(sec_weights)),
        ],
    )

    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(container_bytes)
    sha256_hex = hashlib.sha256(container_bytes).hexdigest()

    return {
        "out_file": out_path.name,
        "bytes": len(container_bytes),
        "mb": round(len(container_bytes) / (1024 * 1024), 3),
        "sha256": sha256_hex,
        "quant_mode": quant_mode,
        "config": cfg,
        "vocab_sha256": vocab.vocab_sha256,
        "section_bytes": {
            "meta": len(sec_meta),
            "vocab": len(sec_vocab),
            "weights": len(sec_weights),
        },
        "tensors": tensor_stats,
    }


def read_tsnl(path: Path) -> tuple[dict[str, Any], CharVocab, dict[str, torch.Tensor]]:
    """严格解析并校验 TSNL0001 容器，返回 (meta, vocab, 反量化后的 FP32 state_dict)。"""
    raw = Path(path).read_bytes()
    if len(raw) < CONTAINER_HEADER_LEN or raw[:8] != TSNL_MAGIC:
        raise ValueError(f"非法 TSNL 魔数: {raw[:8]!r}")
    version, sec_count, _flags, _res = struct.unpack_from("<IIQQ", raw, 8)
    if version != TSNL_VERSION:
        raise ValueError(f"不支持的 TSNL 版本: {version}")
    dir_end = CONTAINER_HEADER_LEN + sec_count * SECTION_DIR_LEN
    if dir_end > len(raw):
        raise ValueError("段目录越界")

    sections: dict[int, bytes] = {}
    for i in range(sec_count):
        p = CONTAINER_HEADER_LEN + i * SECTION_DIR_LEN
        kind, _r, off, length = struct.unpack_from("<IIQQ", raw, p)
        if off < dir_end or off + length > len(raw):
            raise ValueError(f"段 kind={kind} 越界: off={off}, len={length}")
        if off % 64 != 0:
            raise ValueError(f"段 kind={kind} 未 64 字节对齐: off={off}")
        sections[kind] = raw[off : off + length]

    for req in (SEC_NL_META, SEC_NL_VOCAB, SEC_NL_WEIGHTS):
        if req not in sections:
            raise ValueError(f"容器缺少必需段 kind={req}")

    sec_meta = sections[SEC_NL_META]
    if len(sec_meta) != META_LEN:
        raise ValueError(f"META 段长度异常: {len(sec_meta)} != {META_LEN}")
    (
        arch_id,
        d_model,
        n_layers,
        n_heads,
        max_seq_len,
        vocab_size,
        quant_scheme,
        tensor_count,
        w_nn_bits,
        flags,
        vocab_sha_bytes,
        commit_20,
        train_tokens,
        train_step,
        ln_eps_bits,
        _pad,
    ) = struct.unpack("<IIIIIIIIII32s20sQII20s", sec_meta)

    vocab = _decode_vocab_section(sections[SEC_NL_VOCAB])
    if vocab.vocab_size != vocab_size:
        raise ValueError(f"VOCAB 大小不一致: meta={vocab_size}, vocab={vocab.vocab_size}")
    expected_vsha = vocab_sha_bytes.hex()
    actual_vsha = compute_vocab_sha256(vocab.id_to_char)
    if actual_vsha != expected_vsha:
        raise ValueError(f"VOCAB SHA256 校验失败: meta={expected_vsha}, actual={actual_vsha}")

    sec_w = sections[SEC_NL_WEIGHTS]
    if len(sec_w) < 8:
        raise ValueError("WEIGHTS 段过短")
    w_count, _ = struct.unpack_from("<II", sec_w, 0)
    if w_count != tensor_count:
        raise ValueError(f"张量数不一致: meta={tensor_count}, weights={w_count}")
    w_dir_end = 8 + w_count * TENSOR_DESC_LEN
    if w_dir_end > len(sec_w):
        raise ValueError("WEIGHTS 张量目录越界")

    state_dict: dict[str, torch.Tensor] = {}
    for idx in range(w_count):
        p = 8 + idx * TENSOR_DESC_LEN
        name_len, name_raw, dtype_code, rows, cols, data_off, data_bytes, scale_off, scale_bytes = (
            struct.unpack_from("<I32sIIIIIII", sec_w, p)
        )
        name = name_raw[:name_len].decode("ascii")
        if data_off < w_dir_end or data_off + data_bytes > len(sec_w) or data_off % 64 != 0:
            raise ValueError(f"张量 {name} 数据区越界或未 64B 对齐")
        if dtype_code == DTYPE_F32:
            expected_bytes = rows * cols * 4
            if data_bytes != expected_bytes:
                raise ValueError(f"张量 {name} f32 字节数不符: {data_bytes} != {expected_bytes}")
            arr = np.frombuffer(sec_w, dtype="<f4", count=rows * cols, offset=data_off).copy()
            t = torch.from_numpy(arr.reshape((rows,) if cols == 1 else (rows, cols)))
        elif dtype_code == DTYPE_I8_PER_ROW_SYM:
            if data_bytes != rows * cols or scale_bytes != rows * 4:
                raise ValueError(f"张量 {name} i8/scale 字节数不符")
            if scale_off < w_dir_end or scale_off + scale_bytes > len(sec_w) or scale_off % 64 != 0:
                raise ValueError(f"张量 {name} scale 区越界或未 64B 对齐")
            q = np.frombuffer(sec_w, dtype=np.int8, count=rows * cols, offset=data_off).reshape(rows, cols)
            scales = np.frombuffer(sec_w, dtype="<f4", count=rows, offset=scale_off)
            recon = (q.astype(np.float32) * scales[:, None]).copy()
            t = torch.from_numpy(recon)
        elif dtype_code == DTYPE_F16:
            if data_bytes != rows * cols * 2:
                raise ValueError(f"张量 {name} f16 字节数不符: {data_bytes} != {rows * cols * 2}")
            arr = np.frombuffer(sec_w, dtype="<f2", count=rows * cols, offset=data_off).astype(np.float32).copy()
            t = torch.from_numpy(arr.reshape((rows,) if cols == 1 else (rows, cols)))
        elif dtype_code == DTYPE_I8_G32_SYM:
            if cols % GROUP_SIZE_G32 != 0:
                raise ValueError(f"张量 {name} cols={cols} 不整除 {GROUP_SIZE_G32}")
            ng = cols // GROUP_SIZE_G32
            if data_bytes != rows * cols or scale_bytes != rows * ng * 4:
                raise ValueError(f"张量 {name} i8_g32/scale 字节数不符")
            if scale_off < w_dir_end or scale_off + scale_bytes > len(sec_w) or scale_off % 64 != 0:
                raise ValueError(f"张量 {name} scale 区越界或未 64B 对齐")
            q = np.frombuffer(sec_w, dtype=np.int8, count=rows * cols, offset=data_off).reshape(rows, ng, GROUP_SIZE_G32)
            scales = np.frombuffer(sec_w, dtype="<f4", count=rows * ng, offset=scale_off).reshape(rows, ng)
            recon = (q.astype(np.float32) * scales[:, :, None]).reshape(rows, cols).copy()
            t = torch.from_numpy(recon)
        else:
            raise ValueError(f"张量 {name} 未知 dtype={dtype_code}")
        state_dict[name] = t

    arch_str = "tf" if arch_id == ARCH_TRANSFORMER else ("gru" if arch_id == ARCH_GRU else f"unknown({arch_id})")
    meta = {
        "arch": arch_str,
        "arch_id": arch_id,
        "d_model": d_model,
        "num_layers": n_layers,
        "n_heads": n_heads,
        "max_len": max_seq_len,
        "vocab_size": vocab_size,
        "quant_scheme": quant_scheme,
        "tensor_count": tensor_count,
        "default_w_nn": struct.unpack("<f", struct.pack("<I", w_nn_bits))[0],
        "flags": flags,
        "vocab_sha256": expected_vsha,
        "train_commit_hex": commit_20.hex(),
        "train_tokens": train_tokens,
        "train_step": train_step,
        "ln_eps": struct.unpack("<f", struct.pack("<I", ln_eps_bits))[0],
    }
    return meta, vocab, state_dict


def build_model_from_tsnl(path: Path) -> tuple[torch.nn.Module, CharVocab, dict[str, Any]]:
    meta, vocab, sd = read_tsnl(path)
    cfg = {
        "arch": meta["arch"],
        "vocab_size": meta["vocab_size"],
        "d_model": meta["d_model"],
        "num_layers": meta["num_layers"],
        "n_heads": meta["n_heads"],
        "max_len": meta["max_len"],
        "dropout": 0.0,
    }
    model = models.build_model(cfg)
    model.load_state_dict(sd, strict=True)
    model.eval()
    return model, vocab, meta


# 20 组无隐私、覆盖冷启动/带上下文/短长句/同音辨析/多词共享前缀的黄金测试样例（手册 §6.4）
GOLDEN_SEQUENCES: list[tuple[str, str, str]] = [
    ("G01", "", "今天天气真好"),
    ("G02", "", "明天上午去公司开会"),
    ("G03", "", "下午三点在大会议室讨论"),
    ("G04", "", "请你再仔细核对一遍数字"),
    ("G05", "", "杯子里的茶水已经凉了"),
    ("G06", "", "晚饭后一起去公园散步"),
    ("G07", "", "妹妹唱歌唱得非常动听"),
    ("G08", "", "同学们安静地坐在教室里"),
    ("G09", "", "这套测试用例能发现大多数回归"),
    ("G10", "", "服务端接口返回超时需要重试"),
    ("G11", "今天下班比较晚", "你先吃晚饭不用等我了"),
    ("G12", "天气预报说降温", "记得多穿一件厚外套"),
    ("G13", "会议纪要已发出", "请各位同事及时回复确认"),
    ("G14", "系统版本已更新", "请重启程序验证配置生效"),
    ("G15", "", "我们"),
    ("G16", "", "一"),
    ("G17", "", "中国农业银行"),
    ("G18", "", "图书馆里看书的人真多"),
    ("G19", "", "这本小说我看得停不下来"),
    ("G20", "刚收到快递通知", "楼下驿站晚上八点关门"),
]

GOLDEN_TRIE_BATCHES: list[dict[str, Any]] = [
    {
        "batch_id": "T01",
        "context": "",
        "candidates": [
            "杯子里的茶水已经凉了",
            "被子里的茶水已经凉了",
            "杯子里的差税已经凉了",
            "被子里的茶水已经亮了",
        ],
    },
    {
        "batch_id": "T02",
        "context": "今天下班比较晚",
        "candidates": [
            "你先吃晚饭不用等我了",
            "你先吃晚饭不用登我了",
            "你先吃玩饭不用等我了",
        ],
    },
    {
        "batch_id": "T03",
        "context": "",
        "candidates": [
            "下午三点在大会议室开会",
            "下午三点再大会议室开会",
            "下午三点在大会意识开会",
            "下午三点再大会意识开会",
        ],
    },
]


def compute_golden_outputs(
    model: torch.nn.Module,
    vocab: CharVocab,
    sequences: list[tuple[str, str, str]] = GOLDEN_SEQUENCES,
    trie_batches: list[dict[str, Any]] = GOLDEN_TRIE_BATCHES,
) -> dict[str, Any]:
    """用 PyTorch FP32 精确计算 20 组单序列逐字 logprob + logZ 与 3 组前缀 Trie 批量打分。"""
    model.eval()
    device = next(model.parameters()).device
    max_len = getattr(model, "max_len", 64)

    seq_records: list[dict[str, Any]] = []
    with torch.inference_mode(), torch.amp.autocast(device_type=device.type, enabled=False):
        for cid, ctx, text in sequences:
            ctx_ids = vocab.encode(ctx) if ctx else []
            cand_ids = vocab.encode(text)
            inp_seq = [BOS_ID] + ctx_ids + cand_ids[:-1]
            offset = len(ctx_ids)  # 指向预测 cand_ids[0] 的输入位置
            if len(inp_seq) > max_len:
                trim = len(inp_seq) - max_len
                inp_seq = inp_seq[trim:]
                offset -= trim

            x = torch.tensor([inp_seq], dtype=torch.long, device=device)
            logits = model(x)
            if isinstance(logits, tuple):
                logits = logits[0]
            logits_0 = logits[0]  # [seq_len, V]
            log_z = torch.logsumexp(logits_0, dim=-1)  # [seq_len]
            lp = logits_0 - log_z.unsqueeze(-1)

            step_lps: list[float] = []
            step_lzs: list[float] = []
            for t, tok in enumerate(cand_ids):
                pos = offset + t
                if pos >= 0:
                    step_lps.append(round(float(lp[pos, tok].item()), 7))
                    step_lzs.append(round(float(log_z[pos].item()), 7))
            seq_records.append(
                {
                    "id": cid,
                    "context": ctx,
                    "text": text,
                    "input_ids": inp_seq,
                    "target_ids": cand_ids,
                    "offset": offset,
                    "step_logprobs": step_lps,
                    "step_log_z": step_lzs,
                    "total_logprob": round(sum(step_lps), 7),
                }
            )

        batch_records: list[dict[str, Any]] = []
        for b in trie_batches:
            ctx = str(b["context"])
            cands = list(b["candidates"])
            scores_trie, m_nodes = rerank_eval.score_candidates_trie_with_stats(
                model, vocab, cands, context_prefix=ctx
            )
            scores_naive = rerank_eval.score_candidates_naive(
                model, vocab, cands, context_prefix=ctx
            )
            max_trie_diff = max(abs(a - b_) for a, b_ in zip(scores_trie, scores_naive))
            if max_trie_diff > 1e-4:
                raise RuntimeError(f"Trie 与 naive 黄金值偏差过大: {max_trie_diff}")
            batch_records.append(
                {
                    "batch_id": b["batch_id"],
                    "context": ctx,
                    "candidates": cands,
                    "trie_nodes": m_nodes,
                    "scores": [round(float(s), 7) for s in scores_trie],
                }
            )

    return {
        "schema_version": 1,
        "vocab_size": vocab.vocab_size,
        "vocab_sha256": vocab.vocab_sha256,
        "sequences": seq_records,
        "trie_batches": batch_records,
    }


def export_tiny_ci_fixture(out_dir: Path, seed: int = 20261130) -> dict[str, Any]:
    """生成 <50 KB 的小型确定性合成 TSNL0001（FP32 + INT8）与 20 组黄金向量，供 cargo test 零依赖跨端自检。"""
    out_dir.mkdir(parents=True, exist_ok=True)
    # 从 20 组黄金句与 3 组 Trie 批提取全部汉字构成紧凑封闭词表
    chars: list[str] = []
    seen = set()
    for _, ctx, txt in GOLDEN_SEQUENCES:
        for ch in ctx + txt:
            if ch not in seen:
                seen.add(ch)
                chars.append(ch)
    for b in GOLDEN_TRIE_BATCHES:
        for ch in str(b["context"]) + "".join(b["candidates"]):
            if ch not in seen:
                seen.add(ch)
                chars.append(ch)
    chars.sort(key=ord)
    vocab = CharVocab(["<pad>", "<bos>", "<eos>", "<unk>"] + chars)

    torch.manual_seed(seed)
    cfg = {
        "arch": "tf",
        "vocab_size": vocab.vocab_size,
        "d_model": 32,
        "num_layers": 2,
        "n_heads": 4,
        "max_len": 32,
        "dropout": 0.0,
    }
    model = models.build_model(cfg)
    # 赋予非零偏置与非默认 LayerNorm 权重，避免零初始化掩盖算子实现 Bug
    with torch.no_grad():
        model.out_bias.normal_(mean=0.0, std=0.3)
        model.ln_f.weight.uniform_(0.6, 1.4)
        model.ln_f.bias.normal_(mean=0.0, std=0.2)
        for blk in model.blocks:
            blk.ln1.weight.uniform_(0.6, 1.4)
            blk.ln1.bias.normal_(mean=0.0, std=0.2)
            blk.ln2.weight.uniform_(0.6, 1.4)
            blk.ln2.bias.normal_(mean=0.0, std=0.2)
            blk.attn.qkv.bias.normal_(mean=0.0, std=0.2)
            blk.attn.proj.bias.normal_(mean=0.0, std=0.2)
            blk.fc_in.bias.normal_(mean=0.0, std=0.2)
            blk.fc_out.bias.normal_(mean=0.0, std=0.2)
    model.eval()

    ckpt = {
        "config": cfg,
        "vocab_sha256": vocab.vocab_sha256,
        "git_commit": "0000000000000000000000000000000000000000",
        "tokens_seen": 12345,
        "step": 67,
        "model_state_dict": model.state_dict(),
    }

    fp32_bin = out_dir / "tiny_tf_fp32.tsnl"
    hybrid_bin = out_dir / "tiny_tf_hybrid.tsnl"
    w8a8_bin = out_dir / "tiny_tf_w8a8.tsnl"
    m_fp32 = export_tsnl(ckpt, vocab, fp32_bin, quant_mode="fp32", default_w_nn=3.0)
    m_hybrid = export_tsnl(ckpt, vocab, hybrid_bin, quant_mode="hybrid", default_w_nn=3.0)
    m_w8a8 = export_tsnl(ckpt, vocab, w8a8_bin, quant_mode="w8a8", default_w_nn=3.0)

    # 严格从落盘后的容器重新加载计算黄金值
    mod_fp32, voc_fp32, _ = build_model_from_tsnl(fp32_bin)
    mod_hybrid, voc_hybrid, _ = build_model_from_tsnl(hybrid_bin)
    golden_fp32 = compute_golden_outputs(mod_fp32, voc_fp32)
    golden_hybrid = compute_golden_outputs(mod_hybrid, voc_hybrid)

    golden_path = out_dir / "neural_lm_golden.json"
    bundle = {
        "schema_version": 1,
        "description": "合成小型 CharTransformer (d=32, L=2, H=4) 跨端数值一致性黄金测试包（无隐私文本，覆盖 FP32/FP16/INT8-g32）",
        "fp32_model": fp32_bin.name,
        "hybrid_model": hybrid_bin.name,
        "fp32_sha256": m_fp32["sha256"],
        "hybrid_sha256": m_hybrid["sha256"],
        "fp32_golden": golden_fp32,
        "hybrid_golden": golden_hybrid,
    }
    golden_path.write_text(json.dumps(bundle, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")

    # S1-2 B-2: 导出与 Rust `crates/rescore` 逐位对拍的全定点中间值与最终 LogProb 黄金 JSON
    import sim_fixed_point

    fixed_golden = sim_fixed_point.trace_w8a8_tsnl_golden(w8a8_bin, GOLDEN_SEQUENCES)
    fixed_golden["description"] = (
        "合成小型 CharTransformer (d=32, L=2, H=4) W8A8 全定点逐层中间值与最终 LogProb 黄金对拍锚点（N5）"
    )
    fixed_golden["w8a8_model"] = w8a8_bin.name
    fixed_golden["w8a8_sha256"] = m_w8a8["sha256"]
    fixed_golden_path = out_dir / "rescore_fixed_golden.json"
    fixed_golden_path.write_text(
        json.dumps(fixed_golden, ensure_ascii=False, separators=(",", ":")), encoding="utf-8"
    )

    total_kb = (
        fp32_bin.stat().st_size
        + hybrid_bin.stat().st_size
        + w8a8_bin.stat().st_size
        + golden_path.stat().st_size
        + fixed_golden_path.stat().st_size
    ) / 1024.0
    return {
        "out_dir": str(out_dir.name),
        "vocab_size": vocab.vocab_size,
        "fp32_bytes": fp32_bin.stat().st_size,
        "hybrid_bytes": hybrid_bin.stat().st_size,
        "w8a8_bytes": w8a8_bin.stat().st_size,
        "golden_bytes": golden_path.stat().st_size,
        "fixed_golden_bytes": fixed_golden_path.stat().st_size,
        "total_kb": round(total_kb, 2),
    }


def requantize_tsnl(
    in_path: Path,
    out_path: Path,
    *,
    quant_mode: str = "w8a8",
    default_w_nn: float | None = None,
) -> dict[str, Any]:
    """从已有 TSNL0001 容器反量化回 FP32 state_dict 后按目标方案重新量化导出（保留全部元信息）。"""
    meta, vocab, sd = read_tsnl(in_path)
    cfg = {
        "arch": meta["arch"],
        "vocab_size": meta["vocab_size"],
        "d_model": meta["d_model"],
        "num_layers": meta["num_layers"],
        "n_heads": meta["n_heads"],
        "max_len": meta["max_len"],
        "dropout": 0.0,
    }
    ckpt = {
        "config": cfg,
        "vocab_sha256": meta["vocab_sha256"],
        "git_commit": meta["train_commit_hex"],
        "tokens_seen": meta["train_tokens"],
        "step": meta["train_step"],
        "model_state_dict": sd,
    }
    w_nn = float(meta["default_w_nn"]) if default_w_nn is None else float(default_w_nn)
    return export_tsnl(
        ckpt,
        vocab,
        out_path,
        quant_mode=quant_mode,
        default_w_nn=w_nn,
        ln_eps=float(meta["ln_eps"]),
    )


def evaluate_quant_parity(
    fp32_model: torch.nn.Module,
    int8_model: torch.nn.Module,
    vocab: CharVocab,
    nbest_paths: list[Path],
    *,
    top_n: int = 16,
    fixed_w: float = 3.0,
    t0_perm_map: Path | None = None,
    t0_report: Path | None = None,
) -> dict[str, Any]:
    """在指定 nbest 候选池上对照 FP32 与 INT8（由 TSNL0001 容器回读），验收退化 <= 0.2pp（手册 §6.3）。"""
    # 1. 20 组黄金句对数似然数值漂移
    g_fp32 = compute_golden_outputs(fp32_model, vocab)
    g_int8 = compute_golden_outputs(int8_model, vocab)
    step_diffs = [
        abs(a - b)
        for s1, s2 in zip(g_fp32["sequences"], g_int8["sequences"])
        for a, b in zip(s1["step_logprobs"], s2["step_logprobs"])
    ]
    total_diffs = [
        abs(s1["total_logprob"] - s2["total_logprob"])
        for s1, s2 in zip(g_fp32["sequences"], g_int8["sequences"])
    ]

    pool_reports: dict[str, Any] = {}
    all_pass = True

    for np_path in nbest_paths:
        t0 = time.time()
        use_t0 = t0_perm_map if (t0_perm_map and t0_report) else None
        use_t0_rep = t0_report if (t0_perm_map and t0_report) else None
        r_fp32 = rerank_eval.evaluate_rerank(
            fp32_model, vocab, np_path, top_n=top_n, t0_perm_map_path=use_t0, t0_report_path=use_t0_rep
        )
        r_int8 = rerank_eval.evaluate_rerank(
            int8_model, vocab, np_path, top_n=top_n, t0_perm_map_path=use_t0, t0_report_path=use_t0_rep
        )

        # 同时计算固定融合权重 w=fixed_w 下的精确逐句配对对比（FP32 vs INT8）
        def _fixed_w_hits(model: torch.nn.Module) -> list[bool]:
            hits: list[bool] = []
            with np_path.open("r", encoding="utf-8") as f:
                for line in f:
                    if not line.strip():
                        continue
                    row = json.loads(line)
                    exp = row["expected"]
                    cands = (row.get("candidates") or [])[:top_n]
                    if not cands:
                        hits.append(False)
                        continue
                    texts = [c["text"] for c in cands]
                    nn_scores, _ = rerank_eval.score_candidates_trie_with_stats(model, vocab, texts)
                    best_i = max(range(len(cands)), key=lambda i: float(cands[i]["score"]) + fixed_w * nn_scores[i])
                    hits.append(texts[best_i] == exp)
            return hits

        hits_fp32 = _fixed_w_hits(fp32_model)
        hits_int8 = _fixed_w_hits(int8_model)
        b_cnt = sum(1 for h1, h2 in zip(hits_fp32, hits_int8) if (not h1) and h2)
        c_cnt = sum(1 for h1, h2 in zip(hits_fp32, hits_int8) if h1 and (not h2))
        mc_pair = eval_diff.mcnemar_test(b_cnt, c_cnt)
        n_cases = len(hits_fp32)
        fw_fp32_pct = sum(hits_fp32) * 100.0 / n_cases if n_cases else 0.0
        fw_int8_pct = sum(hits_int8) * 100.0 / n_cases if n_cases else 0.0
        fw_delta_pp = fw_int8_pct - fw_fp32_pct

        oof_fp32 = float(r_fp32["oof"]["nn_top1_pct"])
        oof_int8 = float(r_int8["oof"]["nn_top1_pct"])
        oof_delta_pp = oof_int8 - oof_fp32
        full_fp32 = float(r_fp32["full_best"]["nn_top1_pct"])
        full_int8 = float(r_int8["full_best"]["nn_top1_pct"])
        full_delta_pp = full_int8 - full_fp32

        gate_ok = (oof_delta_pp >= -0.20) and (fw_delta_pp >= -0.20)
        if not gate_ok:
            all_pass = False

        key = f"{np_path.parent.name}/{np_path.name}"
        pool_reports[key] = {
            "num_cases": n_cases,
            "base_top1_pct": round(float(r_fp32["oof"]["base_top1_pct"]), 3),
            "inpool_pct": round(float(r_fp32["oof"]["inpool_pct"]), 3),
            "fp32_oof_pct": round(oof_fp32, 3),
            "int8_oof_pct": round(oof_int8, 3),
            "oof_delta_pp": round(oof_delta_pp, 3),
            "fp32_full_best_pct": round(full_fp32, 3),
            "int8_full_best_pct": round(full_int8, 3),
            "full_best_delta_pp": round(full_delta_pp, 3),
            "fixed_w": fixed_w,
            "fp32_fixed_w_pct": round(fw_fp32_pct, 3),
            "int8_fixed_w_pct": round(fw_int8_pct, 3),
            "fixed_w_delta_pp": round(fw_delta_pp, 3),
            "fixed_w_int8_vs_fp32_b": b_cnt,
            "fixed_w_int8_vs_fp32_c": c_cnt,
            "fixed_w_mcnemar_p": mc_pair["p_exact"],
            "fp32_t0_150_oof_pct": (
                round(float(r_fp32["t0_subset"]["oof"]["nn_top1_pct"]), 3) if r_fp32.get("t0_subset") else None
            ),
            "int8_t0_150_oof_pct": (
                round(float(r_int8["t0_subset"]["oof"]["nn_top1_pct"]), 3) if r_int8.get("t0_subset") else None
            ),
            "fp32_groups": r_fp32["oof"]["groups"],
            "int8_groups": r_int8["oof"]["groups"],
            "gate_degradation_le_0_2pp": gate_ok,
            "elapsed_s": round(time.time() - t0, 2),
        }

    return {
        "golden_logprob_drift": {
            "step_max_abs_diff": round(max(step_diffs), 6) if step_diffs else 0.0,
            "step_rmse": round(math.sqrt(sum(d * d for d in step_diffs) / len(step_diffs)), 6) if step_diffs else 0.0,
            "seq_total_max_abs_diff": round(max(total_diffs), 6) if total_diffs else 0.0,
        },
        "pools": pool_reports,
        "all_pools_pass_0_2pp_gate": all_pass,
    }


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="TSNL0001 容器导出、INT8 量化验收与黄金测试包生成")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_exp = sub.add_parser("export", help="导出 PyTorch checkpoint 为 TSNL0001 并可选跑 INT8 精度验收与黄金向量")
    p_exp.add_argument("--checkpoint", type=Path, required=True, help="训练输出的 best.pt 路径")
    p_exp.add_argument("--vocab", type=Path, required=True, help="vocab.json 路径")
    p_exp.add_argument("--out", type=Path, required=True, help="输出 .bin/.tsnl 容器路径")
    p_exp.add_argument(
        "--quant",
        choices=["hybrid", "int8_g32", "int8", "fp32", "w8a8"],
        default="hybrid",
        help="导出精度模式：hybrid(emb FP16 + 骨干 INT8-g32, 默认) / w8a8(全链路零浮点定点) / int8_g32 / int8 / fp32",
    )
    p_exp.add_argument("--default-w-nn", type=float, default=3.0, help="写入容器 META 的标定融合权重")
    p_exp.add_argument("--golden-out", type=Path, default=None, help="可选输出该导出模型的黄金向量 JSON")
    p_exp.add_argument("--eval-nbest", nargs="*", type=Path, default=[], help="可选对比 FP32 vs INT8 的 nbest.jsonl 列表")
    p_exp.add_argument("--t0-perm-map", type=Path, default=None, help="T0_150 perm_map.json（仅对 500 句池生效）")
    p_exp.add_argument("--t0-report", type=Path, default=None, help="T0_150 t0_report_150.json")
    p_exp.add_argument("--top-n", type=int, default=16)
    p_exp.add_argument("--threads", type=int, default=6)
    p_exp.add_argument("--report-out", type=Path, default=None, help="输出完整导出与量化验收 JSON 报告")

    p_ci = sub.add_parser("export-ci-fixture", help="生成 <50 KB 的小型合成 TSNL0001 与黄金测试包（供 cargo test）")
    p_ci.add_argument("--out-dir", type=Path, required=True, help="输出目录（如 crates/runtime/tests/fixtures/neural_lm）")
    p_ci.add_argument("--seed", type=int, default=20261130)

    p_ver = sub.add_parser("verify", help="独立校验 TSNL0001 容器格式、对齐与 vocab_sha256")
    p_ver.add_argument("--file", type=Path, required=True)

    p_req = sub.add_parser("requantize", help="从已有 TSNL0001 容器反量化后按目标方案重新量化导出")
    p_req.add_argument("--in", dest="in_file", type=Path, required=True, help="输入 .bin/.tsnl 容器路径")
    p_req.add_argument("--out", type=Path, required=True, help="输出 .bin/.tsnl 容器路径")
    p_req.add_argument(
        "--quant",
        choices=["w8a8", "int8_g32", "hybrid", "int8", "fp32"],
        default="w8a8",
        help="目标量化模式（默认 w8a8）",
    )
    p_req.add_argument("--default-w-nn", type=float, default=None, help="可选覆盖 default_w_nn（默认保留原值）")
    p_req.add_argument("--report-out", type=Path, default=None, help="可选输出导出报告 JSON")

    args = parser.parse_args()

    if args.cmd == "export-ci-fixture":
        rep = export_tiny_ci_fixture(args.out_dir, seed=args.seed)
        print(json.dumps(rep, ensure_ascii=False, indent=2))
        return 0

    if args.cmd == "requantize":
        exp_rep = requantize_tsnl(
            args.in_file,
            args.out,
            quant_mode=args.quant,
            default_w_nn=args.default_w_nn,
        )
        # 立即回读校验容器字节、64B 对齐与 vocab_sha256
        meta, _, _ = read_tsnl(args.out)
        full_rep = {"requantize": exp_rep, "roundtrip_meta": meta}
        if args.report_out is not None:
            args.report_out.parent.mkdir(parents=True, exist_ok=True)
            args.report_out.write_text(json.dumps(full_rep, ensure_ascii=False, indent=2), encoding="utf-8")
        print(json.dumps(full_rep, ensure_ascii=False, indent=2))
        return 0

    if args.cmd == "verify":
        meta, vocab, sd = read_tsnl(args.file)
        print(
            json.dumps(
                {
                    "ok": True,
                    "file": args.file.name,
                    "bytes": args.file.stat().st_size,
                    "meta": meta,
                    "vocab_size": vocab.vocab_size,
                    "tensors": len(sd),
                },
                ensure_ascii=False,
                indent=2,
            )
        )
        return 0

    if args.cmd == "export":
        torch.set_num_threads(args.threads)
        vocab = CharVocab.load(args.vocab)
        ckpt = torch.load(args.checkpoint, map_location="cpu", weights_only=False)
        exp_rep = export_tsnl(ckpt, vocab, args.out, quant_mode=args.quant, default_w_nn=args.default_w_nn)

        # 立即从落盘后的容器回读并构建验证模型，确保零字节/对齐/哈希缺陷
        exported_model, roundtrip_vocab, meta = build_model_from_tsnl(args.out)

        golden_rep = None
        if args.golden_out is not None:
            g_out = compute_golden_outputs(exported_model, roundtrip_vocab)
            g_out["container_file"] = args.out.name
            g_out["container_sha256"] = exp_rep["sha256"]
            g_out["quant_mode"] = args.quant
            args.golden_out.parent.mkdir(parents=True, exist_ok=True)
            args.golden_out.write_text(json.dumps(g_out, ensure_ascii=False, indent=2), encoding="utf-8")
            golden_rep = {
                "file": args.golden_out.name,
                "bytes": args.golden_out.stat().st_size,
                "sequences": len(g_out["sequences"]),
                "trie_batches": len(g_out["trie_batches"]),
            }

        parity_rep = None
        if args.eval_nbest:
            fp32_model = models.build_model(ckpt["config"])
            fp32_model.load_state_dict(ckpt["model_state_dict"], strict=True)
            fp32_model.eval()
            parity_rep = evaluate_quant_parity(
                fp32_model,
                exported_model,
                roundtrip_vocab,
                list(args.eval_nbest),
                top_n=args.top_n,
                fixed_w=args.default_w_nn,
                t0_perm_map=args.t0_perm_map,
                t0_report=args.t0_report,
            )

        full_report = {
            "export": exp_rep,
            "roundtrip_meta": meta,
            "golden": golden_rep,
            "parity": parity_rep,
        }
        if args.report_out is not None:
            args.report_out.parent.mkdir(parents=True, exist_ok=True)
            args.report_out.write_text(json.dumps(full_report, ensure_ascii=False, indent=2), encoding="utf-8")
        print(json.dumps(full_report, ensure_ascii=False, indent=2))
        if parity_rep is not None and not parity_rep["all_pools_pass_0_2pp_gate"]:
            print("警告: INT8 量化退化超过 0.20pp 门槛!", file=sys.stderr)
            return 2
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
