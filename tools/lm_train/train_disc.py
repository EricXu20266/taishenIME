"""二期 §5.4 判别式微调与 §5.5 软标签知识蒸馏统一训练入口。

遵循 docs/engine/LM-HANDBOOK-2026-11-29.md §5.4 / §5.5：
1. 从一期预训练 checkpoint（如 E5_d256_400M/best.pt）热启动，fail-closed 校验 vocab_sha256；
2. 消费 Rust `dump_disc_pool` 产出的真实粗排 Top-N 可达难负例池（expected ∈ Top-N 且 len >= 2）；
3. 联合优化 Listwise 判别损失 L_disc + 可选老师软标签蒸馏 KL 散度 L_KL + 原始字级交叉熵锚定正则 L_CE：
     L_rank = (1 - beta) * L_disc + beta * T^2 * KL(q_teacher || p_student)
     L      = (1 - alpha) * L_rank + alpha * L_CE      (alpha ∈ [0.20, 0.30])
4. 仅用极小学习率（预训练的 1/10 ~ 1/20，如 2e-5 ~ 1e-4）+ cosine decay + PPL 漂移护栏；
5. Step-0 自动评测起点基线，周期性在 dev-2000 与 blind-500 (+ T0_150) 上计算重排 Top-1 与 val_ppl，
   产出与 `train.py` / `export_tsnl.py` 100% 兼容的 `best.pt`（可直接导出 `TSNL0001` 容器）。
"""

from __future__ import annotations

import argparse
import json
import math
import random
import sys
import time
from contextlib import nullcontext
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn.functional as F

sys.path.insert(0, str(Path(__file__).resolve().parent))

import decontaminate
import models
import rerank_eval
import train as base_train
from vocab import BOS_ID, CharVocab, PAD_ID


@dataclass
class DiscGroup:
    """单条可达判别样本：含预编码候选序列、真实粗排分数、金标索引与可选老师软标签。"""

    case_id: str
    category: str
    cand_ids: list[list[int]]
    coarse_scores: list[float]
    gold_idx: int
    weight: float = 1.0
    teacher_scores: list[float] | None = None
    teacher_probs: list[float] | None = None


def load_teacher_labels(path: Path | None) -> dict[str, tuple[list[float] | None, list[float] | None]]:
    """读取可选老师软标签 JSONL：支持连续 log-prob (`scores`) 或弱软分布 (`probs`)。"""
    if path is None:
        return {}
    if not path.is_file():
        raise FileNotFoundError(f"老师软标签文件不存在: {path}")
    out: dict[str, tuple[list[float] | None, list[float] | None]] = {}
    with path.open("r", encoding="utf-8") as f:
        for lineno, raw in enumerate(f, start=1):
            line = raw.strip()
            if not line:
                continue
            row = json.loads(line)
            cid = str(row.get("id") or row.get("case_id") or "")
            if not cid:
                raise ValueError(f"老师软标签第 {lineno} 行缺少 id/case_id")
            scores = [float(x) for x in row["scores"]] if row.get("scores") is not None else None
            probs = [float(x) for x in row["probs"]] if row.get("probs") is not None else None
            if scores is None and probs is None:
                raise ValueError(f"老师软标签 {cid} 必须包含 scores 或 probs")
            out[cid] = (scores, probs)
    return out


def parse_float_kv(raw: str | None) -> dict[str, float]:
    if not raw or not raw.strip():
        return {}
    out: dict[str, float] = {}
    for part in raw.split(","):
        part = part.strip()
        if not part:
            continue
        if "=" not in part:
            raise ValueError(f"权重配置须为 KEY=VAL，实得 {part!r}")
        k, v = part.split("=", 1)
        out[k.strip()] = float(v.strip())
    return out


