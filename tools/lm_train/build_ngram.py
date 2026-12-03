"""自建 n-gram 语言模型构建脚本（支持多域加权、分层保底剪枝、弱组合四字词拆解与单源缓存）。

产出（输出目录）：
  vocab.txt     每行一词，行号 = LM id（第 0 行 <pad>/<bos>）
  seg_a.bin     node_count × 5B
  seg_b.bin     edge_count × 3B
  tables.json   uni_tab(256) / bg_tab(16) / bo_tab(256) + 元数据/去污染/SHA256/域权重清单
  report.md     统计与骨干 bigram / 零出度自检报告
"""

from __future__ import annotations

import argparse
from array import array
import gc
import hashlib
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


def load_vocab(dict_db: Path) -> tuple[list[str], dict[str, int], dict[str, int], dict[str, int]]:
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
    return vocab_words, vocab_id, max_len_by_first, dict(wfreq)


def find_weak_compositional_4char(
    vocab_freq: dict[str, int],
    max_comp_freq: int = 600,
    min_part_freq: int = 1500,
) -> frozenset[str]:
    """识别会被 FMM 错误吞并的弱组合 4 字词（如 `今天天气(401)=今天(3534)+天气(2879)`、`经济增长(1)=经济+增长`）。

    仅当 4 字词自身频次显著偏低（< max_comp_freq）且前后两个 2 字子词均为高频词（>= min_part_freq）时跳过，
    保留所有真实成语与高频四字专词（如 `人工智能`、`内存映射`、`向量数据库`）。
    """
    weak: set[str] = set()
    for w, fr in vocab_freq.items():
        if len(w) == 4 and fr < max_comp_freq:
            if vocab_freq.get(w[:2], 0) >= min_part_freq and vocab_freq.get(w[2:], 0) >= min_part_freq:
                weak.add(w)
    return frozenset(weak)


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


def _iter_weighted_array_blocks(keys_arr: np.ndarray, cnts_arr: np.ndarray, weight: float, block_size: int = 65536):
    n = int(keys_arr.shape[0])
    for s in range(0, n, block_size):
        e = min(n, s + block_size)
        ks = keys_arr[s:e].tolist()
        cs = cnts_arr[s:e].tolist()
        for k, c in zip(ks, cs):
            yield k, c, weight


def _merge_spill_chunks(
    chunk_files: list[tuple[Path, Path]],
    min_bigram: int,
) -> tuple[np.ndarray, np.ndarray, int]:
    """多路 k-way 流式归并单个语料源的 spill 分片，使用紧凑 array 降低内存。"""
    iters = [_iter_chunk_blocks(kp, cp) for kp, cp in chunk_files]
    merged = heapq.merge(*iters, key=lambda kv: kv[0])

    kept_keys = array("Q")
    kept_cnts = array("I")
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
        np.frombuffer(kept_keys, dtype=np.uint64).copy(),
        np.frombuffer(kept_cnts, dtype=np.uint32).copy(),
        raw_pairs,
    )


def _merge_weighted_sources(
    source_arrays: list[tuple[np.ndarray, np.ndarray, float]],
    min_bigram: int,
) -> tuple[np.ndarray, np.ndarray, np.ndarray, int]:
    """多源 k-way 流式加权归并：按原始总频次过滤 min_bigram，同时精确累加加权频次。"""
    non_empty = [(k, c, w) for k, c, w in source_arrays if k.size > 0]
    if not non_empty:
        return (
            np.zeros(0, dtype=np.uint64),
            np.zeros(0, dtype=np.uint32),
            np.zeros(0, dtype=np.float64),
            0,
        )
    if len(non_empty) == 1:
        ks, cs, w = non_empty[0]
        raw_pairs = int(ks.size)
        mask = cs >= min_bigram
        k_out = ks[mask].astype(np.uint64, copy=True)
        r_out = cs[mask].astype(np.uint32, copy=True)
        w_out = r_out.astype(np.float64) * float(w)
        return k_out, r_out, w_out, raw_pairs

    iters = [_iter_weighted_array_blocks(k, c, w) for k, c, w in non_empty]
    merged = heapq.merge(*iters, key=lambda kv: kv[0])

    kept_keys = array("Q")
    kept_raw = array("I")
    kept_w = array("d")
    raw_pairs = 0

    cur_k: int | None = None
    cur_raw = 0
    cur_w = 0.0
    for k, c, w in merged:
        if k == cur_k:
            cur_raw += c
            cur_w += c * w
        else:
            if cur_k is not None:
                raw_pairs += 1
                if cur_raw >= min_bigram:
                    kept_keys.append(cur_k)
                    kept_raw.append(cur_raw)
                    kept_w.append(cur_w)
            cur_k = k
            cur_raw = c
            cur_w = c * w
    if cur_k is not None:
        raw_pairs += 1
        if cur_raw >= min_bigram:
            kept_keys.append(cur_k)
            kept_raw.append(cur_raw)
            kept_w.append(cur_w)

    return (
        np.frombuffer(kept_keys, dtype=np.uint64).copy(),
        np.frombuffer(kept_raw, dtype=np.uint32).copy(),
        np.frombuffer(kept_w, dtype=np.float64).copy(),
        raw_pairs,
    )


