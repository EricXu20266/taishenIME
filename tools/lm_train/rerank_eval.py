"""字级神经语言模型前缀 Trie 批量精确打分与离线融合重排评测模块。"""

from __future__ import annotations

import argparse
import json
import math
import sys
import time
from collections import defaultdict
from pathlib import Path
from typing import Any

import torch
import torch.nn.functional as F

sys.path.insert(0, str(Path(__file__).resolve().parent))

import eval_diff
import models
from score_t0 import char_edit_distance
from vocab import BOS_ID, CharVocab


DEFAULT_W_GRID = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.8, 1.0, 1.2, 1.5, 1.8, 2.0, 2.5, 3.0, 4.0, 5.0]


def _model_eval_forward_logits(model: torch.nn.Module, x: torch.Tensor) -> torch.Tensor:
    out = model(x)
    return out[0] if isinstance(out, tuple) else out


def score_candidates_naive(
    model: torch.nn.Module,
    vocab: CharVocab,
    candidates: list[str],
    context_prefix: str = "",
) -> list[float]:
    """逐条独立前向打分（严格基准，仅用于单测核对前缀 Trie 精确等价性）。"""
    if not candidates:
        return []
    device = next(model.parameters()).device
    prefix = [BOS_ID] + (vocab.encode(context_prefix) if context_prefix else [])
    max_len = getattr(model, "max_len", None)

    scores: list[float] = []
    with torch.inference_mode(), torch.amp.autocast(device_type=device.type, enabled=False):
        for cand in candidates:
            c_ids = vocab.encode(cand)
            if not c_ids:
                scores.append(0.0)
                continue
            inp_seq = prefix + c_ids[:-1]
            offset = len(prefix) - 1
            if max_len is not None and len(inp_seq) > max_len:
                trim = len(inp_seq) - max_len
                inp_seq = inp_seq[trim:]
                offset -= trim
            x = torch.tensor([inp_seq], dtype=torch.long, device=device)
            logits = _model_eval_forward_logits(model, x)
            lp = F.log_softmax(logits[0], dim=-1)
            total = 0.0
            for t, tok in enumerate(c_ids):
                pos = offset + t
                if pos >= 0:
                    total += float(lp[pos, tok].item())
            scores.append(total)
    return scores


def _build_internal_prefix_trie(
    encoded_cands: list[list[int]],
) -> tuple[list[int], list[int], list[int], list[dict[int, int]], list[list[tuple[int, int]]]]:
    """构造前缀 Trie（仅建内部节点：末尾汉字只查节点输出，不生成子节点）。"""
    node_tok = [-1]
    node_parent = [-1]
    node_depth = [0]
    children: list[dict[int, int]] = [{}]
    cand_steps: list[list[tuple[int, int]]] = []

    for c_ids in encoded_cands:
        steps: list[tuple[int, int]] = []
        m = len(c_ids)
        u = 0
        for t, tok in enumerate(c_ids):
            steps.append((u, tok))
            if t < m - 1:
                ch_map = children[u]
                v = ch_map.get(tok)
                if v is None:
                    v = len(node_tok)
                    ch_map[tok] = v
                    node_tok.append(tok)
                    node_parent.append(u)
                    node_depth.append(node_depth[u] + 1)
                    children.append({})
                u = v
        cand_steps.append(steps)

    return node_tok, node_parent, node_depth, children, cand_steps