def load_disc_groups(
    pool_path: Path,
    vocab: CharVocab,
    max_len: int,
    top_n: int = 16,
    teacher_map: dict[str, tuple[list[float] | None, list[float] | None]] | None = None,
    cat_weights: dict[str, float] | None = None,
    hard_boost: float = 1.0,
    max_groups: int = 0,
) -> tuple[list[DiscGroup], dict[str, Any]]:
    """读取并预编码判别难负例池，严格过滤不可达与超长候选。"""
    if not pool_path.is_file():
        raise FileNotFoundError(f"判别难负例池文件不存在: {pool_path}")

    tmap = teacher_map or {}
    cweights = cat_weights or {}
    groups: list[DiscGroup] = []
    skipped_unreachable = 0
    skipped_single = 0
    skipped_too_long = 0
    teacher_matched = 0
    b2_top1_hits = 0
    cat_counts: dict[str, int] = {}

    with pool_path.open("r", encoding="utf-8") as f:
        for raw in f:
            line = raw.strip()
            if not line:
                continue
            row = json.loads(line)
            cid = str(row.get("id") or row.get("case_id") or "")
            cat = str(row.get("cat") or row.get("category") or "default")

            # 同时兼容 compact (`cands: [[text, score], ...]`, `gold_idx`) 与 standard (`candidates`, `expected`)
            if "cands" in row:
                raw_cands = row["cands"][:top_n]
                texts = [str(c[0]) for c in raw_cands]
                scores = [float(c[1]) for c in raw_cands]
                gold_idx = int(row["gold_idx"]) if row.get("gold_idx") is not None else -1
            else:
                raw_cands = (row.get("candidates") or [])[:top_n]
                texts = [str(c["text"]) for c in raw_cands]
                scores = [float(c["score"]) for c in raw_cands]
                expected = str(row.get("expected") or "")
                try:
                    gold_idx = texts.index(expected)
                except ValueError:
                    gold_idx = -1

            if gold_idx < 0 or gold_idx >= len(texts):
                skipped_unreachable += 1
                continue

            t_scores_raw, t_probs_raw = tmap.get(cid, (None, None))
            if t_scores_raw is not None and len(t_scores_raw) < len(texts):
                t_scores_raw = None
            if t_probs_raw is not None and len(t_probs_raw) < len(texts):
                t_probs_raw = None

            enc_cands: list[list[int]] = []
            kept_scores: list[float] = []
            kept_t_scores: list[float] | None = [] if t_scores_raw is not None else None
            kept_t_probs: list[float] | None = [] if t_probs_raw is not None else None
            new_gold_idx = -1

            for idx, (txt, sc) in enumerate(zip(texts, scores)):
                c_ids = vocab.encode(txt)
                # Transformer 输入为 [BOS] + c_ids[:-1]，长度等于 len(c_ids)，必须 <= max_len
                if not c_ids or len(c_ids) > max_len:
                    continue
                if idx == gold_idx:
                    new_gold_idx = len(enc_cands)
                enc_cands.append(c_ids)
                kept_scores.append(sc)
                if kept_t_scores is not None and t_scores_raw is not None:
                    kept_t_scores.append(float(t_scores_raw[idx]))
                if kept_t_probs is not None and t_probs_raw is not None:
                    kept_t_probs.append(float(t_probs_raw[idx]))

            if new_gold_idx < 0:
                skipped_too_long += 1
                continue
            if len(enc_cands) < 2:
                skipped_single += 1
                continue

            if kept_t_probs is not None:
                p_sum = sum(max(0.0, p) for p in kept_t_probs)
                if p_sum > 0.0:
                    kept_t_probs = [max(0.0, p) / p_sum for p in kept_t_probs]
                else:
                    kept_t_probs = None

            if kept_t_scores is not None or kept_t_probs is not None:
                teacher_matched += 1
            if new_gold_idx == 0:
                b2_top1_hits += 1

            w = float(cweights.get(cat, 1.0))
            if new_gold_idx > 0 and hard_boost != 1.0:
                w *= float(hard_boost)

            groups.append(
                DiscGroup(
                    case_id=cid,
                    category=cat,
                    cand_ids=enc_cands,
                    coarse_scores=kept_scores,
                    gold_idx=new_gold_idx,
                    weight=w,
                    teacher_scores=kept_t_scores,
                    teacher_probs=kept_t_probs,
                )
            )
            cat_counts[cat] = cat_counts.get(cat, 0) + 1
            if max_groups > 0 and len(groups) >= max_groups:
                break

    stats = {
        "loaded_groups": len(groups),
        "skipped_unreachable": skipped_unreachable,
        "skipped_single": skipped_single,
        "skipped_too_long": skipped_too_long,
        "teacher_matched": teacher_matched,
        "b2_top1_hits": b2_top1_hits,
        "b2_top1_pct": round(b2_top1_hits * 100.0 / len(groups), 2) if groups else 0.0,
        "by_category": dict(sorted(cat_counts.items())),
    }
    return groups, stats


def collate_disc_batch(
    batch_groups: list[DiscGroup],
    device: torch.device,
) -> tuple[torch.Tensor, torch.Tensor, list[tuple[int, int]]]:
    """将一组候选池展平为规整 `[N_cands, max_T]` 批次张量，供一次融合前向打分。"""
    spans: list[tuple[int, int]] = []
    flat_seqs: list[list[int]] = []
    cursor = 0
    max_t = 1
    for g in batch_groups:
        s = cursor
        for c_ids in g.cand_ids:
            flat_seqs.append(c_ids)
            if len(c_ids) > max_t:
                max_t = len(c_ids)
            cursor += 1
        spans.append((s, cursor))

    n_cands = len(flat_seqs)
    x_np = np.zeros((n_cands, max_t), dtype=np.int64)
    y_np = np.zeros((n_cands, max_t), dtype=np.int64)
    for idx, c_ids in enumerate(flat_seqs):
        m = len(c_ids)
        x_np[idx, 0] = BOS_ID
        if m > 1:
            x_np[idx, 1:m] = c_ids[:-1]
        y_np[idx, :m] = c_ids

    non_block = device.type == "cuda"
    x = torch.from_numpy(x_np).to(device, non_blocking=non_block)
    y = torch.from_numpy(y_np).to(device, non_blocking=non_block)
    return x, y, spans