def _decontam_fingerprint(dec: decontaminate.Decontaminator | None) -> str:
    if dec is None:
        return "no_decontam"
    h = hashlib.sha256()
    for s in sorted(dec.source_files):
        h.update(s.encode("utf-8"))
        h.update(b"\0")
    h.update(f"{len(dec.sixgrams)}:{len(dec.short_exact)}".encode("ascii"))
    return h.hexdigest()[:16]


def _vocab_fingerprint(vocab_words: list[str]) -> str:
    h = hashlib.sha256()
    for w in vocab_words:
        h.update(w.encode("utf-8"))
        h.update(b"\n")
    return h.hexdigest()[:16]


def _count_single_file(
    fp: Path,
    vocab_id: dict[str, int],
    max_len_by_first: dict[str, int],
    weak_comp_words: frozenset[str],
    n_nodes: int,
    dec: decontaminate.Decontaminator | None,
    bos_min_chars: int,
    spill_buffer_size: int,
    spill_root: Path,
    cache_dir: Path | None,
    cache_salt: str,
    t0: float,
    file_index: int,
    total_files: int,
) -> tuple[np.ndarray, np.ndarray, np.ndarray, dict[str, object]]:
    """统计单个语料文件的 unigram 与全部 raw>=1 bigram，支持按内容哈希持久化缓存。"""
    f_sha = decontaminate.sha256_file(fp)
    f_bytes = fp.stat().st_size

    cache_prefix: Path | None = None
    if cache_dir is not None:
        cache_dir.mkdir(parents=True, exist_ok=True)
        ckey = hashlib.sha256(f"{f_sha}:{cache_salt}".encode("ascii")).hexdigest()[:20]
        cache_prefix = cache_dir / f"{fp.stem}_{ckey}"
        meta_p = Path(f"{cache_prefix}.meta.json")
        uni_p = Path(f"{cache_prefix}.uni.npy")
        k_p = Path(f"{cache_prefix}.keys.npy")
        c_p = Path(f"{cache_prefix}.cnts.npy")
        if meta_p.is_file() and uni_p.is_file() and k_p.is_file() and c_p.is_file():
            meta = json.loads(meta_p.read_text(encoding="utf-8"))
            if meta.get("sha256") == f_sha and meta.get("n_nodes") == n_nodes:
                uni_arr = np.load(uni_p)
                keys_arr = np.load(k_p, mmap_mode="r")
                cnts_arr = np.load(c_p, mmap_mode="r")
                log(
                    t0,
                    f"  [{file_index}/{total_files}] {fp.name} 命中缓存: "
                    f"tokens={int(uni_arr[1:].sum()):,}, raw_bi={keys_arr.size:,}",
                )
                return uni_arr, keys_arr, cnts_arr, meta

    uni_counts = [0] * n_nodes
    use_spill = spill_buffer_size > 0
    bi_counts: dict[int, int] | None = None if use_spill else defaultdict(int)
    spill_buf = np.empty(spill_buffer_size, dtype=np.uint64) if use_spill else None
    spill_pos = 0
    chunk_files: list[tuple[Path, Path]] = []
    file_spill_dir = spill_root / f"src_{file_index:03d}"
    if use_spill:
        if file_spill_dir.exists():
            shutil.rmtree(file_spill_dir)
        file_spill_dir.mkdir(parents=True, exist_ok=True)

    vocab_get = vocab_id.get
    max_first_get = max_len_by_first.get
    hanzi_re = decontaminate.HANZI_BLOCK_RE
    has_weak = bool(weak_comp_words)

    f_scanned = 0
    f_removed = 0
    f_sixgram_hits = 0
    f_exact_hits = 0
    f_toks = 0
    f_bos = 0

    try:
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
                            f_sixgram_hits += 1
                        else:
                            f_exact_hits += 1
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
                            sub = span[i : i + l]
                            if has_weak and l == 4 and sub in weak_comp_words:
                                continue
                            wid = vocab_get(sub)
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
                                            _flush_spill_chunk(spill_buf, spill_pos, file_spill_dir, len(chunk_files))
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

        uni_arr = np.array(uni_counts, dtype=np.int64)
        del uni_counts

        if use_spill:
            assert spill_buf is not None
            if spill_pos > 0:
                chunk_files.append(_flush_spill_chunk(spill_buf, spill_pos, file_spill_dir, len(chunk_files)))
                spill_pos = 0
            del spill_buf
            gc.collect()
            if chunk_files:
                keys_arr, cnts_arr, _ = _merge_spill_chunks(chunk_files, min_bigram=1)
            else:
                keys_arr = np.zeros(0, dtype=np.uint64)
                cnts_arr = np.zeros(0, dtype=np.uint32)
        else:
            assert bi_counts is not None
            if bi_counts:
                sorted_items = sorted(bi_counts.items())
                keys_arr = np.array([kv[0] for kv in sorted_items], dtype=np.uint64)
                cnts_arr = np.array([kv[1] for kv in sorted_items], dtype=np.uint32)
                del sorted_items
            else:
                keys_arr = np.zeros(0, dtype=np.uint64)
                cnts_arr = np.zeros(0, dtype=np.uint32)
            del bi_counts
            gc.collect()

        meta: dict[str, object] = {
            "name": fp.name,
            "stem": fp.stem,
            "bytes": f_bytes,
            "sha256": f_sha,
            "n_nodes": n_nodes,
            "scanned_lines": f_scanned,
            "removed_lines": f_removed,
            "sixgram_hits": f_sixgram_hits,
            "exact_hits": f_exact_hits,
            "tokens": f_toks,
            "bos_tokens": f_bos,
            "raw_bigrams": int(keys_arr.size),
        }
        log(
            t0,
            f"  [{file_index}/{total_files}] {fp.name} ({f_bytes / 1e6:.1f}MB): "
            f"行 {f_scanned:,} (去污剔除 {f_removed:,}) → {f_toks:,} 词, <bos> {f_bos:,}, raw_bi={keys_arr.size:,}",
        )

        if cache_prefix is not None:
            np.save(Path(f"{cache_prefix}.uni.npy"), uni_arr, allow_pickle=False)
            np.save(Path(f"{cache_prefix}.keys.npy"), keys_arr, allow_pickle=False)
            np.save(Path(f"{cache_prefix}.cnts.npy"), cnts_arr, allow_pickle=False)
            Path(f"{cache_prefix}.meta.json").write_text(
                json.dumps(meta, ensure_ascii=False, indent=2),
                encoding="utf-8",
            )
            keys_arr = np.load(Path(f"{cache_prefix}.keys.npy"), mmap_mode="r")
            cnts_arr = np.load(Path(f"{cache_prefix}.cnts.npy"), mmap_mode="r")

        return uni_arr, keys_arr, cnts_arr, meta
    finally:
        if file_spill_dir.exists():
            shutil.rmtree(file_spill_dir, ignore_errors=True)


