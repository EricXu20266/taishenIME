"""自建 n-gram 语言模型构建脚本（修复 99.9% 削顶、PER_PREV 截断与跨句/<bos> 缺失三缺陷）。

产出（输出目录）：
  vocab.txt     每行一词，行号 = LM id（第 0 行 <pad>/<bos>）
  seg_a.bin     node_count × 5B
  seg_b.bin     edge_count × 3B
  tables.json   uni_tab(256) / bg_tab(16) / bo_tab(256) + 元数据/去污染/SHA256 清单
  report.md     统计与三缺陷修复自检报告
"""

from __future__ import annotations

import argparse
import gc
import heapq
import json
import shutil
import sqlite3
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))

import decontaminate


MAX_NODES_LIMIT = 1 << 20  # word_id < 2^20 = 1,048,576
MAX_EDGES_LIMIT = 1 << 23  # start < 2^23 = 8,388,608
KEY_SHIFT = 20
KEY_MASK = (1 << KEY_SHIFT) - 1


def log(t0: float, msg: str) -> None:
    print(f"[{time.time() - t0:6.1f}s] {msg}", flush=True)


def quantize_max_upper(
    values: np.ndarray,
    levels: int,
    name: str,
    t0: float,
    min_pct: float = 0.1,
    max_cap: float | None = None,
) -> tuple[np.ndarray, tuple[float, float], float]:
    """等距量化：下界取低分位数防极小值拉伸，上界取真实最大值保留头部高频词区分度。"""
    arr = np.asarray(values, dtype=np.float64)
    arr = arr[np.isfinite(arr)]
    if arr.size == 0:
        return np.zeros(levels, dtype=np.float32), (0.0, 0.0), 0.0
    lo = float(np.percentile(arr, min_pct))
    hi = float(np.max(arr))
    if max_cap is not None:
        hi = min(hi, max_cap)
    if hi <= lo:
        hi = lo + 1e-6
    tab = np.linspace(lo, hi, levels).astype(np.float32)
    idx = np.clip(np.round((arr - lo) / (hi - lo) * (levels - 1)), 0, levels - 1).astype(np.int64)
    recon = tab[idx].astype(np.float64)
    rmse = float(np.sqrt(np.mean((arr - recon) ** 2)))
    log(t0, f"  {name}: [{lo:.4f}, {hi:.4f}] 步长 {(hi - lo) / (levels - 1):.5f} RMSE {rmse:.5f}")
    return tab, (lo, hi), rmse


def to_idx(vals: np.ndarray, levels: int, rng: tuple[float, float]) -> np.ndarray:
    lo, hi = rng
    if hi <= lo:
        return np.zeros(len(vals), dtype=np.int64)
    idx = np.clip(np.round((np.asarray(vals, dtype=np.float64) - lo) / (hi - lo) * (levels - 1)), 0, levels - 1)
    return idx.astype(np.int64)


def load_vocab(dict_db: Path) -> tuple[list[str], dict[str, int], dict[str, int]]:
    con = sqlite3.connect(str(dict_db))
    rows = con.execute("SELECT word, frequency FROM system_dict").fetchall()
    con.close()

    wfreq: Counter[str] = Counter()
    for w, f in rows:
        if not w:
            continue
        fv = f or 1
        if fv > wfreq[w]:
            wfreq[w] = fv

    vocab_words = [w for w, _ in wfreq.most_common()]
    if len(vocab_words) + 1 >= MAX_NODES_LIMIT:
        raise ValueError(f"词表大小 {len(vocab_words) + 1} 达到或超过 2^20 位布局上限 {MAX_NODES_LIMIT}")

    vocab_id: dict[str, int] = {}
    max_len_by_first: dict[str, int] = {}
    for idx, w in enumerate(vocab_words, start=1):
        vocab_id[w] = idx
        c0 = w[0]
        lw = len(w)
        if lw > max_len_by_first.get(c0, 0):
            max_len_by_first[c0] = lw
    return vocab_words, vocab_id, max_len_by_first