def score_disc_batch(
    model: torch.nn.Module,
    x: torch.Tensor,
    y: torch.Tensor,
) -> torch.Tensor:
    """对展平批次内每条候选计算精确字级对数似然 `sum_t log P_theta(c_t | BOS, c_<t)`（可微，FP32 softmax）。"""
    raw_model = getattr(model, "_orig_mod", model)
    hidden_out = model.forward_hidden(x)
    h_norm = hidden_out[0] if isinstance(hidden_out, tuple) else hidden_out

    mask = y != PAD_ID
    h_act = h_norm[mask]
    y_act = y[mask]
    n_cands = x.size(0)
    if y_act.numel() == 0:
        return h_norm.sum() * 0.0 + torch.zeros(n_cands, dtype=torch.float32, device=x.device)

    cand_ids_act = torch.arange(n_cands, device=x.device).unsqueeze(1).expand_as(y)[mask]
    logits = F.linear(h_act, raw_model.emb.weight, raw_model.out_bias)
    # 始终在 FP32 执行 log_softmax，保证与推理期精确等价且无 bf16 下溢
    tok_lp = -F.cross_entropy(logits.float(), y_act, reduction="none")
    scores = torch.zeros(n_cands, dtype=torch.float32, device=x.device)
    scores.index_add_(0, cand_ids_act, tok_lp)
    return scores


def compute_disc_and_kd_loss(
    model: torch.nn.Module,
    batch_groups: list[DiscGroup],
    w_nn: float,
    device: torch.device,
    tau_disc: float = 1.0,
    kd_beta: float = 0.0,
    kd_temp: float = 2.0,
    kd_mode: str = "pure_nn",
    teacher_w: float = 1.0,
) -> tuple[torch.Tensor, dict[str, float]]:
    """计算批量 §5.4 Listwise 判别损失与 §5.5 软标签 KL 蒸馏损失。"""
    x, y, spans = collate_disc_batch(batch_groups, device)
    nn_scores = score_disc_batch(model, x, y)

    total_loss = nn_scores.sum() * 0.0
    total_weight = 0.0
    disc_sum = 0.0
    kd_sum = 0.0
    kd_count = 0
    hits = 0

    for g, (s, e) in zip(batch_groups, spans):
        nn_g = nn_scores[s:e]
        coarse_g = torch.tensor(g.coarse_scores, dtype=torch.float32, device=device)
        fused_g = coarse_g + float(w_nn) * nn_g

        # 统计批次内实时 Top-1 命中率（不含梯度）
        with torch.no_grad():
            if int(torch.argmax(fused_g).item()) == g.gold_idx:
                hits += 1

        # §5.4 Listwise 交叉熵（强制精确对齐金标）
        log_p_disc = F.log_softmax(fused_g / float(tau_disc), dim=0)
        l_disc = -log_p_disc[g.gold_idx]
        disc_sum += float(l_disc.detach().item())

        # §5.5 老师软标签 KL 散度（仅当 kd_beta > 0 且该组含老师标签时生效）
        has_teacher = kd_beta > 0.0 and (g.teacher_scores is not None or g.teacher_probs is not None)
        if has_teacher:
            t_val = float(kd_temp)
            if g.teacher_probs is not None or kd_mode == "weak_probs":
                assert g.teacher_probs is not None, f"组 {g.case_id} kd_mode=weak_probs 但缺少 teacher_probs"
                q = torch.tensor(g.teacher_probs, dtype=torch.float32, device=device).clamp_min(1e-8)
                q = q / q.sum()
                log_p_kd = F.log_softmax(fused_g / t_val, dim=0)
            else:
                assert g.teacher_scores is not None
                t_sc = torch.tensor(g.teacher_scores, dtype=torch.float32, device=device)
                if kd_mode == "fused":
                    q = F.softmax((coarse_g + float(teacher_w) * t_sc) / t_val, dim=0)
                    log_p_kd = F.log_softmax(fused_g / t_val, dim=0)
                elif kd_mode == "pure_nn":
                    q = F.softmax(t_sc / t_val, dim=0)
                    log_p_kd = F.log_softmax(nn_g / t_val, dim=0)
                else:
                    raise ValueError(f"未知 kd_mode: {kd_mode!r}")

            log_q = torch.log(q.clamp_min(1e-8))
            kl = (q * (log_q - log_p_kd)).sum() * (t_val * t_val)
            kd_sum += float(kl.detach().item())
            kd_count += 1
            l_group = (1.0 - float(kd_beta)) * l_disc + float(kd_beta) * kl
        else:
            l_group = l_disc

        total_loss = total_loss + float(g.weight) * l_group
        total_weight += float(g.weight)

    avg_loss = total_loss / max(1e-9, total_weight)
    n_g = max(1, len(batch_groups))
    metrics = {
        "disc_loss": disc_sum / n_g,
        "kd_loss": (kd_sum / kd_count) if kd_count > 0 else 0.0,
        "batch_top1": hits / n_g,
        "kd_groups": float(kd_count),
    }
    return avg_loss, metrics