def _resolve_source_weights(
    files: list[Path],
    token_counts: list[int],
    source_weights: dict[str, float] | None = None,
    target_shares: dict[str, float] | None = None,
) -> list[float]:
    """解析每个语料文件的有效计数倍率（支持显式权重与目标 token 占比自动换算）。"""
    n = len(files)
    weights = [1.0] * n

    def _lookup(mapping: dict[str, float] | None, fp: Path) -> float | None:
        if not mapping:
            return None
        if fp.name in mapping:
            return float(mapping[fp.name])
        if fp.stem in mapping:
            return float(mapping[fp.stem])
        return None

    if source_weights:
        for i, fp in enumerate(files):
            v = _lookup(source_weights, fp)
            if v is not None:
                if v <= 0.0:
                    raise ValueError(f"语料权重必须 > 0: {fp.name}={v}")
                weights[i] = v

    if target_shares:
        matched_shares: dict[int, float] = {}
        for i, fp in enumerate(files):
            sh = _lookup(target_shares, fp)
            if sh is not None:
                if not (0.0 <= sh < 1.0):
                    raise ValueError(f"target_share 必须在 [0, 1) 之间: {fp.name}={sh}")
                matched_shares[i] = sh
        if matched_shares:
            total_share = sum(matched_shares.values())
            if total_share >= 1.0:
                raise ValueError(f"指定的 target_shares 总和 {total_share:.4f} 必须严格小于 1.0")
            base_tokens = sum(
                token_counts[i] * weights[i]
                for i in range(n)
                if i not in matched_shares
            )
            if base_tokens <= 0:
                raise ValueError("未指定 target_share 的基准语料有效词数为 0，无法换算占比")
            eff_total = base_tokens / (1.0 - total_share)
            for i, sh in matched_shares.items():
                toks = token_counts[i]
                if toks <= 0:
                    weights[i] = 0.0
                else:
                    weights[i] = (sh * eff_total) / float(toks)
    return weights