def _flush_spill_chunk(
    buf: np.ndarray,
    count: int,
    spill_dir: Path,
    chunk_id: int,
) -> tuple[Path, Path]:
    """排序并游程合并单个 uint64 key 缓冲块，写入临时 .npy 分片。"""
    arr = np.sort(buf[:count], kind="mergesort")
    if arr.size == 0:
        raise ValueError("空 spill 分片不可落盘")
    diff = np.empty(arr.size, dtype=bool)
    diff[0] = True
    diff[1:] = arr[1:] != arr[:-1]
    starts = np.flatnonzero(diff)
    uniq_keys = arr[starts]
    ends = np.empty_like(starts)
    ends[:-1] = starts[1:]
    ends[-1] = arr.size
    counts = (ends - starts).astype(np.uint32)

    k_path = spill_dir / f"chunk_{chunk_id:04d}.keys.npy"
    c_path = spill_dir / f"chunk_{chunk_id:04d}.cnts.npy"
    np.save(k_path, uniq_keys, allow_pickle=False)
    np.save(c_path, counts, allow_pickle=False)
    return k_path, c_path


def _iter_chunk_blocks(k_path: Path, c_path: Path, block_size: int = 65536):
    keys_mm = np.load(k_path, mmap_mode="r")
    cnts_mm = np.load(c_path, mmap_mode="r")
    n = int(keys_mm.shape[0])
    for s in range(0, n, block_size):
        e = min(n, s + block_size)
        ks = keys_mm[s:e].tolist()
        cs = cnts_mm[s:e].tolist()
        for k, c in zip(ks, cs):
            yield k, c


def _merge_spill_chunks(
    chunk_files: list[tuple[Path, Path]],
    min_bigram: int,
) -> tuple[np.ndarray, np.ndarray, int]:
    """多路 k-way 流式归并所有 spill 分片，过滤低于 min_bigram 的条目并返回紧凑数组。"""
    iters = [_iter_chunk_blocks(kp, cp) for kp, cp in chunk_files]
    merged = heapq.merge(*iters, key=lambda kv: kv[0])

    kept_keys: list[int] = []
    kept_cnts: list[int] = []
    raw_pairs = 0

    cur_k: int | None = None
    cur_v = 0
    for k, c in merged:
        if k == cur_k:
            cur_v += c
        else:
            if cur_k is not None:
                raw_pairs += 1
                if cur_v >= min_bigram:
                    kept_keys.append(cur_k)
                    kept_cnts.append(cur_v)
            cur_k = k
            cur_v = c
    if cur_k is not None:
        raw_pairs += 1
        if cur_v >= min_bigram:
            kept_keys.append(cur_k)
            kept_cnts.append(cur_v)

    return (
        np.array(kept_keys, dtype=np.uint64),
        np.array(kept_cnts, dtype=np.uint32),
        raw_pairs,
    )