def score_candidates_trie_with_stats(
    model: torch.nn.Module,
    vocab: CharVocab,
    candidates: list[str],
    context_prefix: str = "",
) -> tuple[list[float], int]:
    """按前缀 Trie 批量执行骨干与一次精确全字表 LogSoftmax，返回 `(分数列表, 内部节点数 M)`。"""
    if not candidates:
        return [], 0

    encoded_cands = [vocab.encode(c) for c in candidates]
    if all(len(c) == 0 for c in encoded_cands):
        return [0.0] * len(candidates), 0

    node_tok, node_parent, node_depth, children, cand_steps = _build_internal_prefix_trie(encoded_cands)
    num_nodes = len(node_tok)
    device = next(model.parameters()).device
    prefix = [BOS_ID] + (vocab.encode(context_prefix) if context_prefix else [])

    with torch.inference_mode(), torch.amp.autocast(device_type=device.type, enabled=False):
        if isinstance(model, models.CharGRU):
            h_prev_root: torch.Tensor | None = None
            if len(prefix) > 1:
                ctx_x = torch.tensor([prefix[:-1]], dtype=torch.long, device=device)
                _, h_prev_root = model.forward_hidden(ctx_x, None)

            root_tok = torch.tensor([prefix[-1]], dtype=torch.long, device=device)
            h_norm_0, h_next_0 = model.step_hidden(root_tok, h_prev_root)

            h_norms: list[torch.Tensor] = [None] * num_nodes  # type: ignore[list-item]
            h_states: list[torch.Tensor] = [None] * num_nodes  # type: ignore[list-item]
            h_norms[0] = h_norm_0[0]
            h_states[0] = h_next_0[:, 0, :]

            max_depth = max(node_depth)
            by_depth: list[list[int]] = [[] for _ in range(max_depth + 1)]
            for u in range(1, num_nodes):
                by_depth[node_depth[u]].append(u)

            for d in range(1, max_depth + 1):
                layer_nodes = by_depth[d]
                if not layer_nodes:
                    continue
                tok_batch = torch.tensor([node_tok[u] for u in layer_nodes], dtype=torch.long, device=device)
                h_parent = torch.stack([h_states[node_parent[u]] for u in layer_nodes], dim=1)
                hn_batch, hnext_batch = model.step_hidden(tok_batch, h_parent)
                for idx, u in enumerate(layer_nodes):
                    h_norms[u] = hn_batch[idx]
                    h_states[u] = hnext_batch[:, idx, :]

            h_all = torch.stack(h_norms, dim=0)
            lp_all = model.project_log_probs(h_all)

        elif isinstance(model, models.CharTransformer):
            max_seq_needed = len(prefix) + max(node_depth)
            if max_seq_needed > model.max_len:
                return score_candidates_naive(model, vocab, candidates, context_prefix), num_nodes

            # 仅取内部 Trie 叶子节点展开为链；由于因果掩码，每条链可精确读取其全部祖先内部节点位置
            leaf_nodes = [u for u in range(num_nodes) if not children[u]]
            node_loc: list[tuple[int, int] | None] = [None] * num_nodes
            chains: list[list[int]] = []
            prefix_offset = len(prefix) - 1

            for chain_idx, leaf in enumerate(leaf_nodes):
                suffix_rev: list[int] = []
                chain_nodes_rev: list[int] = []
                cur = leaf
                while cur > 0:
                    suffix_rev.append(node_tok[cur])
                    chain_nodes_rev.append(cur)
                    cur = node_parent[cur]
                chain_nodes_rev.append(0)
                suffix_rev.reverse()
                chain_seqs = prefix + suffix_rev
                chains.append(chain_seqs)
                for u in chain_nodes_rev:
                    if node_loc[u] is None:
                        node_loc[u] = (chain_idx, prefix_offset + node_depth[u])

            max_t = max(len(c) for c in chains)
            batch_x = torch.zeros((len(chains), max_t), dtype=torch.long, device=device)
            for ci, seq in enumerate(chains):
                batch_x[ci, : len(seq)] = torch.tensor(seq, dtype=torch.long, device=device)

            h_seq = model.forward_hidden(batch_x)
            h_all = torch.stack(
                [h_seq[loc[0], loc[1]] for loc in node_loc],  # type: ignore[index]
                dim=0,
            )
            lp_all = model.project_log_probs(h_all)
        else:
            return score_candidates_naive(model, vocab, candidates, context_prefix), num_nodes

    lp_cpu = lp_all.detach().cpu()
    scores: list[float] = []
    for steps in cand_steps:
        s = 0.0
        for u, tok in steps:
            s += float(lp_cpu[u, tok].item())
        scores.append(s)
    return scores, num_nodes


