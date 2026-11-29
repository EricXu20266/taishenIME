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
import json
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
    log(t0, f"语料文件 {len(files)} 个")

    uni_counts = [0] * n_nodes
    bi_counts: dict[int, int] = defaultdict(int)
    vocab_get = vocab_id.get
    max_first_get = max_len_by_first.get
    hanzi_re = decontaminate.HANZI_BLOCK_RE

    total_scanned_lines = 0
    total_removed_lines = 0
    total_sixgram_hits = 0
    total_exact_hits = 0
    file_manifests: list[dict[str, object]] = []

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
                            if is_first:
                                if span_len >= bos_min_chars:
                                    uni_counts[0] += 1
                                    bi_counts[wid] += 1  # (0 << 20) | wid
                                    f_bos += 1
                                is_first = False
                            elif prev_id > 0:
                                bi_counts[(prev_id << KEY_SHIFT) | wid] += 1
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
    raw_bi_pairs = len(bi_counts)
    nonzero_uni = int((uni[1:] > 0).sum())
    log(t0, f"unigram 非零(不含<bos>) {nonzero_uni:,} / {n_nodes - 1:,}，原始 bigram 对 {raw_bi_pairs:,}，<bos> 句首总频次 {int(uni[0]):,}")

    # ---------- 剪枝（修复 PER_PREV = 64 截断过死） ----------
    pruned_items = [(k, v) for k, v in bi_counts.items() if v >= min_bigram]
    del bi_counts
    gc.collect()
    min_bigram_count = len(pruned_items)
    log(t0, f"min_count>={min_bigram}: {min_bigram_count:,}")

    if per_prev > 0:
        by_prev_tmp: dict[int, list[tuple[int, int]]] = defaultdict(list)
        for k, v in pruned_items:
            by_prev_tmp[k >> KEY_SHIFT].append((v, k))
        kept_items: list[tuple[int, int]] = []
        for p, lst in by_prev_tmp.items():
            lst.sort(key=lambda x: (-x[0], x[1]))
            for v, k in lst[:per_prev]:
                kept_items.append((k, v))
        del by_prev_tmp
        log(t0, f"per_prev={per_prev} 截断后: {len(kept_items):,} 条边")
    else:
        kept_items = pruned_items
        log(t0, f"取消 per_prev=64 一刀切，保留全部 {len(kept_items):,} 条边")

    del pruned_items
    if len(kept_items) > max_edges:
        kept_items.sort(key=lambda kv: (-kv[1], -(kv[1] / max(1, int(uni[kv[0] >> KEY_SHIFT]))), kv[0]))
        kept_items = kept_items[:max_edges]
        log(t0, f"超出安全边上限，按 (-count, -cond_prob) 全局截断至 {len(kept_items):,}")

    # ---------- Katz 平滑（含 p = 0 的 <bos>） ----------
    total_word_uni = int(uni[1:].sum())
    P_uni = np.zeros(n_nodes, dtype=np.float64)
    P_uni[0] = 1e-12
    P_uni[1:] = (uni[1:] + 0.5) / (total_word_uni + 0.5 * (n_nodes - 1))

    out_sum = np.zeros(n_nodes, dtype=np.float64)
    known_uni_sum = np.zeros(n_nodes, dtype=np.float64)
    by_prev_edges: dict[int, list[tuple[int, int]]] = defaultdict(list)

    for k, v in kept_items:
        p = k >> KEY_SHIFT
        c = k & KEY_MASK
        p_bi = discount * v / uni[p]
        out_sum[p] += p_bi
        known_uni_sum[p] += P_uni[c]
        by_prev_edges[p].append((c, v))

    alpha = np.zeros(n_nodes, dtype=np.float64)
    for p in range(n_nodes):
        if uni[p] == 0:
            alpha[p] = 0.0
            continue
        num = max(1e-12, 1.0 - out_sum[p])
        den = max(1e-12, 1.0 - known_uni_sum[p])
        alpha[p] = min(1.0, max(1e-12, num / den))

    bos_edges_count = len(by_prev_edges.get(0, []))
    log(
        t0,
        f"Katz 平滑完成: <bos> 保留边 {bos_edges_count:,}, alpha[0]={alpha[0]:.4f}, "
        f"非零前词 out_sum 均值 {out_sum[uni > 0].mean():.4f}",
    )

    # ---------- 量化（修复 99.9% 削平上界） ----------
    uni_log = np.log10(np.maximum(P_uni, 1e-12))
    bi_probs = np.array([discount * v / uni[k >> KEY_SHIFT] for k, v in kept_items], dtype=np.float64)
    bi_log = np.log10(np.maximum(bi_probs, 1e-12))
    del bi_probs
    bo_valid_log = np.log10(np.maximum(alpha[uni > 0], 1e-12))

    log(t0, "量化（上界取真实 max）:")
    uni_tab, uni_rng, uni_rmse = quantize_max_upper(uni_log[1:], 256, "unigram", t0, min_pct=0.1)
    bg_tab, bg_rng, bg_rmse = quantize_max_upper(bi_log, 16, "bigram", t0, min_pct=0.1)
    bo_tab, bo_rng, bo_rmse = quantize_max_upper(bo_valid_log, 256, "backoff", t0, min_pct=0.1, max_cap=0.0)

    uni_idx = np.zeros(n_nodes, dtype=np.int64)
    uni_idx[1:] = to_idx(uni_log[1:], 256, uni_rng)

    bo_idx = np.zeros(n_nodes, dtype=np.int64)
    nz_mask = uni > 0
    bo_idx[nz_mask] = to_idx(np.log10(np.maximum(alpha[nz_mask], 1e-12)), 256, bo_rng)

    # ---------- 编码 seg_a / seg_b ----------
    seg_a = bytearray(n_nodes * 5)
    cursor = 0
    for nid in range(n_nodes):
        edges = by_prev_edges.get(nid)
        if edges:
            edges.sort(key=lambda x: x[0])
        start = cursor
        if edges:
            cursor += len(edges)
        v = (start & 0x7FFFFF) | (int(uni_idx[nid]) << 23) | ((int(bo_idx[nid]) & 1) << 31)
        hi = (int(bo_idx[nid]) >> 1) & 0x7F
        o = nid * 5
        seg_a[o : o + 4] = v.to_bytes(4, "little")
        seg_a[o + 4] = hi

    edge_count = cursor
    assert edge_count < MAX_EDGES_LIMIT, f"edge_count={edge_count} >= {MAX_EDGES_LIMIT}"

    seg_b = bytearray(edge_count * 3)
    bg_lo, bg_hi = bg_rng
    bg_span = max(1e-9, bg_hi - bg_lo)
    o = 0
    for nid in range(n_nodes):
        edges = by_prev_edges.get(nid)
        if not edges:
            continue
        u_p = float(uni[nid])
        for c, cnt in edges:
            p_bi = discount * cnt / u_p
            level = int(np.clip(round((np.log10(max(p_bi, 1e-12)) - bg_lo) / bg_span * 15.0), 0, 15))
            val = (c & KEY_MASK) | (level << 20)
            seg_b[o : o + 3] = val.to_bytes(3, "little")
            o += 3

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

    # 自检头部高频词区分度 & <bos> Top 10
    probe_words = ["的", "了", "是", "在", "我", "会", "可以", "今天", "我们", "天气"]
    probe_rows = []
    for pw in probe_words:
        wid = vocab_id.get(pw)
        if wid is not None:
            probe_rows.append(
                (pw, wid, int(uni[wid]), float(uni_log[wid]), int(uni_idx[wid]), float(uni_tab[uni_idx[wid]]))
            )

    bos_top = sorted(by_prev_edges.get(0, []), key=lambda x: (-x[1], x[0]))[:10]
    bos_top_rows = [(vocab_words[cid - 1], cnt) for cid, cnt in bos_top if 1 <= cid <= len(vocab_words)]

    deg = np.array([len(by_prev_edges.get(i, ())) for i in range(n_nodes)], dtype=np.int64)
    zero_deg = int((deg == 0).sum())
    with (out_dir / "report.md").open("w", encoding="utf-8", newline="\n") as f:
        f.write("# 自建 n-gram 统计报告（修复三缺陷版）\n\n")
        f.write(f"- 语料文件：{len(files)} 个（总扫描 {total_scanned_lines:,} 行，去污染剔除 {total_removed_lines:,} 行：6-gram {total_sixgram_hits:,} / exact {total_exact_hits:,}）\n")
        f.write(f"- 词表：{n_nodes:,}（含 `<pad>`）\n")
        f.write(f"- unigram 非零：{nonzero_uni:,}\n")
        f.write(f"- bigram 原始对：{raw_bi_pairs:,}（`min_count>={min_bigram}`：{min_bigram_count:,}）\n")
        f.write(f"- 最终保留边数：{edge_count:,}（`per_prev={per_prev}`, `max_edges={max_edges}`）\n")
        f.write(f"- `<bos>` 句首统计：总频次 {int(uni[0]):,}，保留边数 {bos_edges_count:,}，alpha[0]={alpha[0]:.4f}\n")
        f.write(f"- 出度：均值 {deg.mean():.2f}，中位 {np.median(deg):.0f}，最大 {deg.max():,}，零出度 {zero_deg:,} ({zero_deg * 100.0 / n_nodes:.1f}%)\n")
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
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