def build_ngram_artifacts(
    dict_db: Path,
    corpus_inputs: list[Path],
    out_dir: Path,
    min_bigram: int = 2,
    per_prev: int = 0,
    max_edges: int = 7_800_000,
    discount: float = 0.75,
    bos_min_chars: int = 2,
    use_decontam: bool = True,
    extra_eval_tsvs: list[Path] | None = None,
    spill_buffer_size: int = 12_000_000,
) -> dict[str, object]:
    t0 = time.time()
    out_dir.mkdir(parents=True, exist_ok=True)
    if max_edges >= MAX_EDGES_LIMIT:
        raise ValueError(f"max_edges={max_edges} 必须严格小于 2^23={MAX_EDGES_LIMIT}")

    vocab_words, vocab_id, max_len_by_first = load_vocab(dict_db)
    n_nodes = len(vocab_words) + 1
    log(t0, f"词表 {n_nodes:,}（含 <pad>/<bos>），最大首字词长 {max(max_len_by_first.values())}")

    dec: decontaminate.Decontaminator | None = None
    if use_decontam:
        tsvs, exam = decontaminate.default_eval_sources()
        if extra_eval_tsvs:
            tsvs.extend(extra_eval_tsvs)
        dec = decontaminate.Decontaminator.from_eval_files(eval_tsvs=tsvs, exam_tsv=exam)
        log(
            t0,
            f"去污染黑名单就绪: 6-gram {len(dec.sixgrams):,} 条, 短句精确 {len(dec.short_exact):,} 条",
        )

    files = decontaminate.collect_corpus_files(corpus_inputs)
    if not files:
        raise ValueError("未找到任何语料文件")
    log(t0, f"语料文件 {len(files)} 个（spill_buffer_size={spill_buffer_size:,}）")

    uni_counts = [0] * n_nodes
    use_spill = spill_buffer_size > 0
    bi_counts: dict[int, int] | None = None if use_spill else defaultdict(int)
    spill_buf = np.empty(spill_buffer_size, dtype=np.uint64) if use_spill else None
    spill_pos = 0
    chunk_files: list[tuple[Path, Path]] = []
    spill_dir = out_dir / "_spill_tmp"
    if use_spill:
        if spill_dir.exists():
            shutil.rmtree(spill_dir)
        spill_dir.mkdir(parents=True, exist_ok=True)

    vocab_get = vocab_id.get
    max_first_get = max_len_by_first.get
    hanzi_re = decontaminate.HANZI_BLOCK_RE

    total_scanned_lines = 0
    total_removed_lines = 0
    total_sixgram_hits = 0
    total_exact_hits = 0
    file_manifests: list[dict[str, object]] = []

    try:
        for fi, fp in enumerate(files, start=1):
            f_sha = decontaminate.sha256_file(fp)
            f_bytes = fp.stat().st_size
            f_scanned = 0
            f_removed = 0
            f_toks = 0
            f_bos = 0

            with fp.open("r", encoding="utf-8", errors="ignore") as f:
                for line in f:
                    f_scanned += 1
                    if f_scanned % 1_000_000 == 0:
                        log(t0, f"    [{fp.name}] 已处理 {f_scanned:,} 行 → {f_toks:,} 词")
                    blocks = hanzi_re.findall(line)
                    if not blocks:
                        continue
                    if dec is not None:
                        hit = dec.is_contaminated_blocks(blocks)
                        if hit is not None:
                            f_removed += 1
                            if hit == "6gram":
                                total_sixgram_hits += 1
                            else:
                                total_exact_hits += 1
                            continue

                    for span in blocks:
                        span_len = len(span)
                        i = 0
                        prev_id = -1
                        is_first = True
                        while i < span_len:
                            ml = max_first_get(span[i], 0)
                            if ml == 0:
                                i += 1
                                prev_id = -1
                                is_first = False
                                continue
                            limit_l = ml if ml <= span_len - i else span_len - i
                            wid = None
                            matched_l = 0
                            for l in range(limit_l, 0, -1):
                                wid = vocab_get(span[i : i + l])
                                if wid is not None:
                                    matched_l = l
                                    break
                            if wid is not None:
                                uni_counts[wid] += 1
                                f_toks += 1
                                key = -1
                                if is_first:
                                    if span_len >= bos_min_chars:
                                        uni_counts[0] += 1
                                        key = wid  # (0 << 20) | wid
                                        f_bos += 1
                                    is_first = False
                                elif prev_id > 0:
                                    key = (prev_id << KEY_SHIFT) | wid

                                if key >= 0:
                                    if use_spill:
                                        assert spill_buf is not None
                                        spill_buf[spill_pos] = key
                                        spill_pos += 1
                                        if spill_pos >= spill_buffer_size:
                                            chunk_files.append(
                                                _flush_spill_chunk(spill_buf, spill_pos, spill_dir, len(chunk_files))
                                            )
                                            spill_pos = 0
                                    else:
                                        assert bi_counts is not None
                                        bi_counts[key] += 1

                                prev_id = wid
                                i += matched_l
                            else:
                                i += 1
                                prev_id = -1
                                is_first = False

            total_scanned_lines += f_scanned
            total_removed_lines += f_removed
            file_manifests.append(
                {
                    "name": fp.name,
                    "bytes": f_bytes,
                    "sha256": f_sha,
                    "scanned_lines": f_scanned,
                    "removed_lines": f_removed,
                }
            )
            log(
                t0,
                f"  [{fi}/{len(files)}] {fp.name} ({f_bytes / 1e6:.1f}MB): "
                f"行 {f_scanned:,} (去污剔除 {f_removed:,}) → {f_toks:,} 词, <bos> {f_bos:,}",
            )

        uni = np.array(uni_counts, dtype=np.int64)
        del uni_counts

        if use_spill:
            assert spill_buf is not None
            if spill_pos > 0:
                chunk_files.append(_flush_spill_chunk(spill_buf, spill_pos, spill_dir, len(chunk_files)))
                spill_pos = 0
            del spill_buf
            gc.collect()
            log(t0, f"合并 {len(chunk_files)} 个 spill 分片...")
            if chunk_files:
                kept_keys_arr, kept_cnts_arr, raw_bi_pairs = _merge_spill_chunks(chunk_files, min_bigram)
            else:
                kept_keys_arr = np.zeros(0, dtype=np.uint64)
                kept_cnts_arr = np.zeros(0, dtype=np.uint32)
                raw_bi_pairs = 0
        else:
            assert bi_counts is not None
            raw_bi_pairs = len(bi_counts)
            items = [(k, v) for k, v in bi_counts.items() if v >= min_bigram]
            del bi_counts
            gc.collect()
            kept_keys_arr = np.array([kv[0] for kv in items], dtype=np.uint64)
            kept_cnts_arr = np.array([kv[1] for kv in items], dtype=np.uint32)
            del items

        nonzero_uni = int((uni[1:] > 0).sum())
        log(t0, f"unigram 非零(不含<bos>) {nonzero_uni:,} / {n_nodes - 1:,}，原始 bigram 对 {raw_bi_pairs:,}，<bos> 句首总频次 {int(uni[0]):,}")

        min_bigram_count = int(kept_keys_arr.size)
        log(t0, f"min_count>={min_bigram}: {min_bigram_count:,}")

        # ---------- 剪枝 ----------
        if per_prev > 0 and kept_keys_arr.size > 0:
            prev_arr = (kept_keys_arr >> np.uint64(KEY_SHIFT)).astype(np.int64)
            # 先按 prev 升序、count 降序、key 升序排序后取每组前 per_prev
            order = np.lexsort((kept_keys_arr, -kept_cnts_arr.astype(np.int64), prev_arr))
            kept_keys_arr = kept_keys_arr[order]
            kept_cnts_arr = kept_cnts_arr[order]
            prev_sorted = prev_arr[order]
            keep_mask = np.zeros(kept_keys_arr.size, dtype=bool)
            run_start = 0
            for idx in range(1, kept_keys_arr.size + 1):
                if idx == kept_keys_arr.size or prev_sorted[idx] != prev_sorted[run_start]:
                    end_pos = min(idx, run_start + per_prev)
                    keep_mask[run_start:end_pos] = True
                    run_start = idx
            kept_keys_arr = kept_keys_arr[keep_mask]
            kept_cnts_arr = kept_cnts_arr[keep_mask]
            log(t0, f"per_prev={per_prev} 截断后: {kept_keys_arr.size:,} 条边")
        else:
            log(t0, f"取消 per_prev=64 一刀切，保留全部 {kept_keys_arr.size:,} 条边")

        if kept_keys_arr.size > max_edges:
            prev_arr = (kept_keys_arr >> np.uint64(KEY_SHIFT)).astype(np.int64)
            u_prev = np.maximum(1, uni[prev_arr]).astype(np.float64)
            cond_prob = kept_cnts_arr.astype(np.float64) / u_prev
            order = np.lexsort((kept_keys_arr, -cond_prob, -kept_cnts_arr.astype(np.int64)))[:max_edges]
            kept_keys_arr = kept_keys_arr[order]
            kept_cnts_arr = kept_cnts_arr[order]
            log(t0, f"超出安全边上限，按 (-count, -cond_prob) 全局截断至 {kept_keys_arr.size:,}")

        # 统一按 key 升序排列：自动按 prev_id 分组且组内 child_id 升序
        if kept_keys_arr.size > 0:
            sort_idx = np.argsort(kept_keys_arr, kind="mergesort")
            kept_keys_arr = kept_keys_arr[sort_idx]
            kept_cnts_arr = kept_cnts_arr[sort_idx]

        # ---------- Katz 平滑（含 p = 0 的 <bos>） ----------
        total_word_uni = int(uni[1:].sum())
        P_uni = np.zeros(n_nodes, dtype=np.float64)
        P_uni[0] = 1e-12
        P_uni[1:] = (uni[1:] + 0.5) / (total_word_uni + 0.5 * (n_nodes - 1))

        if kept_keys_arr.size > 0:
            prev_all = (kept_keys_arr >> np.uint64(KEY_SHIFT)).astype(np.int64)
            child_all = (kept_keys_arr & np.uint64(KEY_MASK)).astype(np.int64)
            cnt_f64 = kept_cnts_arr.astype(np.float64)
            u_prev_all = np.maximum(1.0, uni[prev_all].astype(np.float64))
            bi_probs = discount * cnt_f64 / u_prev_all
        else:
            prev_all = np.zeros(0, dtype=np.int64)
            child_all = np.zeros(0, dtype=np.int64)
            bi_probs = np.zeros(0, dtype=np.float64)

        out_sum = np.bincount(prev_all, weights=bi_probs, minlength=n_nodes) if prev_all.size > 0 else np.zeros(n_nodes, dtype=np.float64)
        known_uni_sum = np.bincount(prev_all, weights=P_uni[child_all], minlength=n_nodes) if prev_all.size > 0 else np.zeros(n_nodes, dtype=np.float64)
        edge_deg = np.bincount(prev_all, minlength=n_nodes) if prev_all.size > 0 else np.zeros(n_nodes, dtype=np.int64)

        alpha = np.zeros(n_nodes, dtype=np.float64)
        nz_mask = uni > 0
        if np.any(nz_mask):
            num = np.maximum(1e-12, 1.0 - out_sum[nz_mask])
            den = np.maximum(1e-12, 1.0 - known_uni_sum[nz_mask])
            alpha[nz_mask] = np.minimum(1.0, np.maximum(1e-12, num / den))

        bos_edges_count = int(edge_deg[0])
        mean_out = float(out_sum[nz_mask].mean()) if np.any(nz_mask) else 0.0
        log(
            t0,
            f"Katz 平滑完成: <bos> 保留边 {bos_edges_count:,}, alpha[0]={alpha[0]:.4f}, "
            f"非零前词 out_sum 均值 {mean_out:.4f}",
        )

        # ---------- 量化（修复 99.9% 削平上界） ----------
        uni_log = np.log10(np.maximum(P_uni, 1e-12))
        bi_log = np.log10(np.maximum(bi_probs, 1e-12))
        bo_valid_log = np.log10(np.maximum(alpha[nz_mask], 1e-12)) if np.any(nz_mask) else np.zeros(0, dtype=np.float64)

        log(t0, "量化（上界取真实 max）:")
        uni_tab, uni_rng, uni_rmse = quantize_max_upper(uni_log[1:], 256, "unigram", t0, min_pct=0.1)
        bg_tab, bg_rng, bg_rmse = quantize_max_upper(bi_log, 16, "bigram", t0, min_pct=0.1)
        bo_tab, bo_rng, bo_rmse = quantize_max_upper(bo_valid_log, 256, "backoff", t0, min_pct=0.1, max_cap=0.0)

        uni_idx = np.zeros(n_nodes, dtype=np.int64)
        uni_idx[1:] = to_idx(uni_log[1:], 256, uni_rng)

        bo_idx = np.zeros(n_nodes, dtype=np.int64)
        if np.any(nz_mask):
            bo_idx[nz_mask] = to_idx(np.log10(np.maximum(alpha[nz_mask], 1e-12)), 256, bo_rng)

        # ---------- 向量化编码 seg_a / seg_b ----------
        starts = np.zeros(n_nodes, dtype=np.uint64)
        if n_nodes > 1:
            starts[1:] = np.cumsum(edge_deg[:-1], dtype=np.uint64)
        edge_count = int(edge_deg.sum())
        assert edge_count < MAX_EDGES_LIMIT, f"edge_count={edge_count} >= {MAX_EDGES_LIMIT}"

        seg_a_u32 = (
            (starts & np.uint64(0x7FFFFF))
            | (uni_idx.astype(np.uint64) << np.uint64(23))
            | ((bo_idx.astype(np.uint64) & np.uint64(1)) << np.uint64(31))
        ).astype("<u4")
        seg_a_hi = ((bo_idx >> 1) & 0x7F).astype(np.uint8)
        seg_a_mat = np.empty((n_nodes, 5), dtype=np.uint8)
        seg_a_mat[:, :4] = seg_a_u32.view(np.uint8).reshape(n_nodes, 4)
        seg_a_mat[:, 4] = seg_a_hi
        seg_a = seg_a_mat.tobytes()

        if edge_count > 0:
            bg_lo, bg_hi = bg_rng
            bg_span = max(1e-9, bg_hi - bg_lo)
            levels = np.clip(np.round((bi_log - bg_lo) / bg_span * 15.0), 0, 15).astype(np.uint32)
            seg_b_vals = (child_all.astype(np.uint32) & np.uint32(KEY_MASK)) | (levels << np.uint32(20))
            seg_b_u32 = seg_b_vals.astype("<u4").view(np.uint8).reshape(edge_count, 4)[:, :3]
            seg_b = np.ascontiguousarray(seg_b_u32).tobytes()
        else:
            seg_b = b""

        log(t0, f"编码完成: node={n_nodes:,}, edge={edge_count:,}")

        # ---------- 落盘 ----------
        with (out_dir / "vocab.txt").open("w", encoding="utf-8", newline="\n") as f:
            f.write("<pad>\n")
            for w in vocab_words:
                f.write(w + "\n")

        (out_dir / "seg_a.bin").write_bytes(seg_a)
        (out_dir / "seg_b.bin").write_bytes(seg_b)

        decontam_summary = {
            "enabled": use_decontam,
            "scanned_lines": total_scanned_lines,
            "removed_lines": total_removed_lines,
            "sixgram_hits": total_sixgram_hits,
            "exact_hits": total_exact_hits,
        }
        tables_payload = {
            "node_count": n_nodes,
            "edge_count": edge_count,
            "uni_tab": [float(x) for x in uni_tab],
            "bg_tab": [float(x) for x in bg_tab],
            "bo_tab": [float(x) for x in bo_tab],
            "uni_range": list(uni_rng),
            "bg_range": list(bg_rng),
            "bo_range": list(bo_rng),
            "rmse": {"unigram": uni_rmse, "bigram": bg_rmse, "backoff": bo_rmse},
            "params": {
                "min_bigram": min_bigram,
                "per_prev": per_prev,
                "max_edges": max_edges,
                "discount": discount,
                "bos_min_chars": bos_min_chars,
                "spill_buffer_size": spill_buffer_size,
            },
            "stats": {
                "nonzero_unigram": nonzero_uni,
                "raw_bigram_pairs": raw_bi_pairs,
                "min_bigram_pairs": min_bigram_count,
                "bos_total_count": int(uni[0]),
                "bos_edges": bos_edges_count,
            },
            "decontamination": decontam_summary,
            "corpus_files": file_manifests,
        }
        (out_dir / "tables.json").write_text(json.dumps(tables_payload, ensure_ascii=False, indent=1), encoding="utf-8")

        probe_words = ["的", "了", "是", "在", "我", "会", "可以", "今天", "我们", "天气"]
        probe_rows = []
        for pw in probe_words:
            wid = vocab_id.get(pw)
            if wid is not None:
                probe_rows.append(
                    (pw, wid, int(uni[wid]), float(uni_log[wid]), int(uni_idx[wid]), float(uni_tab[uni_idx[wid]]))
                )

        bos_mask = prev_all == 0
        bos_children = child_all[bos_mask]
        bos_cnts = kept_cnts_arr[bos_mask]
        bos_order = np.lexsort((bos_children, -bos_cnts.astype(np.int64)))[:10]
        bos_top_rows = [
            (vocab_words[int(bos_children[i]) - 1], int(bos_cnts[i]))
            for i in bos_order
            if 1 <= int(bos_children[i]) <= len(vocab_words)
        ]

        zero_deg = int((edge_deg == 0).sum())
        with (out_dir / "report.md").open("w", encoding="utf-8", newline="\n") as f:
            f.write("# 自建 n-gram 统计报告（修复三缺陷版）\n\n")
            f.write(f"- 语料文件：{len(files)} 个（总扫描 {total_scanned_lines:,} 行，去污染剔除 {total_removed_lines:,} 行：6-gram {total_sixgram_hits:,} / exact {total_exact_hits:,}）\n")
            f.write(f"- 词表：{n_nodes:,}（含 `<pad>`）\n")
            f.write(f"- unigram 非零：{nonzero_uni:,}\n")
            f.write(f"- bigram 原始对：{raw_bi_pairs:,}（`min_count>={min_bigram}`：{min_bigram_count:,}）\n")
            f.write(f"- 最终保留边数：{edge_count:,}（`per_prev={per_prev}`, `max_edges={max_edges}`）\n")
            f.write(f"- `<bos>` 句首统计：总频次 {int(uni[0]):,}，保留边数 {bos_edges_count:,}，alpha[0]={alpha[0]:.4f}\n")
            f.write(f"- 出度：均值 {edge_deg.mean():.2f}，中位 {np.median(edge_deg):.0f}，最大 {edge_deg.max():,}，零出度 {zero_deg:,} ({zero_deg * 100.0 / n_nodes:.1f}%)\n")
            f.write(f"- 量化范围：uni [{uni_rng[0]:.4f}, {uni_rng[1]:.4f}] RMSE={uni_rmse:.5f} | bg [{bg_rng[0]:.4f}, {bg_rng[1]:.4f}] RMSE={bg_rmse:.5f} | bo [{bo_rng[0]:.4f}, {bo_rng[1]:.4f}] RMSE={bo_rmse:.5f}\n")
            f.write(f"- 耗时：{time.time() - t0:.1f}s\n\n")
            f.write("## 头部核心词 unigram 量化自检（验证无 99.9% 削顶）\n\n")
            f.write("| 词 | ID | 语料频次 | 原始 log10 | uni_idx | 量化 log10 |\n|---|---:|---:|---:|---:|---:|\n")
            for pw, wid, cnt, raw_l, uidx, q_l in probe_rows:
                f.write(f"| {pw} | {wid} | {cnt:,} | {raw_l:.4f} | {uidx} | {q_l:.4f} |\n")
            f.write("\n## 句首 `<bos>` Top-10 后继词\n\n")
            for bw, cnt in bos_top_rows:
                f.write(f"- `{bw}`: {cnt:,}\n")

        log(t0, "构建完成")
        return tables_payload
    finally:
        if spill_dir.exists():
            shutil.rmtree(spill_dir, ignore_errors=True)


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="自建 n-gram 语言模型构建脚本（修复三处已知缺陷）")
    parser.add_argument("--dict-db", type=Path, required=True, help="system_dict.db 路径")
    parser.add_argument("--corpus", nargs="+", type=Path, required=True, help="语料文件或目录（可传多个）")
    parser.add_argument("--out-dir", type=Path, required=True, help="中间产物输出目录")
    parser.add_argument("--min-bigram", type=int, default=2, help="bigram 最小共现次数（默认 2）")
    parser.add_argument("--per-prev", type=int, default=0, help="每前词上限（默认 0 不限）")
    parser.add_argument("--max-edges", type=int, default=7_800_000, help="全局最大边数（默认 7,800,000）")
    parser.add_argument("--discount", type=float, default=0.75, help="Katz 折扣系数（默认 0.75）")
    parser.add_argument("--bos-min-chars", type=int, default=2, help="统计 <bos> 的最短句长（默认 2）")
    parser.add_argument("--no-decontam", action="store_true", help="关闭去污染黑名单过滤（仅单测调试用）")
    parser.add_argument("--eval-tsv", action="append", type=Path, default=[], help="追加去污染评测 TSV")
    parser.add_argument(
        "--spill-buffer-size",
        type=int,
        default=12_000_000,
        help="uint64 磁盘归并缓冲区大小（0 表示纯内存 dict，默认 12,000,000 ≈ 96MB）",
    )
    args = parser.parse_args()

    build_ngram_artifacts(
        dict_db=args.dict_db,
        corpus_inputs=args.corpus,
        out_dir=args.out_dir,
        min_bigram=args.min_bigram,
        per_prev=args.per_prev,
        max_edges=args.max_edges,
        discount=args.discount,
        bos_min_chars=args.bos_min_chars,
        use_decontam=not args.no_decontam,
        extra_eval_tsvs=args.eval_tsv,
        spill_buffer_size=args.spill_buffer_size,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