def _stratified_prune_edges(
    kept_keys_arr: np.ndarray,
    kept_wcnts_arr: np.ndarray,
    uni: np.ndarray,
    max_edges: int,
    stratified_keep: int,
) -> tuple[np.ndarray, np.ndarray, int]:
    """当总边数超出 max_edges 时，执行两级分层剪枝：

    - Tier 1（出度骨干保底）：对每个非 `<bos>` 活跃前词保留前 `stratified_keep` 条最高权重出边，
      防止头部超高出度词与单域大语料挤干中频/领域词的出边；
    - Tier 2（全局补满）：剩余预算按 `(-weighted_count, -cond_prob, key)` 全局择优补齐至 `max_edges`。
    """
    n_edges = int(kept_keys_arr.size)
    if n_edges <= max_edges:
        return kept_keys_arr, kept_wcnts_arr, 0

    prev_arr = (kept_keys_arr >> np.uint64(KEY_SHIFT)).astype(np.int64)
    u_prev = np.maximum(1e-12, uni[prev_arr].astype(np.float64))
    cond_prob = kept_wcnts_arr / u_prev

    if stratified_keep <= 0:
        order = np.lexsort((kept_keys_arr, -cond_prob, -kept_wcnts_arr))[:max_edges]
        return kept_keys_arr[order], kept_wcnts_arr[order], 0

    # 按 (prev_id 升序, weighted_count 降序, cond_prob 降序, key 升序) 向量化求每前词组内名次
    grp_order = np.lexsort((kept_keys_arr, -cond_prob, -kept_wcnts_arr, prev_arr))
    prev_s = prev_arr[grp_order]
    is_start = np.empty(n_edges, dtype=bool)
    is_start[0] = True
    is_start[1:] = prev_s[1:] != prev_s[:-1]
    idx_arr = np.arange(n_edges, dtype=np.int64)
    run_starts = np.maximum.accumulate(np.where(is_start, idx_arr, 0))
    rank_in_prev = idx_arr - run_starts

    tier1_s = (prev_s >= 1) & (rank_in_prev < stratified_keep)
    tier1_count = int(tier1_s.sum())

    if tier1_count >= max_edges:
        # 极端小 max_edges 场景：在 Tier 1 内部按 (rank_in_prev, -weighted_count, -cond_prob) 择优
        t1_idx = grp_order[tier1_s]
        t1_ranks = rank_in_prev[tier1_s]
        sub_ord = np.lexsort((kept_keys_arr[t1_idx], -cond_prob[t1_idx], -kept_wcnts_arr[t1_idx], t1_ranks))[:max_edges]
        chosen = t1_idx[sub_ord]
        return kept_keys_arr[chosen], kept_wcnts_arr[chosen], max_edges

    t1_idx = grp_order[tier1_s]
    t2_idx = grp_order[~tier1_s]
    rem = max_edges - tier1_count
    if rem > 0 and t2_idx.size > 0:
        t2_ord = np.lexsort((kept_keys_arr[t2_idx], -cond_prob[t2_idx], -kept_wcnts_arr[t2_idx]))[:rem]
        chosen = np.concatenate([t1_idx, t2_idx[t2_ord]])
    else:
        chosen = t1_idx
    return kept_keys_arr[chosen], kept_wcnts_arr[chosen], tier1_count