def _find_fixed_w_result(eval_res: dict[str, Any], target_w: float) -> dict[str, Any]:
    """从 rerank_eval 结果的 w_grid 中取最接近生产固定权重 w_nn 的指标并统一字段名。"""
    grid = eval_res.get("w_grid") or []
    if not grid:
        fb = eval_res["full_best"]
        return {
            "w": float(eval_res.get("best_w", target_w)),
            "nn_hits": int(fb["nn_hits"]),
            "nn_top1_pct": float(fb["nn_top1_pct"]),
            "improved": int(fb["improved"]),
            "regressed": int(fb["regressed"]),
            "pool_recovery_pct": float(fb.get("pool_ceiling_recovery_pct", 0.0)),
        }
    row = min(grid, key=lambda r: abs(float(r["w"]) - target_w))
    return {
        "w": float(row["w"]),
        "nn_hits": int(row["hits"]),
        "nn_top1_pct": float(row["top1_pct"]),
        "improved": int(row["improved"]),
        "regressed": int(row["regressed"]),
        "pool_recovery_pct": float(row.get("pool_recovery_pct", 0.0)),
        "bias_flips": dict(row.get("bias_flips") or {}),
    }


def run_disc_training(args: argparse.Namespace) -> dict[str, Any]:
    random.seed(args.seed)
    np_rng = np.random.default_rng(args.seed)
    torch.manual_seed(args.seed)
    if torch.cuda.is_available():
        torch.cuda.manual_seed_all(args.seed)
    if args.threads > 0:
        torch.set_num_threads(args.threads)

    device, amp_mode, amp_dtype = base_train._resolve_device_and_amp(args)
    vocab = CharVocab.load(args.vocab)

    # 1. 加载预训练 checkpoint（fail-closed 校验词表哈希）
    init_ckpt = torch.load(args.init_ckpt, map_location="cpu", weights_only=False)
    if init_ckpt.get("vocab_sha256") != vocab.vocab_sha256:
        raise ValueError(
            f"预训练 checkpoint vocab_sha256={init_ckpt.get('vocab_sha256')} 与当前 vocab={vocab.vocab_sha256} 不一致"
        )
    model_cfg = dict(init_ckpt["config"])
    if args.dropout >= 0.0:
        model_cfg["dropout"] = float(args.dropout)
    base_model = models.build_model(model_cfg).to(device)
    base_model.load_state_dict(init_ckpt["model_state_dict"])
    n_params = models.count_parameters(base_model)
    max_len = int(model_cfg.get("max_len", 64))

    # 2. 加载判别难负例池与可选老师软标签
    teacher_map = load_teacher_labels(args.teacher_scores)
    cat_weights = parse_float_kv(args.cat_weights)
    groups, pool_stats = load_disc_groups(
        pool_path=args.disc_pool,
        vocab=vocab,
        max_len=max_len,
        top_n=args.top_n,
        teacher_map=teacher_map,
        cat_weights=cat_weights,
        hard_boost=args.hard_boost,
        max_groups=args.max_groups,
    )
    if not groups:
        raise ValueError("加载到的可用判别组数为 0")
    if args.kd_beta > 0.0 and pool_stats["teacher_matched"] == 0:
        raise ValueError("已设置 --kd-beta > 0，但未匹配到任何老师软标签（请检查 --teacher-scores 与样本 ID）")

    # 3. 加载 CE 锚定正则语料（多域 memmap，严守 §5.4 20%-30% CE 锚定）
    ce_corpora_to_close: list[base_train.MemmapSpanCorpus] = []
    val_corpora: dict[str, base_train.MemmapSpanCorpus] = {}
    try:
        dom_dirs, dom_weights = base_train._parse_domain_specs(args.domain_dirs, args.domain_weights)
        dom_train: dict[str, base_train.MemmapSpanCorpus] = {}
        manifest_shas: dict[str, str] = {}
        decontam_meta: dict[str, Any] = {}
        for name, ddir in dom_dirs.items():
            mpath = ddir / "corpus_manifest.json"
            if not mpath.exists():
                raise FileNotFoundError(f"域 {name} 缺少 corpus_manifest.json: {mpath}")
            manifest_shas[name] = decontaminate.sha256_file(mpath)
            mdata = json.loads(mpath.read_text(encoding="utf-8"))
            decontam_meta[name] = mdata.get("decontamination", {})
            tc = base_train.MemmapSpanCorpus(ddir, "train")
            ce_corpora_to_close.append(tc)
            vc = base_train.MemmapSpanCorpus(ddir, "val")
            dom_train[name] = tc
            val_corpora[name] = vc
        ce_corpus = base_train.MultiDomainSpanCorpus(dom_train, dom_weights)
        val_batches_by_domain = {
            dom: base_train.build_val_batches(vc, seq_len=args.ce_seq_len, max_spans=args.max_val_spans, batch_size=128)
            for dom, vc in val_corpora.items()
        }

        opt = base_train.make_optimizer(base_model, lr=args.lr, weight_decay=args.weight_decay)
        use_grad_scaler = device.type == "cuda" and amp_mode == "fp16"
        scaler = torch.amp.GradScaler("cuda", enabled=use_grad_scaler)

        total_groups_per_epoch = len(groups)
        steps_per_epoch = max(1, math.ceil(total_groups_per_epoch / (args.group_batch_size * args.grad_accum)))
        total_steps = args.max_steps if args.max_steps > 0 else steps_per_epoch * args.epochs
        eval_every = args.eval_every_steps if args.eval_every_steps > 0 else max(1, total_steps // 6)

        git_commit = base_train.get_git_commit()
        disc_pool_sha = decontaminate.sha256_file(args.disc_pool)
        teacher_sha = decontaminate.sha256_file(args.teacher_scores) if args.teacher_scores else None
        train_args_meta: dict[str, Any] = {
            "stage": "phase2_disc_kd",
            "init_ckpt": str(args.init_ckpt.name),
            "init_tokens_seen": int(init_ckpt.get("tokens_seen", 0)),
            "init_step": int(init_ckpt.get("step", 0)),
            "disc_pool": args.disc_pool.name,
            "disc_pool_sha256": disc_pool_sha,
            "disc_pool_stats": pool_stats,
            "teacher_scores": args.teacher_scores.name if args.teacher_scores else None,
            "teacher_scores_sha256": teacher_sha,
            "w_nn": args.w_nn,
            "ce_alpha": args.ce_alpha,
            "tau_disc": args.tau_disc,
            "kd_beta": args.kd_beta,
            "kd_temp": args.kd_temp,
            "kd_mode": args.kd_mode,
            "teacher_w": args.teacher_w,
            "group_batch_size": args.group_batch_size,
            "ce_batch_size": args.ce_batch_size,
            "ce_seq_len": args.ce_seq_len,
            "grad_accum": args.grad_accum,
            "epochs": args.epochs,
            "total_steps": total_steps,
            "lr": args.lr,
            "warmup_frac": args.warmup_frac,
            "min_lr_ratio": args.min_lr_ratio,
            "weight_decay": args.weight_decay,
            "hard_boost": args.hard_boost,
            "cat_weights": cat_weights,
            "max_ppl_ratio": args.max_ppl_ratio,
            "domain_weights": dom_weights,
            "device": device.type,
            "amp": amp_mode,
        }

        args.out_dir.mkdir(parents=True, exist_ok=True)
        history_path = args.out_dir / "history.jsonl"
        if history_path.exists():
            history_path.unlink()

        print(
            f"[train_disc] 启动二期微调: init={args.init_ckpt.name}, params={n_params:,}, "
            f"groups={len(groups):,} (B2_T1={pool_stats['b2_top1_pct']:.2f}%, teacher={pool_stats['teacher_matched']:,}), "
            f"w_nn={args.w_nn}, ce_alpha={args.ce_alpha}, kd_beta={args.kd_beta} ({args.kd_mode}, T={args.kd_temp}), "
            f"lr={args.lr}, steps={total_steps:,} (eval_every={eval_every}), device={device.type}, amp={amp_mode}",
            flush=True,
        )

        t_start = time.perf_counter()
        step = 0
        groups_seen = 0
        init_val_ppl: float | None = None
        init_primary_fixed_hits: int | None = None
        best_score: tuple[int, int, float] | None = None
        best_record: dict[str, Any] | None = None
        eval_records: list[dict[str, Any]] = []

        def eval_all_val_domains() -> tuple[float, float, dict[str, float]]:
            dom_ppls: dict[str, float] = {}
            weighted_loss = 0.0
            total_w = 0.0
            for dom, v_batches in val_batches_by_domain.items():
                vloss, vppl = base_train.evaluate_val_ppl(base_model, v_batches, device=device)
                dom_ppls[dom] = round(vppl, 3)
                w = dom_weights.get(dom, 1.0)
                weighted_loss += w * vloss
                total_w += w
            mean_loss = weighted_loss / max(1e-9, total_w)
            mean_ppl = math.exp(min(20.0, mean_loss))
            return mean_loss, mean_ppl, dom_ppls

        def do_eval(tag: str) -> dict[str, Any]:
            nonlocal init_val_ppl, init_primary_fixed_hits, best_score, best_record
            val_loss, val_ppl, val_ppl_by_dom = eval_all_val_domains()
            if init_val_ppl is None:
                init_val_ppl = val_ppl

            eval_metrics: dict[str, Any] = {}
            for nb_idx, nb_path in enumerate(args.eval_nbest):
                res = rerank_eval.evaluate_rerank(
                    model=base_model,
                    vocab=vocab,
                    nbest_path=nb_path,
                    top_n=args.top_n,
                    t0_perm_map_path=args.t0_perm_map,
                    t0_report_path=args.t0_report,
                )
                key = nb_path.parent.name if nb_path.parent.name else f"eval_{nb_idx}"
                res["fixed_w"] = _find_fixed_w_result(res, args.w_nn)
                eval_metrics[key] = res

            elapsed = time.perf_counter() - t_start
            ppl_ratio = val_ppl / max(1e-6, init_val_ppl)
            ppl_guard_ok = ppl_ratio <= float(args.max_ppl_ratio)

            record = {
                "tag": tag,
                "step": step,
                "groups_seen": groups_seen,
                "elapsed_s": round(elapsed, 2),
                "val_loss": round(val_loss, 5),
                "val_ppl": round(val_ppl, 3),
                "val_ppl_ratio": round(ppl_ratio, 4),
                "ppl_guard_ok": ppl_guard_ok,
                "val_ppl_by_domain": val_ppl_by_dom,
                "eval": eval_metrics,
            }
            with history_path.open("a", encoding="utf-8") as hf:
                hf.write(json.dumps(record, ensure_ascii=False) + "\n")
            eval_records.append(record)

            dom_str = " (" + ", ".join(f"{k}={v:.1f}" for k, v in val_ppl_by_dom.items()) + ")"
            primary_key = next(iter(eval_metrics.keys()), None)
            if primary_key is not None:
                pm = eval_metrics[primary_key]
                fw = pm["fixed_w"]
                oof = pm["oof"]
                if init_primary_fixed_hits is None:
                    init_primary_fixed_hits = int(fw["nn_hits"])
                delta_init = int(fw["nn_hits"]) - init_primary_fixed_hits
                t0_str = ""
                for ek, ev in eval_metrics.items():
                    tsub = ev.get("t0_subset")
                    if tsub is not None and int(tsub.get("n", 0)) > 0:
                        so = tsub["oof"]
                        rec_v = so.get("t0_gap_recovery_pct")
                        rec_s = f"{rec_v:.1f}%" if rec_v is not None else "n/a"
                        t0_str = f" | T0_150({ek})={so['nn_top1_pct']:.2f}% (rec={rec_s})"
                        break
                extra_eval_bits = ""
                for ek, ev in eval_metrics.items():
                    if ek != primary_key:
                        efw = ev["fixed_w"]
                        ebf = efw.get("bias_flips") or {}
                        extra_eval_bits += (
                            f" | {ek}@w{efw['w']}={efw['nn_top1_pct']:.2f}%"
                            f"(他→她={ebf.get('he_to_she', 0)})"
                        )
                pbf = fw.get("bias_flips") or {}
                bias_str = (
                    f" [他→她={pbf.get('he_to_she', 0)}/她→他={pbf.get('she_to_he', 0)}"
                    f" 的→得={pbf.get('de_to_dei', 0)}/地→的={pbf.get('di_to_de', 0)}]"
                )
                print(
                    f"[EVAL {elapsed:6.1f}s] {tag:8s} step={step:5d} grp={groups_seen:7,d} | "
                    f"val_ppl={val_ppl:.2f} (x{ppl_ratio:.3f}){dom_str} | "
                    f"{primary_key}@w{fw['w']}={fw['nn_top1_pct']:.2f}% ({fw['nn_hits']}, Δinit={delta_init:+d}, "
                    f"b={fw['improved']}/c={fw['regressed']}){bias_str} | OOF={oof['nn_top1_pct']:.2f}% (best_w={pm['best_w']})"
                    f"{extra_eval_bits}{t0_str}",
                    flush=True,
                )
                score_key = (int(fw["nn_hits"]), int(oof["nn_hits"]), -float(val_ppl))
            else:
                print(
                    f"[EVAL {elapsed:6.1f}s] {tag:8s} step={step:5d} | val_ppl={val_ppl:.2f} (x{ppl_ratio:.3f}){dom_str}",
                    flush=True,
                )
                score_key = (0, 0, -float(val_ppl))

            if ppl_guard_ok and (best_score is None or score_key > best_score):
                best_score = score_key
                best_record = record
                base_train.save_checkpoint(
                    path=args.out_dir / "best.pt",
                    model=base_model,
                    config=model_cfg,
                    train_args=train_args_meta,
                    git_commit=git_commit,
                    seed=args.seed,
                    vocab_sha256=vocab.vocab_sha256,
                    corpus_manifest_sha256=manifest_shas,
                    domain_weights=dom_weights,
                    decontamination=decontam_meta,
                    tokens_seen=int(init_ckpt.get("tokens_seen", 0)) + groups_seen,
                    step=step,
                    val_loss=val_loss,
                    val_ppl=val_ppl,
                    val_ppl_by_domain=val_ppl_by_dom,
                    eval_metrics=eval_metrics,
                )
            return record

        # Step-0 基线快照
        init_record = do_eval("init")

        # 4. 主微调循环
        order = list(range(len(groups)))
        py_rng = random.Random(args.seed + 101)
        py_rng.shuffle(order)
        cursor = 0

        def next_group_batch() -> list[DiscGroup]:
            nonlocal cursor
            batch: list[DiscGroup] = []
            while len(batch) < args.group_batch_size:
                if cursor >= len(order):
                    py_rng.shuffle(order)
                    cursor = 0
                batch.append(groups[order[cursor]])
                cursor += 1
            return batch

        log_every = max(1, min(100, eval_every // 5))
        acc_disc = 0.0
        acc_kd = 0.0
        acc_ce = 0.0
        acc_t1 = 0.0
        acc_n = 0

        base_model.train()
        while step < total_steps:
            step += 1
            lr_now = base_train.lr_at_progress(
                args.lr,
                progress=step / max(1, total_steps),
                warmup_frac=args.warmup_frac,
                min_lr_ratio=args.min_lr_ratio,
            )
            for pg in opt.param_groups:
                pg["lr"] = lr_now

            opt.zero_grad(set_to_none=True)
            step_disc = 0.0
            step_kd = 0.0
            step_ce = 0.0
            step_t1 = 0.0

            for _ in range(args.grad_accum):
                b_groups = next_group_batch()
                groups_seen += len(b_groups)
                autocast_ctx = (
                    torch.amp.autocast(device_type=device.type, dtype=amp_dtype)
                    if amp_dtype is not None
                    else nullcontext()
                )
                with autocast_ctx:
                    l_rank, m_rank = compute_disc_and_kd_loss(
                        model=base_model,
                        batch_groups=b_groups,
                        w_nn=args.w_nn,
                        device=device,
                        tau_disc=args.tau_disc,
                        kd_beta=args.kd_beta,
                        kd_temp=args.kd_temp,
                        kd_mode=args.kd_mode,
                        teacher_w=args.teacher_w,
                    )
                    if args.ce_alpha > 0.0:
                        cx, cy, _ = ce_corpus.sample_batch(
                            np_rng,
                            batch_size=args.ce_batch_size,
                            seq_len=args.ce_seq_len,
                            single_prob=args.single_prob,
                        )
                        cx = cx.to(device, non_blocking=device.type == "cuda")
                        cy = cy.to(device, non_blocking=device.type == "cuda")
                        l_ce, _ = base_train.compute_active_ce_loss(base_model, cx, cy, reduction="mean")
                        l_total = (1.0 - float(args.ce_alpha)) * l_rank + float(args.ce_alpha) * l_ce
                        step_ce += float(l_ce.detach().item())
                    else:
                        l_total = l_rank

                    scaled_loss = l_total / float(args.grad_accum)

                if use_grad_scaler:
                    scaler.scale(scaled_loss).backward()
                else:
                    scaled_loss.backward()

                step_disc += m_rank["disc_loss"]
                step_kd += m_rank["kd_loss"]
                step_t1 += m_rank["batch_top1"]

            if use_grad_scaler:
                scaler.unscale_(opt)
                torch.nn.utils.clip_grad_norm_(base_model.parameters(), args.grad_clip)
                scaler.step(opt)
                scaler.update()
            else:
                torch.nn.utils.clip_grad_norm_(base_model.parameters(), args.grad_clip)
                opt.step()

            inv_ga = 1.0 / float(args.grad_accum)
            acc_disc += step_disc * inv_ga
            acc_kd += step_kd * inv_ga
            acc_ce += step_ce * inv_ga
            acc_t1 += step_t1 * inv_ga
            acc_n += 1

            if step % log_every == 0 or step == total_steps:
                elapsed = time.perf_counter() - t_start
                gps = groups_seen / max(1e-6, elapsed)
                print(
                    f"[step {step:5d}/{total_steps}] grp={groups_seen:7,d} ({gps:6.0f} grp/s) "
                    f"lr={lr_now:.2e} disc={acc_disc/acc_n:.4f} kd={acc_kd/acc_n:.4f} "
                    f"ce={acc_ce/acc_n:.4f} batch_t1={100.0*acc_t1/acc_n:.1f}%",
                    flush=True,
                )
                acc_disc = acc_kd = acc_ce = acc_t1 = 0.0
                acc_n = 0

            if step % eval_every == 0 and step < total_steps:
                do_eval(f"s{step}")
                base_model.train()

        final_record = do_eval("final")
        base_train.save_checkpoint(
            path=args.out_dir / "last.pt",
            model=base_model,
            config=model_cfg,
            train_args=train_args_meta,
            git_commit=git_commit,
            seed=args.seed,
            vocab_sha256=vocab.vocab_sha256,
            corpus_manifest_sha256=manifest_shas,
            domain_weights=dom_weights,
            decontamination=decontam_meta,
            tokens_seen=int(init_ckpt.get("tokens_seen", 0)) + groups_seen,
            step=step,
            val_loss=final_record["val_loss"],
            val_ppl=final_record["val_ppl"],
            val_ppl_by_domain=final_record["val_ppl_by_domain"],
            eval_metrics=final_record["eval"],
        )

        summary = {
            "stage": "phase2_disc_kd",
            "git_commit": git_commit,
            "config": model_cfg,
            "n_params": n_params,
            "train_args": train_args_meta,
            "init": init_record,
            "best": best_record,
            "final": final_record,
            "eval_count": len(eval_records),
        }
        (args.out_dir / "summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
        return summary
    finally:
        for tc in ce_corpora_to_close:
            tc.close()
        for vc in val_corpora.values():
            vc.close()


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="二期 §5.4 判别式微调 + §5.5 软标签蒸馏训练器")
    parser.add_argument("--init-ckpt", type=Path, required=True, help="一期预训练 checkpoint（如 E5 best.pt）")
    parser.add_argument("--disc-pool", type=Path, required=True, help="Rust dump_disc_pool 产出的难负例 JSONL")
    parser.add_argument("--teacher-scores", type=Path, default=None, help="可选 §5.5 老师软标签 JSONL")
    parser.add_argument("--domain-dirs", nargs="+", required=True, help="CE 锚定语料多域 NAME=PATH（如 lccc=... c4=...）")
    parser.add_argument("--domain-weights", type=str, default="lccc=0.50,c4=0.50")
    parser.add_argument("--vocab", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--eval-nbest", type=Path, nargs="+", required=True, help="评测 nbest JSONL（首位为主选优集，如 dev-2000）")
    parser.add_argument("--t0-perm-map", type=Path, default=None)
    parser.add_argument("--t0-report", type=Path, default=None)
    parser.add_argument("--top-n", type=int, default=16)

    # 损失与融合超参
    parser.add_argument("--w-nn", type=float, default=1.2, help="融合权重（对齐生产 neural_lm_weight=1.2）")
    parser.add_argument("--ce-alpha", type=float, default=0.25, help="§5.4 CE 锚定正则占比（推荐 0.20~0.30）")
    parser.add_argument("--tau-disc", type=float, default=1.0, help="判别损失温度")
    parser.add_argument("--kd-beta", type=float, default=0.0, help="§5.5 软标签 KL 占比（0=纯 §5.4 判别微调）")
    parser.add_argument("--kd-temp", type=float, default=2.0, help="§5.5 蒸馏温度 T")
    parser.add_argument("--kd-mode", choices=["pure_nn", "fused", "weak_probs"], default="pure_nn")
    parser.add_argument("--teacher-w", type=float, default=1.0, help="kd_mode=fused 时老师分数融合系数")
    parser.add_argument("--cat-weights", type=str, default="", help="可选类别权重（如 homophone_de=1.4,homophone_pronoun=1.4）")
    parser.add_argument("--hard-boost", type=float, default=1.0, help="对 B2 错题 (gold_idx>0) 的额外损失倍率（默认 1.0）")
    parser.add_argument("--max-groups", type=int, default=0, help="调试截断组数（0=全量）")

    # 优化与调度
    parser.add_argument("--epochs", type=int, default=2)
    parser.add_argument("--max-steps", type=int, default=0, help="硬步数上限（>0 时覆盖 epochs）")
    parser.add_argument("--group-batch-size", type=int, default=32)
    parser.add_argument("--ce-batch-size", type=int, default=128)
    parser.add_argument("--ce-seq-len", type=int, default=32)
    parser.add_argument("--single-prob", type=float, default=0.50)
    parser.add_argument("--grad-accum", type=int, default=2)
    parser.add_argument("--lr", type=float, default=5e-5, help="极小微调学习率（预训练的 1/20 ~ 1/40）")
    parser.add_argument("--warmup-frac", type=float, default=0.08)
    parser.add_argument("--min-lr-ratio", type=float, default=0.1)
    parser.add_argument("--weight-decay", type=float, default=0.01)
    parser.add_argument("--grad-clip", type=float, default=1.0)
    parser.add_argument("--dropout", type=float, default=-1.0, help=">=0 时覆盖预训练 dropout")
    parser.add_argument("--max-ppl-ratio", type=float, default=1.25, help="val_ppl 相对起点最大允许漂移倍率")
    parser.add_argument("--eval-every-steps", type=int, default=0)
    parser.add_argument("--max-val-spans", type=int, default=4096)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--threads", type=int, default=0)
    parser.add_argument("--device", choices=["auto", "cpu", "cuda"], default="auto")
    parser.add_argument("--amp", choices=["auto", "none", "bf16", "fp16"], default="auto")
    return parser


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    args = build_arg_parser().parse_args()
    run_disc_training(args)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