def score_candidates_trie(
    model: torch.nn.Module,
    vocab: CharVocab,
    candidates: list[str],
    context_prefix: str = "",
) -> list[float]:
    scores, _ = score_candidates_trie_with_stats(model, vocab, candidates, context_prefix)
    return scores


def load_nbest_cases(nbest_path: Path, top_n: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    with nbest_path.open("r", encoding="utf-8") as f:
        for line in f:
            if not line.strip():
                continue
            row = json.loads(line)
            cands = (row.get("candidates") or [])[:top_n]
            cases.append(
                {
                    "case_id": row["case_id"],
                    "category": row["category"],
                    "pinyin": row["pinyin"],
                    "expected": row["expected"],
                    "dec_rank": row.get("dec_rank"),
                    "eng_rank": row.get("eng_rank"),
                    "cands": [
                        {
                            "text": c["text"],
                            "score": float(c["score"]),
                            "rank": int(c["rank"]),
                        }
                        for c in cands
                    ],
                }
            )
    return cases


def _pick_candidate_idx(coarse_scores: list[float], nn_scores: list[float], orig_ranks: list[int], w: float) -> int:
    best_i = 0
    best_key = (coarse_scores[0] + w * nn_scores[0], -orig_ranks[0])
    for i in range(1, len(coarse_scores)):
        key = (coarse_scores[i] + w * nn_scores[i], -orig_ranks[i])
        if key > best_key:
            best_key = key
            best_i = i
    return best_i


def _summarize_picks(
    cases: list[dict[str, Any]],
    base_texts: list[str],
    picked_texts: list[str],
    subset_indices: list[int] | None = None,
) -> dict[str, Any]:
    indices = subset_indices if subset_indices is not None else list(range(len(cases)))
    n = len(indices)
    base_hits = 0
    cand_hits = 0
    inpool_hits = 0
    base_ed = 0
    cand_ed = 0
    ref_chars = 0
    improved = 0
    regressed = 0
    both_hit = 0
    both_miss = 0
    by_cat: dict[str, dict[str, int]] = defaultdict(
        lambda: {"n": 0, "base": 0, "nn": 0, "inpool": 0, "b": 0, "c": 0, "base_ed": 0, "nn_ed": 0, "chars": 0}
    )
    improved_examples: list[dict[str, Any]] = []
    regressed_examples: list[dict[str, Any]] = []
    # 反过纠偏差探针（纯单字替换统计：他->她 / 她->他 / 的->得 / 得->的 / 地->的）
    bias_flips: dict[str, int] = {
        "he_to_she": 0,
        "she_to_he": 0,
        "de_to_dei": 0,
        "dei_to_de": 0,
        "di_to_de": 0,
    }

    for idx in indices:
        case = cases[idx]
        exp = case["expected"]
        cat = case["category"]
        b_txt = base_texts[idx]
        p_txt = picked_texts[idx]
        in_pool = any(c["text"] == exp for c in case["cands"])
        b_ok = b_txt == exp
        p_ok = p_txt == exp
        if not p_ok and len(exp) == len(p_txt):
            diffs = [(a, b) for a, b in zip(exp, p_txt) if a != b]
            if len(diffs) == 1:
                pair = diffs[0]
                if pair == ("他", "她"):
                    bias_flips["he_to_she"] += 1
                elif pair == ("她", "他"):
                    bias_flips["she_to_he"] += 1
                elif pair == ("的", "得"):
                    bias_flips["de_to_dei"] += 1
                elif pair == ("得", "的"):
                    bias_flips["dei_to_de"] += 1
                elif pair == ("地", "的"):
                    bias_flips["di_to_de"] += 1
        e_b = char_edit_distance(b_txt, exp)
        e_p = char_edit_distance(p_txt, exp)
        rl = len(exp)

        base_hits += int(b_ok)
        cand_hits += int(p_ok)
        inpool_hits += int(in_pool)
        base_ed += e_b
        cand_ed += e_p
        ref_chars += rl

        g = by_cat[cat]
        g["n"] += 1
        g["base"] += int(b_ok)
        g["nn"] += int(p_ok)
        g["inpool"] += int(in_pool)
        g["base_ed"] += e_b
        g["nn_ed"] += e_p
        g["chars"] += rl

        if b_ok and p_ok:
            both_hit += 1
        elif not b_ok and p_ok:
            improved += 1
            g["b"] += 1
            if len(improved_examples) < 20:
                improved_examples.append(
                    {"case_id": case["case_id"], "category": cat, "pinyin": case["pinyin"], "base": b_txt, "nn": p_txt}
                )
        elif b_ok and not p_ok:
            regressed += 1
            g["c"] += 1
            if len(regressed_examples) < 20:
                regressed_examples.append(
                    {
                        "case_id": case["case_id"],
                        "category": cat,
                        "pinyin": case["pinyin"],
                        "expected": exp,
                        "nn": p_txt,
                    }
                )
        else:
            both_miss += 1

    pct = lambda x, d: 0.0 if d == 0 else x * 100.0 / d
    base_pct = pct(base_hits, n)
    cand_pct = pct(cand_hits, n)
    inpool_pct = pct(inpool_hits, n)
    denom = inpool_pct - base_pct
    pool_recovery = 0.0 if denom <= 1e-9 else (cand_pct - base_pct) * 100.0 / denom

    groups_out: dict[str, Any] = {}
    for cat in sorted(by_cat.keys()):
        g = by_cat[cat]
        mc_g = eval_diff.mcnemar_test(g["b"], g["c"])
        groups_out[cat] = {
            "n": g["n"],
            "base_top1_pct": pct(g["base"], g["n"]),
            "nn_top1_pct": pct(g["nn"], g["n"]),
            "inpool_pct": pct(g["inpool"], g["n"]),
            "base_1_cer_pct": (1.0 - g["base_ed"] / g["chars"]) * 100.0 if g["chars"] else 0.0,
            "nn_1_cer_pct": (1.0 - g["nn_ed"] / g["chars"]) * 100.0 if g["chars"] else 0.0,
            "b": g["b"],
            "c": g["c"],
            "p_exact": mc_g["p_exact"],
        }

    return {
        "n": n,
        "base_hits": base_hits,
        "nn_hits": cand_hits,
        "inpool_hits": inpool_hits,
        "base_top1_pct": base_pct,
        "nn_top1_pct": cand_pct,
        "inpool_pct": inpool_pct,
        "inpool_top1_pct": pct(cand_hits, inpool_hits),
        "base_1_cer_pct": (1.0 - base_ed / ref_chars) * 100.0 if ref_chars else 0.0,
        "nn_1_cer_pct": (1.0 - cand_ed / ref_chars) * 100.0 if ref_chars else 0.0,
        "pool_ceiling_recovery_pct": pool_recovery,
        "improved": improved,
        "regressed": regressed,
        "both_hit": both_hit,
        "both_miss": both_miss,
        "net": improved - regressed,
        "mcnemar": eval_diff.mcnemar_test(improved, regressed),
        "bias_flips": bias_flips,
        "groups": groups_out,
        "improved_examples": improved_examples,
        "regressed_examples": regressed_examples,
    }


def _percentile(sorted_vals: list[float], q: float) -> float:
    if not sorted_vals:
        return 0.0
    pos = min(len(sorted_vals) - 1, max(0, int(len(sorted_vals) * q)))
    return float(sorted_vals[pos])


def evaluate_rerank(
    model: torch.nn.Module,
    vocab: CharVocab,
    nbest_path: Path,
    top_n: int = 16,
    w_grid: list[float] | None = None,
    t0_perm_map_path: Path | None = None,
    t0_report_path: Path | None = None,
    t0_hits_override: int | None = None,
) -> dict[str, Any]:
    """在 nbest 候选池上运行前缀 Trie 神经打分与线性融合重排（含 5-fold OOF 与 T0 子集）。"""
    was_training = model.training
    model.eval()
    cases = load_nbest_cases(nbest_path, top_n=top_n)
    if not cases:
        raise ValueError(f"空 nbest 文件: {nbest_path}")

    weights = list(w_grid) if w_grid is not None else list(DEFAULT_W_GRID)
    if 0.0 not in weights:
        weights = [0.0] + weights

    all_nn_scores: list[list[float]] = []
    all_coarse_scores: list[list[float]] = []
    all_orig_ranks: list[list[int]] = []
    all_texts: list[list[str]] = []
    latencies_ms: list[float] = []
    trie_nodes_list: list[int] = []

    try:
        for case in cases:
            cands = case["cands"]
            texts = [c["text"] for c in cands]
            coarse = [c["score"] for c in cands]
            ranks = [c["rank"] for c in cands]

            t0 = time.perf_counter()
            nn_sc, m_nodes = score_candidates_trie_with_stats(model, vocab, texts)
            latencies_ms.append((time.perf_counter() - t0) * 1000.0)
            trie_nodes_list.append(m_nodes)

            all_texts.append(texts)
            all_coarse_scores.append(coarse)
            all_nn_scores.append(nn_sc)
            all_orig_ranks.append(ranks)

        # 补充不在候选池内的 expected 句得分，用于计算各域精确 char_ppl（保持 model.eval()）
        miss_indices = [i for i, c in enumerate(cases) if c["expected"] and c["expected"] not in all_texts[i]]
        miss_scores: dict[int, float] = {}
        if miss_indices:
            miss_lps = score_candidates_trie(model, vocab, [cases[i]["expected"] for i in miss_indices])
            miss_scores = {i: lp for i, lp in zip(miss_indices, miss_lps)}
    finally:
        if was_training:
            model.train()

    base_texts = [
        all_texts[i][_pick_candidate_idx(all_coarse_scores[i], all_nn_scores[i], all_orig_ranks[i], 0.0)]
        for i in range(len(cases))
    ]

    # 全权重网格扫描
    grid_rows: list[dict[str, Any]] = []
    picks_by_w: dict[float, list[str]] = {}
    hits_by_w: dict[float, list[int]] = {}
    eds_by_w: dict[float, list[int]] = {}

    for w in weights:
        picked: list[str] = []
        hits: list[int] = []
        eds: list[int] = []
        for i, case in enumerate(cases):
            idx = _pick_candidate_idx(all_coarse_scores[i], all_nn_scores[i], all_orig_ranks[i], w)
            txt = all_texts[i][idx]
            picked.append(txt)
            exp = case["expected"]
            hits.append(int(txt == exp))
            eds.append(char_edit_distance(txt, exp))
        picks_by_w[w] = picked
        hits_by_w[w] = hits
        eds_by_w[w] = eds
        summary = _summarize_picks(cases, base_texts, picked)
        grid_rows.append(
            {
                "w": w,
                "top1_pct": summary["nn_top1_pct"],
                "hits": summary["nn_hits"],
                "1_cer_pct": summary["nn_1_cer_pct"],
                "improved": summary["improved"],
                "regressed": summary["regressed"],
                "net": summary["net"],
                "p_exact": summary["mcnemar"]["p_exact"],
                "pool_recovery_pct": summary["pool_ceiling_recovery_pct"],
                "bias_flips": summary["bias_flips"],
            }
        )

    best_w_row = max(
        grid_rows,
        key=lambda r: (r["hits"], r["1_cer_pct"], -r["w"]),
    )
    best_w = float(best_w_row["w"])
    full_best_summary = _summarize_picks(cases, base_texts, picks_by_w[best_w])

    # 5 折交叉验证 OOF（按索引 mod 5 分折，天然跨分组分层）
    oof_texts = [""] * len(cases)
    fold_weights: list[float] = []
    for fold in range(5):
        train_idx = [i for i in range(len(cases)) if i % 5 != fold]
        test_idx = [i for i in range(len(cases)) if i % 5 == fold]
        if not train_idx or not test_idx:
            fold_w = best_w
        else:
            fold_w = max(
                weights,
                key=lambda w: (
                    sum(hits_by_w[w][i] for i in train_idx),
                    -sum(eds_by_w[w][i] for i in train_idx),
                    -w,
                ),
            )
        fold_weights.append(fold_w)
        for i in test_idx:
            oof_texts[i] = picks_by_w[fold_w][i]

    oof_summary = _summarize_picks(cases, base_texts, oof_texts)

    # 纯神经 LM（忽略 s_coarse，等价 w_nn -> inf）
    pure_nn_texts = [
        all_texts[i][
            max(range(len(all_texts[i])), key=lambda j: (all_nn_scores[i][j], -all_orig_ranks[i][j]))
        ]
        for i in range(len(cases))
    ]
    pure_nn_summary = _summarize_picks(cases, base_texts, pure_nn_texts)

    # 8 分组 expected 句 char_ppl
    cat_nll: dict[str, float] = defaultdict(float)
    cat_ch: dict[str, int] = defaultdict(int)
    for i, case in enumerate(cases):
        exp = case["expected"]
        if not exp:
            continue
        if exp in all_texts[i]:
            lp = all_nn_scores[i][all_texts[i].index(exp)]
        else:
            lp = miss_scores[i]
        cat_nll[case["category"]] += -lp
        cat_ch[case["category"]] += len(exp)
    domain_char_ppl: dict[str, float] = {}
    tot_nll = 0.0
    tot_ch = 0
    for cat in sorted(cat_nll.keys()):
        ch = cat_ch[cat]
        tot_nll += cat_nll[cat]
        tot_ch += ch
        domain_char_ppl[cat] = math.exp(min(20.0, cat_nll[cat] / ch)) if ch else 0.0
    if tot_ch > 0:
        domain_char_ppl["overall"] = math.exp(min(20.0, tot_nll / tot_ch))

    # 精确 T0 子集评测
    t0_subset: dict[str, Any] | None = None
    if t0_perm_map_path is not None and t0_perm_map_path.exists():
        perm_map = json.loads(t0_perm_map_path.read_text(encoding="utf-8"))
        t0_cids = set(perm_map.keys())
        sub_indices = [i for i, c in enumerate(cases) if c["case_id"] in t0_cids]
        t0_hits = t0_hits_override
        if t0_hits is None and t0_report_path is not None and t0_report_path.exists():
            rep = json.loads(t0_report_path.read_text(encoding="utf-8"))
            t0_hits = int(rep["overall"]["t0_top1"])

        sub_best = _summarize_picks(cases, base_texts, picks_by_w[best_w], sub_indices)
        sub_oof = _summarize_picks(cases, base_texts, oof_texts, sub_indices)

        def calc_t0_rec(sub: dict[str, Any]) -> dict[str, Any]:
            if t0_hits is None or sub["n"] == 0:
                return {"t0_top1_pct": None, "t0_gap_recovery_pct": None}
            t0_pct = t0_hits * 100.0 / sub["n"]
            denom = t0_pct - sub["base_top1_pct"]
            rec = 0.0 if denom <= 1e-9 else (sub["nn_top1_pct"] - sub["base_top1_pct"]) * 100.0 / denom
            return {"t0_hits": t0_hits, "t0_top1_pct": t0_pct, "t0_gap_recovery_pct": rec}

        t0_subset = {
            "n": len(sub_indices),
            "best_w": {**sub_best, **calc_t0_rec(sub_best)},
            "oof": {**sub_oof, **calc_t0_rec(sub_oof)},
        }

    lat_sorted = sorted(latencies_ms)
    nodes_sorted = sorted(float(x) for x in trie_nodes_list)
    return {
        "nbest_source": nbest_path.name,
        "top_n": top_n,
        "num_cases": len(cases),
        "best_w": best_w,
        "fold_weights": fold_weights,
        "full_best": full_best_summary,
        "oof": oof_summary,
        "pure_nn": pure_nn_summary,
        "domain_char_ppl": domain_char_ppl,
        "t0_subset": t0_subset,
        "w_grid": grid_rows,
        "latency_ms": {
            "avg": sum(latencies_ms) / len(latencies_ms),
            "p50": _percentile(lat_sorted, 0.50),
            "p95": _percentile(lat_sorted, 0.95),
            "p99": _percentile(lat_sorted, 0.99),
        },
        "trie_nodes": {
            "avg": sum(trie_nodes_list) / len(trie_nodes_list),
            "p50": _percentile(nodes_sorted, 0.50),
            "p95": _percentile(nodes_sorted, 0.95),
            "p99": _percentile(nodes_sorted, 0.99),
            "max": int(max(trie_nodes_list)),
        },
    }


def render_rerank_markdown(res: dict[str, Any]) -> str:
    fb = res["full_best"]
    oof = res["oof"]
    mc_oof = oof["mcnemar"]
    mc_fb = fb["mcnemar"]
    lines = [
        f"## 离线重排评测汇总（`{res['nbest_source']}`, `top_n={res['top_n']}`, `n={res['num_cases']}`）",
        "",
        f"- **基线 B2 (`w=0`)**：Top-1 = `{oof['base_top1_pct']:.2f}%` ({oof['base_hits']}/{oof['n']}) | `InPool` = `{oof['inpool_pct']:.2f}%` ({oof['inpool_hits']}/{oof['n']}) | `1-CER` = `{oof['base_1_cer_pct']:.2f}%`",
        f"- **网格最优 (`w={res['best_w']}`)**：Top-1 = `{fb['nn_top1_pct']:.2f}%` ({fb['nn_hits']}/{fb['n']}) | `1-CER` = `{fb['nn_1_cer_pct']:.2f}%` | 池天花板回收 = `{fb['pool_ceiling_recovery_pct']:.1f}%` | 改对 `{fb['improved']}` / 改错 `{fb['regressed']}` (净 `{fb['net']:+d}`, $p={mc_fb['p_exact']:.4g}$)",
        f"- **5-Fold OOF (`w={res['fold_weights']}`)**：Top-1 = **`{oof['nn_top1_pct']:.2f}%`** ({oof['nn_hits']}/{oof['n']}) | `1-CER` = `{oof['nn_1_cer_pct']:.2f}%` | 池天花板回收 = `{oof['pool_ceiling_recovery_pct']:.1f}%` | 改对 `{oof['improved']}` / 改错 `{oof['regressed']}` (净 `{oof['net']:+d}`, $p={mc_oof['p_exact']:.4g}$)",
        f"- **纯神经 LM (`w=inf`, 忽略 `s_coarse`)**：Top-1 = `{res['pure_nn']['nn_top1_pct']:.2f}%` ({res['pure_nn']['nn_hits']}/{res['pure_nn']['n']}) | 改对 `{res['pure_nn']['improved']}` / 改错 `{res['pure_nn']['regressed']}`",
        f"- **Trie 节点数 (`M`)**：`avg={res['trie_nodes']['avg']:.1f}`, `p50={res['trie_nodes']['p50']:.0f}`, `p99={res['trie_nodes']['p99']:.0f}`, `max={res['trie_nodes']['max']}` | Python 单句耗时 `p50={res['latency_ms']['p50']:.2f}ms`, `p99={res['latency_ms']['p99']:.2f}ms`",
    ]
    if res.get("t0_subset") is not None:
        sub_oof = res["t0_subset"]["oof"]
        sub_bw = res["t0_subset"]["best_w"]
        lines.append(
            f"- **T0 150 句盲测子集**：B2=`{sub_oof['base_top1_pct']:.2f}%` | best_w=`{sub_bw['nn_top1_pct']:.2f}%` (T0 回收 `{sub_bw.get('t0_gap_recovery_pct', 0.0):.1f}%`, $p={sub_bw['mcnemar']['p_exact']:.4g}$) | OOF=`{sub_oof['nn_top1_pct']:.2f}%` (T0 回收 `{sub_oof.get('t0_gap_recovery_pct', 0.0):.1f}%`, $p={sub_oof['mcnemar']['p_exact']:.4g}$)"
        )
    lines.append("")
    lines.append("| 分组 (5-Fold OOF) | N | B2 T1 | Pool | OOF NN T1 | B2 1-CER | NN 1-CER | b | c | p_exact |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for cat, g in oof["groups"].items():
        lines.append(
            f"| {cat} | {g['n']} | {g['base_top1_pct']:.1f}% | {g['inpool_pct']:.1f}% | "
            f"{g['nn_top1_pct']:.1f}% | {g['base_1_cer_pct']:.1f}% | {g['nn_1_cer_pct']:.1f}% | "
            f"{g['b']} | {g['c']} | {g['p_exact']:.4g} |"
        )
    return "\n".join(lines) + "\n"


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="离线评估字级神经 LM 在 nbest 候选池上的线性融合重排")
    parser.add_argument("--checkpoint", type=Path, required=True, help="训练输出的 .pt 检查点")
    parser.add_argument("--vocab", type=Path, required=True, help="vocab.json 路径")
    parser.add_argument("--nbest", type=Path, required=True, help="blind_nbest.jsonl 路径")
    parser.add_argument("--top-n", type=int, default=16, help="精排候选截断数（默认 16）")
    parser.add_argument("--t0-perm-map", type=Path, default=None, help="T0 150 句 perm_map.json 路径")
    parser.add_argument("--t0-report", type=Path, default=None, help="score_t0.py 生成的 JSON 报告路径")
    parser.add_argument("--threads", type=int, default=4, help="PyTorch CPU 推理线程数")
    parser.add_argument("--device", choices=["auto", "cpu", "cuda"], default="auto", help="推理设备")
    parser.add_argument("--json-out", type=Path, default=None, help="结果 JSON 输出路径")
    args = parser.parse_args()

    torch.set_num_threads(args.threads)
    dev_str = ("cuda" if torch.cuda.is_available() else "cpu") if args.device == "auto" else args.device
    device = torch.device(dev_str)
    vocab = CharVocab.load(args.vocab)
    ckpt = torch.load(args.checkpoint, map_location="cpu", weights_only=False)
    if ckpt.get("vocab_sha256") and ckpt["vocab_sha256"] != vocab.vocab_sha256:
        raise ValueError(
            f"Checkpoint vocab_sha256={ckpt['vocab_sha256']} 与当前 vocab={vocab.vocab_sha256} 不匹配"
        )
    model = models.build_model(ckpt["config"])
    model.load_state_dict(ckpt["model_state_dict"])
    model.to(device)
    model.eval()

    res = evaluate_rerank(
        model=model,
        vocab=vocab,
        nbest_path=args.nbest,
        top_n=args.top_n,
        t0_perm_map_path=args.t0_perm_map,
        t0_report_path=args.t0_report,
    )
    print(render_rerank_markdown(res))
    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(res, ensure_ascii=False, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