def _parse_float_kv_list(items: list[str] | None) -> dict[str, float]:
    out: dict[str, float] = {}
    if not items:
        return out
    for raw in items:
        for seg in raw.split(","):
            seg = seg.strip()
            if not seg:
                continue
            if "=" not in seg:
                raise ValueError(f"参数格式必须为 NAME=VALUE，实得: {seg!r}")
            k, v = seg.split("=", 1)
            out[k.strip()] = float(v.strip())
    return out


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
    source_weights: dict[str, float] | None = None,
    target_shares: dict[str, float] | None = None,
    stratified_keep: int = 0,
    max_bos_edges: int = 0,
    split_weak_compositional: bool = False,
    cache_dir: Path | None = None,
) -> dict[str, object]:
    t0 = time.time()
    out_dir.mkdir(parents=True, exist_ok=True)
    if max_edges >= MAX_EDGES_LIMIT:
        raise ValueError(f"max_edges={max_edges} 必须严格小于 2^23={MAX_EDGES_LIMIT}")

    vocab_words, vocab_id, max_len_by_first, vocab_freq = load_vocab(dict_db)
    n_nodes = len(vocab_words) + 1
    weak_comp_words = (
        find_weak_compositional_4char(vocab_freq)
        if split_weak_compositional
        else frozenset()
    )
    log(
        t0,
        f"词表 {n_nodes:,}（含 <pad>/<bos>），最大首字词长 {max(max_len_by_first.values())}，"
        f"弱组合4字拆解={split_weak_compositional}({len(weak_comp_words):,}词)",
    )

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
    log(
        t0,
        f"语料文件 {len(files)} 个（spill_buffer_size={spill_buffer_size:,}, "
        f"stratified_keep={stratified_keep}, max_bos_edges={max_bos_edges}）",
    )

    spill_dir = out_dir / "_spill_tmp"
    if spill_dir.exists():
        shutil.rmtree(spill_dir)

    cache_salt = f"{_vocab_fingerprint(vocab_words)}:{_decontam_fingerprint(dec)}:bos{bos_min_chars}:sw{int(split_weak_compositional)}"

    total_scanned_lines = 0
    total_removed_lines = 0
    total_sixgram_hits = 0
    total_exact_hits = 0
    file_manifests: list[dict[str, object]] = []
    per_file_uni: list[np.ndarray] = []
    per_file_bi: list[tuple[np.ndarray, np.ndarray]] = []
    per_file_tokens: list[int] = []

    try:
        for fi, fp in enumerate(files, start=1):
            uni_f, k_f, c_f, meta = _count_single_file(
                fp=fp,
                vocab_id=vocab_id,
                max_len_by_first=max_len_by_first,
                weak_comp_words=weak_comp_words,
                n_nodes=n_nodes,
                dec=dec,
                bos_min_chars=bos_min_chars,
                spill_buffer_size=spill_buffer_size,
                spill_root=spill_dir,
                cache_dir=cache_dir,
                cache_salt=cache_salt,
                t0=t0,
                file_index=fi,
                total_files=len(files),
            )
            per_file_uni.append(uni_f)
            per_file_bi.append((k_f, c_f))
            per_file_tokens.append(int(uni_f[1:].sum()))
            total_scanned_lines += int(meta["scanned_lines"])
            total_removed_lines += int(meta["removed_lines"])
            total_sixgram_hits += int(meta["sixgram_hits"])
            total_exact_hits += int(meta["exact_hits"])
            file_manifests.append(
                {
                    "name": meta["name"],
                    "bytes": meta["bytes"],
                    "sha256": meta["sha256"],
                    "scanned_lines": meta["scanned_lines"],
                    "removed_lines": meta["removed_lines"],
                    "tokens": int(uni_f[1:].sum()),
                }
            )

        eff_weights = _resolve_source_weights(
            files=files,
            token_counts=per_file_tokens,
            source_weights=source_weights,
            target_shares=target_shares,
        )
        total_eff_tokens = sum(t * w for t, w in zip(per_file_tokens, eff_weights))
        for fm, w, tok in zip(file_manifests, eff_weights, per_file_tokens):
            share = (tok * w / total_eff_tokens) if total_eff_tokens > 0 else 0.0
            fm["weight"] = round(float(w), 6)
            fm["effective_share"] = round(float(share), 6)
        log(
            t0,
            "源权重分配: "
            + ", ".join(
                f"{fm['name']}(w={fm['weight']:.4f}, share={100.0 * float(fm['effective_share']):.1f}%)"
                for fm in file_manifests
            ),
        )

        # 合并加权 unigram（float64，确保与加权 bigram 严格同比例缩放，满足 Katz <= discount）
        uni = np.zeros(n_nodes, dtype=np.float64)
        for u_f, w_f in zip(per_file_uni, eff_weights):
            if w_f > 0.0:
                uni += u_f.astype(np.float64) * float(w_f)
        del per_file_uni

        weighted_bi_inputs = [
            (k_f, c_f, w_f)
            for (k_f, c_f), w_f in zip(per_file_bi, eff_weights)
            if w_f > 0.0
        ]
        log(t0, f"加权归并 {len(weighted_bi_inputs)} 个语料源的 bigram (min_bigram={min_bigram})...")
        kept_keys_arr, _kept_raw_arr, kept_wcnts_arr, raw_bi_pairs = _merge_weighted_sources(
            weighted_bi_inputs,
            min_bigram=min_bigram,
        )
        del per_file_bi, weighted_bi_inputs, _kept_raw_arr
        gc.collect()

        nonzero_uni = int((uni[1:] > 0).sum())
        log(
            t0,
            f"unigram 非零(不含<bos>) {nonzero_uni:,} / {n_nodes - 1:,}，"
            f"原始 bigram 对 {raw_bi_pairs:,}，<bos> 加权句首频次 {uni[0]:,.1f}",
        )

        min_bigram_count = int(kept_keys_arr.size)
        log(t0, f"min_count>={min_bigram}: {min_bigram_count:,}")

        # ---------- 剪枝 ----------
        if max_bos_edges > 0 and kept_keys_arr.size > 0:
            prev_arr = (kept_keys_arr >> np.uint64(KEY_SHIFT)).astype(np.int64)
            bos_idx = np.flatnonzero(prev_arr == 0)
            if bos_idx.size > max_bos_edges:
                non_bos_idx = np.flatnonzero(prev_arr != 0)
                bos_ord = np.lexsort((kept_keys_arr[bos_idx], -kept_wcnts_arr[bos_idx]))[:max_bos_edges]
                keep_idx = np.concatenate([bos_idx[bos_ord], non_bos_idx])
                kept_keys_arr = kept_keys_arr[keep_idx]
                kept_wcnts_arr = kept_wcnts_arr[keep_idx]
                log(t0, f"<bos> 边上限截断至 {max_bos_edges:,}，剩余总边 {kept_keys_arr.size:,}")

        if per_prev > 0 and kept_keys_arr.size > 0:
            prev_arr = (kept_keys_arr >> np.uint64(KEY_SHIFT)).astype(np.int64)
            order = np.lexsort((kept_keys_arr, -kept_wcnts_arr, prev_arr))
            kept_keys_arr = kept_keys_arr[order]
            kept_wcnts_arr = kept_wcnts_arr[order]
            prev_sorted = prev_arr[order]
            is_start = np.empty(kept_keys_arr.size, dtype=bool)
            is_start[0] = True
            is_start[1:] = prev_sorted[1:] != prev_sorted[:-1]
            idx_arr = np.arange(kept_keys_arr.size, dtype=np.int64)
            run_starts = np.maximum.accumulate(np.where(is_start, idx_arr, 0))
            keep_mask = (idx_arr - run_starts) < per_prev
            kept_keys_arr = kept_keys_arr[keep_mask]
            kept_wcnts_arr = kept_wcnts_arr[keep_mask]
            log(t0, f"per_prev={per_prev} 截断后: {kept_keys_arr.size:,} 条边")
        else:
            log(t0, f"取消 per_prev=64 一刀切，当前候选 {kept_keys_arr.size:,} 条边")

        tier1_reserved = 0
        if kept_keys_arr.size > max_edges:
            kept_keys_arr, kept_wcnts_arr, tier1_reserved = _stratified_prune_edges(
                kept_keys_arr=kept_keys_arr,
                kept_wcnts_arr=kept_wcnts_arr,
                uni=uni,
                max_edges=max_edges,
                stratified_keep=stratified_keep,
            )
            log(
                t0,
                f"超出安全边上限，剪枝至 {kept_keys_arr.size:,} 条边"
                f"（stratified_keep={stratified_keep}, Tier1保底={tier1_reserved:,}）",
            )

        # 统一按 key 升序排列：自动按 prev_id 分组且组内 child_id 升序
        if kept_keys_arr.size > 0:
            sort_idx = np.argsort(kept_keys_arr, kind="mergesort")
            kept_keys_arr = kept_keys_arr[sort_idx]
            kept_wcnts_arr = kept_wcnts_arr[sort_idx]

        # ---------- Katz 平滑（含 p = 0 的 <bos>） ----------
        total_word_uni = float(uni[1:].sum())
        P_uni = np.zeros(n_nodes, dtype=np.float64)
        P_uni[0] = 1e-12
        P_uni[1:] = (uni[1:] + 0.5) / (total_word_uni + 0.5 * (n_nodes - 1))

        if kept_keys_arr.size > 0:
            prev_all = (kept_keys_arr >> np.uint64(KEY_SHIFT)).astype(np.int64)
            child_all = (kept_keys_arr & np.uint64(KEY_MASK)).astype(np.int64)
            u_prev_all = np.maximum(1e-12, uni[prev_all])
            bi_probs = discount * kept_wcnts_arr / u_prev_all
        else:
            prev_all = np.zeros(0, dtype=np.int64)
            child_all = np.zeros(0, dtype=np.int64)
            bi_probs = np.zeros(0, dtype=np.float64)

        out_sum = (
            np.bincount(prev_all, weights=bi_probs, minlength=n_nodes)
            if prev_all.size > 0
            else np.zeros(n_nodes, dtype=np.float64)
        )
        known_uni_sum = (
            np.bincount(prev_all, weights=P_uni[child_all], minlength=n_nodes)
            if prev_all.size > 0
            else np.zeros(n_nodes, dtype=np.float64)
        )
        edge_deg = (
            np.bincount(prev_all, minlength=n_nodes)
            if prev_all.size > 0
            else np.zeros(n_nodes, dtype=np.int64)
        )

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
            levels = np.zeros(0, dtype=np.uint32)
            seg_b = b""

        log(t0, f"编码完成: node={n_nodes:,}, edge={edge_count:,}")

        # ---------- 落盘 ----------
        with (out_dir / "vocab.txt").open("w", encoding="utf-8", newline="\n") as f:
            f.write("<pad>\n")
            for w in vocab_words:
                f.write(w + "\n")

        (out_dir / "seg_a.bin").write_bytes(seg_a)
        (out_dir / "seg_b.bin").write_bytes(seg_b)

        zero_deg = int((edge_deg == 0).sum())
        active_zero_deg = int(((uni[1:] > 0) & (edge_deg[1:] == 0)).sum())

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
                "stratified_keep": stratified_keep,
                "max_bos_edges": max_bos_edges,
                "split_weak_compositional": split_weak_compositional,
                "tier1_reserved": tier1_reserved,
            },
            "stats": {
                "nonzero_unigram": nonzero_uni,
                "raw_bigram_pairs": raw_bi_pairs,
                "min_bigram_pairs": min_bigram_count,
                "bos_total_count": int(round(uni[0])),
                "bos_edges": bos_edges_count,
                "zero_outdegree": zero_deg,
                "active_zero_outdegree": active_zero_deg,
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
                    (pw, wid, int(round(uni[wid])), float(uni_log[wid]), int(uni_idx[wid]), float(uni_tab[uni_idx[wid]]))
                )

        # 骨干 bigram 探针（检测今天→天气与技术/办公核心搭配是否留存）
        ends = np.empty(n_nodes, dtype=np.int64)
        if n_nodes > 1:
            ends[:-1] = starts[1:].astype(np.int64)
        ends[-1] = edge_count
        starts_i64 = starts.astype(np.int64)
        probe_pairs = [
            ("今天", "天气"), ("明天", "天气"), ("数据库", "索引"), ("并发", "写入"),
            ("线程", "安全"), ("异常", "堆栈"), ("内存", "映射"), ("代码", "审查"),
            ("增量", "编译"), ("后台", "进程"), ("加密", "签名"), ("竞品", "分析"),
            ("工作", "交接"),
        ]
        pair_probe_rows: list[tuple[str, str, str]] = []
        for pa, pb in probe_pairs:
            ia, ib = vocab_id.get(pa), vocab_id.get(pb)
            if ia is None or ib is None:
                pair_probe_rows.append((pa, pb, "OOV"))
                continue
            s_i, e_i = int(starts_i64[ia]), int(ends[ia])
            if s_i < e_i:
                cs = child_all[s_i:e_i]
                pos = int(np.searchsorted(cs, ib))
                if pos < cs.size and int(cs[pos]) == ib:
                    lvl = int(levels[s_i + pos])
                    pair_probe_rows.append((pa, pb, f"FOUND (lvl={lvl}, log10={bg_tab[lvl]:.3f})"))
                    continue
            pair_probe_rows.append((pa, pb, f"MISSING (deg={e_i - s_i})"))

        bos_mask = prev_all == 0
        bos_children = child_all[bos_mask]
        bos_cnts = kept_wcnts_arr[bos_mask]
        bos_order = np.lexsort((bos_children, -bos_cnts))[:10]
        bos_top_rows = [
            (vocab_words[int(bos_children[i]) - 1], int(round(float(bos_cnts[i]))))
            for i in bos_order
            if 1 <= int(bos_children[i]) <= len(vocab_words)
        ]

        with (out_dir / "report.md").open("w", encoding="utf-8", newline="\n") as f:
            f.write("# 自建 n-gram 统计报告\n\n")
            f.write(
                f"- 语料文件：{len(files)} 个（总扫描 {total_scanned_lines:,} 行，"
                f"去污染剔除 {total_removed_lines:,} 行：6-gram {total_sixgram_hits:,} / exact {total_exact_hits:,}）\n"
            )
            f.write(
                "- 源权重与占比："
                + ", ".join(
                    f"`{fm['name']}` w={fm['weight']:.4f} ({100.0 * float(fm['effective_share']):.1f}%)"
                    for fm in file_manifests
                )
                + "\n"
            )
            f.write(f"- 词表：{n_nodes:,}（含 `<pad>`）\n")
            f.write(f"- unigram 非零：{nonzero_uni:,}\n")
            f.write(f"- bigram 原始对：{raw_bi_pairs:,}（`min_count>={min_bigram}`：{min_bigram_count:,}）\n")
            f.write(
                f"- 最终保留边数：{edge_count:,}（`per_prev={per_prev}`, `max_edges={max_edges}`, "
                f"`stratified_keep={stratified_keep}`, `tier1={tier1_reserved:,}`, "
                f"`max_bos_edges={max_bos_edges}`, `split_weak_4char={split_weak_compositional}`）\n"
            )
            f.write(f"- `<bos>` 句首统计：加权频次 {uni[0]:,.1f}，保留边数 {bos_edges_count:,}，alpha[0]={alpha[0]:.4f}\n")
            f.write(
                f"- 出度：均值 {edge_deg.mean():.2f}，中位 {np.median(edge_deg):.0f}，最大 {edge_deg.max():,}，"
                f"零出度 {zero_deg:,} ({zero_deg * 100.0 / n_nodes:.1f}%)，"
                f"活跃词零出度 {active_zero_deg:,} / {nonzero_uni:,} ({active_zero_deg * 100.0 / max(1, nonzero_uni):.1f}%)\n"
            )
            f.write(
                f"- 量化范围：uni [{uni_rng[0]:.4f}, {uni_rng[1]:.4f}] RMSE={uni_rmse:.5f} | "
                f"bg [{bg_rng[0]:.4f}, {bg_rng[1]:.4f}] RMSE={bg_rmse:.5f} | "
                f"bo [{bo_rng[0]:.4f}, {bo_rng[1]:.4f}] RMSE={bo_rmse:.5f}\n"
            )
            f.write(f"- 耗时：{time.time() - t0:.1f}s\n\n")
            f.write("## 头部核心词 unigram 量化自检（验证无 99.9% 削顶）\n\n")
            f.write("| 词 | ID | 加权频次 | 原始 log10 | uni_idx | 量化 log10 |\n|---|---:|---:|---:|---:|---:|\n")
            for pw, wid, cnt, raw_l, uidx, q_l in probe_rows:
                f.write(f"| {pw} | {wid} | {cnt:,} | {raw_l:.4f} | {uidx} | {q_l:.4f} |\n")
            f.write("\n## 骨干 Bigram 探针\n\n")
            f.write("| 前词 | 后词 | 状态 |\n|---|---|---|\n")
            for pa, pb, st in pair_probe_rows:
                f.write(f"| {pa} | {pb} | {st} |\n")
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

    parser = argparse.ArgumentParser(description="自建 n-gram 语言模型构建脚本（支持多域加权与分层保底剪枝）")
    parser.add_argument("--dict-db", type=Path, required=True, help="system_dict.db 路径")
    parser.add_argument("--corpus", nargs="+", type=Path, required=True, help="语料文件或目录（可传多个）")
    parser.add_argument("--out-dir", type=Path, required=True, help="中间产物输出目录")
    parser.add_argument("--min-bigram", type=int, default=2, help="bigram 最小原始共现次数（默认 2）")
    parser.add_argument("--per-prev", type=int, default=0, help="每前词上限（默认 0 不限）")
    parser.add_argument("--max-edges", type=int, default=7_800_000, help="全局最大边数（默认 7,800,000）")
    parser.add_argument("--stratified-keep", type=int, default=0, help="分层保底剪枝：每活跃前词保底出边数（0=关闭）")
    parser.add_argument("--max-bos-edges", type=int, default=0, help="<bos> 最大保留出边数（0=不限）")
    parser.add_argument("--split-weak-4char", action="store_true", help="FMM 跳过弱组合 4 字词（如 今天天气）以保留 2+2 核心 bigram")
    parser.add_argument("--source-weight", action="append", default=[], help="显式语料权重 NAME=FLOAT（可重复，匹配文件名或 stem）")
    parser.add_argument("--target-share", action="append", default=[], help="目标 token 占比 NAME=SHARE（可重复，总和 <1.0）")
    parser.add_argument("--cache-dir", type=Path, default=None, help="单源统计缓存目录（加速多组配比消融）")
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
        source_weights=_parse_float_kv_list(args.source_weight),
        target_shares=_parse_float_kv_list(args.target_share),
        stratified_keep=args.stratified_keep,
        max_bos_edges=args.max_bos_edges,
        split_weak_compositional=args.split_weak_4char,
        cache_dir=args.cache_dir,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
