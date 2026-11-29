"""字级神经语言模型 CPU 训练入口（memmap 句子流采样 + 定期离线 Trie 重排钩子 + 完整可复现头）。"""

from __future__ import annotations

import argparse
import json
import math
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn.functional as F

sys.path.insert(0, str(Path(__file__).resolve().parent))

import decontaminate
import models
import rerank_eval
from vocab import BOS_ID, CharVocab, EOS_ID, PAD_ID


class MemmapSpanCorpus:
    """基于 np.memmap 只读映射 prepare_corpus.py 产出的 tokens/offsets/line_ids。"""

    def __init__(self, data_dir: Path, split: str) -> None:
        tok_path = data_dir / f"{split}_tokens.bin"
        off_path = data_dir / f"{split}_offsets.bin"
        lid_path = data_dir / f"{split}_line_ids.bin"
        if not tok_path.exists() or not off_path.exists() or not lid_path.exists():
            raise FileNotFoundError(f"缺少 {split} 二进制数据集文件于 {data_dir}")

        self.offsets = np.memmap(off_path, dtype="<u8", mode="r")
        self.num_spans = int(len(self.offsets) - 1)
        if self.num_spans <= 0:
            mm = getattr(self.offsets, "_mmap", None)
            if mm is not None:
                mm.close()
            self.offsets = None  # type: ignore[assignment]
            raise ValueError(f"{split} 切分片段数为 0")
        self.tokens = np.memmap(tok_path, dtype="<u2", mode="r")
        self.line_ids = np.memmap(lid_path, dtype="<u4", mode="r")

    def close(self) -> None:
        for arr_name in ("tokens", "offsets", "line_ids"):
            arr = getattr(self, arr_name, None)
            if arr is not None:
                mm = getattr(arr, "_mmap", None)
                if mm is not None:
                    mm.close()
                setattr(self, arr_name, None)

    def sample_batch(
        self,
        rng: np.random.Generator,
        batch_size: int,
        seq_len: int,
        single_prob: float = 0.50,
    ) -> tuple[torch.Tensor, torch.Tensor, int]:
        win_len = seq_len + 1
        buf = np.zeros((batch_size, win_len), dtype=np.int64)
        start_idxs = rng.integers(0, self.num_spans, size=batch_size, endpoint=False)
        is_single = rng.random(batch_size) < single_prob

        toks = self.tokens
        offs = self.offsets
        lids = self.line_ids
        n_spans = self.num_spans

        for b in range(batch_size):
            i = int(start_idxs[b])
            pos = 0
            buf[b, pos] = BOS_ID
            pos += 1

            s = int(offs[i])
            e = int(offs[i + 1])
            n_take = min(e - s, win_len - pos)
            if n_take > 0:
                buf[b, pos : pos + n_take] = toks[s : s + n_take]
                pos += n_take
            if pos < win_len:
                buf[b, pos] = EOS_ID
                pos += 1

            if not is_single[b]:
                base_lid = int(lids[i])
                j = i
                while pos < win_len:
                    nxt = j + 1
                    if nxt >= n_spans or int(lids[nxt]) != base_lid:
                        break
                    j = nxt
                    buf[b, pos] = BOS_ID
                    pos += 1
                    if pos >= win_len:
                        break
                    sj = int(offs[j])
                    ej = int(offs[j + 1])
                    n_take = min(ej - sj, win_len - pos)
                    if n_take > 0:
                        buf[b, pos : pos + n_take] = toks[sj : sj + n_take]
                        pos += n_take
                    if pos < win_len:
                        buf[b, pos] = EOS_ID
                        pos += 1

        x_np = buf[:, :-1].copy()
        y_np = buf[:, 1:].copy()
        real_tokens = int((y_np != PAD_ID).sum())
        return torch.from_numpy(x_np), torch.from_numpy(y_np), real_tokens


def build_val_batches(
    val_corpus: MemmapSpanCorpus,
    seq_len: int,
    max_spans: int = 4096,
    batch_size: int = 128,
) -> list[tuple[torch.Tensor, torch.Tensor, int]]:
    n_use = min(val_corpus.num_spans, max_spans)
    win_len = seq_len + 1
    batches: list[tuple[torch.Tensor, torch.Tensor, int]] = []
    for start in range(0, n_use, batch_size):
        end = min(n_use, start + batch_size)
        bs = end - start
        buf = np.zeros((bs, win_len), dtype=np.int64)
        for row_i, span_i in enumerate(range(start, end)):
            pos = 0
            buf[row_i, pos] = BOS_ID
            pos += 1
            s = int(val_corpus.offsets[span_i])
            e = int(val_corpus.offsets[span_i + 1])
            n_take = min(e - s, win_len - pos)
            if n_take > 0:
                buf[row_i, pos : pos + n_take] = val_corpus.tokens[s : s + n_take]
                pos += n_take
            if pos < win_len:
                buf[row_i, pos] = EOS_ID
        x_np = buf[:, :-1].copy()
        y_np = buf[:, 1:].copy()
        non_pad = int((y_np != PAD_ID).sum())
        batches.append((torch.from_numpy(x_np), torch.from_numpy(y_np), non_pad))
    return batches


def compute_active_ce_loss(
    model: torch.nn.Module,
    x: torch.Tensor,
    y: torch.Tensor,
    reduction: str = "mean",
) -> tuple[torch.Tensor, int]:
    """裁剪 batch 右侧全 PAD 列，并仅对非 PAD 目标位置计算全字表投影与交叉熵。"""
    active_cols = (y != PAD_ID).any(dim=0)
    if bool(active_cols.any().item()):
        last_col = int(torch.nonzero(active_cols, as_tuple=False)[-1].item()) + 1
        x = x[:, :last_col]
        y = y[:, :last_col]

    hidden_out = model.forward_hidden(x)
    h_norm = hidden_out[0] if isinstance(hidden_out, tuple) else hidden_out
    mask = y != PAD_ID
    h_act = h_norm[mask]
    y_act = y[mask]
    n_act = int(y_act.numel())
    if n_act == 0:
        return h_norm.sum() * 0.0, 0
    logits = F.linear(h_act, model.emb.weight, model.out_bias)
    loss = F.cross_entropy(logits, y_act, reduction=reduction)
    return loss, n_act


def evaluate_val_ppl(
    model: torch.nn.Module,
    val_batches: list[tuple[torch.Tensor, torch.Tensor, int]],
) -> tuple[float, float]:
    was_training = model.training
    model.eval()
    total_nll = 0.0
    total_toks = 0
    try:
        with torch.inference_mode():
            for x, y, _ in val_batches:
                nll, n_act = compute_active_ce_loss(model, x, y, reduction="sum")
                total_nll += float(nll.item())
                total_toks += n_act
    finally:
        if was_training:
            model.train()
    if total_toks == 0:
        return 0.0, 1.0
    avg_loss = total_nll / total_toks
    ppl = math.exp(min(20.0, avg_loss))
    return avg_loss, ppl


def get_git_commit() -> str:
    try:
        root = Path(__file__).resolve().parents[2]
        out = subprocess.check_output(["git", "rev-parse", "--short", "HEAD"], cwd=str(root), stderr=subprocess.DEVNULL)
        return out.decode("utf-8", errors="ignore").strip() or "unknown"
    except Exception:
        return "unknown"


def lr_at_progress(base_lr: float, progress: float, warmup_frac: float = 0.05) -> float:
    p = min(1.0, max(0.0, progress))
    if p < warmup_frac:
        scale = max(0.05, p / max(1e-6, warmup_frac))
    else:
        cos_t = (p - warmup_frac) / max(1e-6, 1.0 - warmup_frac)
        scale = 0.1 + 0.9 * 0.5 * (1.0 + math.cos(math.pi * cos_t))
    return base_lr * scale


def make_optimizer(model: torch.nn.Module, lr: float, weight_decay: float = 0.01) -> torch.optim.AdamW:
    decay_params: list[torch.nn.Parameter] = []
    nodecay_params: list[torch.nn.Parameter] = []
    for name, param in model.named_parameters():
        if not param.requires_grad:
            continue
        if param.ndim < 2 or name.endswith(".bias") or name == "out_bias":
            nodecay_params.append(param)
        else:
            decay_params.append(param)
    return torch.optim.AdamW(
        [
            {"params": decay_params, "weight_decay": weight_decay},
            {"params": nodecay_params, "weight_decay": 0.0},
        ],
        lr=lr,
        betas=(0.9, 0.95),
    )


def save_checkpoint(
    path: Path,
    model: torch.nn.Module,
    config: dict[str, Any],
    train_args: dict[str, Any],
    git_commit: str,
    seed: int,
    vocab_sha256: str,
    corpus_manifest_sha256: str,
    decontamination: dict[str, Any],
    tokens_seen: int,
    step: int,
    val_loss: float,
    val_ppl: float,
    eval_metrics: dict[str, Any],
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "schema_version": 1,
        "git_commit": git_commit,
        "seed": seed,
        "config": config,
        "train_args": train_args,
        "vocab_sha256": vocab_sha256,
        "corpus_manifest_sha256": corpus_manifest_sha256,
        "decontamination": decontamination,
        "tokens_seen": int(tokens_seen),
        "step": int(step),
        "val_loss": float(val_loss),
        "val_ppl": float(val_ppl),
        "eval_metrics": eval_metrics,
        "model_state_dict": model.state_dict(),
    }
    torch.save(payload, path)


def run_training(args: argparse.Namespace) -> dict[str, Any]:
    torch.set_num_threads(args.threads)
    torch.manual_seed(args.seed)
    np_rng = np.random.default_rng(args.seed)

    vocab = CharVocab.load(args.vocab)
    manifest_path = args.data_dir / "corpus_manifest.json"
    if not manifest_path.exists():
        raise FileNotFoundError(f"缺少语料清单: {manifest_path}")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("vocab_sha256") != vocab.vocab_sha256:
        raise ValueError(
            f"词表哈希不一致: vocab={vocab.vocab_sha256}, corpus_manifest={manifest.get('vocab_sha256')}"
        )
    manifest_sha = decontaminate.sha256_file(manifest_path)

    train_corpus: MemmapSpanCorpus | None = None
    val_corpus: MemmapSpanCorpus | None = None
    try:
        train_corpus = MemmapSpanCorpus(args.data_dir, "train")
        val_corpus = MemmapSpanCorpus(args.data_dir, "val")
        return _run_training_inner(args, vocab, manifest, manifest_sha, train_corpus, val_corpus, np_rng)
    finally:
        if train_corpus is not None:
            train_corpus.close()
        if val_corpus is not None:
            val_corpus.close()


def _run_training_inner(
    args: argparse.Namespace,
    vocab: CharVocab,
    manifest: dict[str, Any],
    manifest_sha: str,
    train_corpus: MemmapSpanCorpus,
    val_corpus: MemmapSpanCorpus,
    np_rng: np.random.Generator,
) -> dict[str, Any]:
    val_batches = build_val_batches(val_corpus, seq_len=args.seq_len, max_spans=args.max_val_spans, batch_size=128)

    model_cfg: dict[str, Any] = {
        "arch": args.arch,
        "vocab_size": vocab.vocab_size,
        "d_model": args.d_model,
        "num_layers": args.num_layers,
        "dropout": args.dropout,
    }
    if args.arch in {"transformer", "tf"}:
        model_cfg["n_heads"] = args.n_heads
        model_cfg["max_len"] = max(64, args.seq_len + 16)

    model = models.build_model(model_cfg)
    n_params = models.count_parameters(model)
    opt = make_optimizer(model, lr=args.lr, weight_decay=0.01)
    git_commit = get_git_commit()

    train_args_meta = {
        "seq_len": args.seq_len,
        "batch_size": args.batch_size,
        "target_tokens": args.tokens,
        "lr": args.lr,
        "single_prob": args.single_prob,
        "threads": args.threads,
        "top_n": args.top_n,
    }

    args.out_dir.mkdir(parents=True, exist_ok=True)
    history_path = args.out_dir / "history.jsonl"
    if history_path.exists():
        history_path.unlink()

    print(
        f"启动训练: arch={args.arch}, d={args.d_model}, L={args.num_layers}, params={n_params:,}, "
        f"vocab={vocab.vocab_size}, tokens_budget={args.tokens:,}, threads={args.threads}, seed={args.seed}",
        flush=True,
    )

    tokens_seen = 0
    step = 0
    running_loss = 0.0
    running_toks = 0
    next_eval_tokens = args.eval_every_tokens
    t_start = time.perf_counter()
    t_last_log = t_start
    best_score: tuple[int, int, float] | None = None
    best_record: dict[str, Any] | None = None
    eval_records: list[dict[str, Any]] = []

    def do_eval_checkpoint(tag: str) -> dict[str, Any]:
        val_loss, val_ppl = evaluate_val_ppl(model, val_batches)
        eval_metrics: dict[str, Any] = {}
        for nb_idx, nb_path in enumerate(args.eval_nbest):
            res = rerank_eval.evaluate_rerank(
                model=model,
                vocab=vocab,
                nbest_path=nb_path,
                top_n=args.top_n,
                t0_perm_map_path=args.t0_perm_map,
                t0_report_path=args.t0_report,
            )
            key = nb_path.parent.name if nb_path.parent.name else f"eval_{nb_idx}"
            eval_metrics[key] = res

        elapsed = time.perf_counter() - t_start
        record = {
            "tag": tag,
            "step": step,
            "tokens_seen": tokens_seen,
            "elapsed_s": round(elapsed, 2),
            "val_loss": round(val_loss, 5),
            "val_ppl": round(val_ppl, 3),
            "eval": eval_metrics,
        }
        with history_path.open("a", encoding="utf-8") as hf:
            hf.write(json.dumps(record, ensure_ascii=False) + "\n")
        eval_records.append(record)

        primary_key = next(iter(eval_metrics.keys()), None)
        if primary_key is not None:
            pm = eval_metrics[primary_key]
            oof = pm["oof"]
            fb = pm["full_best"]
            pnn = pm.get("pure_nn", {})
            dom_ppl = pm.get("domain_char_ppl", {})
            ppl_bits = ""
            if "news_knowledge" in dom_ppl or "daily_chat" in dom_ppl:
                ppl_bits = f" | domPPL news={dom_ppl.get('news_knowledge', 0.0):.1f}/chat={dom_ppl.get('daily_chat', 0.0):.1f}"
            pnn_str = f" PureNN={pnn['nn_top1_pct']:.1f}%" if "nn_top1_pct" in pnn else ""
            t0_str = ""
            if pm.get("t0_subset") is not None:
                so = pm["t0_subset"]["oof"]
                t0_str = f" | T0_150 OOF={so['nn_top1_pct']:.2f}% (rec={so.get('t0_gap_recovery_pct', 0.0):.1f}%)"
            print(
                f"[EVAL {elapsed:6.1f}s] step={step:,} tok={tokens_seen:,} | val_ppl={val_ppl:.2f}{ppl_bits} | "
                f"{primary_key}: OOF={oof['nn_top1_pct']:.2f}% (b={oof['improved']}/c={oof['regressed']}, "
                f"p={oof['mcnemar']['p_exact']:.3g}, pool_rec={oof['pool_ceiling_recovery_pct']:.1f}%) "
                f"| best_w={pm['best_w']} ({fb['nn_top1_pct']:.2f}%){pnn_str}{t0_str}",
                flush=True,
            )
            score_key = (int(oof["nn_hits"]), int(fb["nn_hits"]), -float(val_ppl))
        else:
            print(f"[EVAL {elapsed:6.1f}s] step={step:,} tok={tokens_seen:,} | val_ppl={val_ppl:.2f}", flush=True)
            score_key = (0, 0, -float(val_ppl))

        nonlocal best_score, best_record
        if best_score is None or score_key > best_score:
            best_score = score_key
            best_record = record
            save_checkpoint(
                path=args.out_dir / "best.pt",
                model=model,
                config=model_cfg,
                train_args=train_args_meta,
                git_commit=git_commit,
                seed=args.seed,
                vocab_sha256=vocab.vocab_sha256,
                corpus_manifest_sha256=manifest_sha,
                decontamination=manifest.get("decontamination", {}),
                tokens_seen=tokens_seen,
                step=step,
                val_loss=val_loss,
                val_ppl=val_ppl,
                eval_metrics=eval_metrics,
            )
        return record

    while tokens_seen < args.tokens:
        step += 1
        cur_lr = lr_at_progress(args.lr, tokens_seen / args.tokens, warmup_frac=0.06)
        for pg in opt.param_groups:
            pg["lr"] = cur_lr

        x, y, real_toks = train_corpus.sample_batch(
            np_rng,
            batch_size=args.batch_size,
            seq_len=args.seq_len,
            single_prob=args.single_prob,
        )
        loss, _ = compute_active_ce_loss(model, x, y, reduction="mean")

        if not torch.isfinite(loss):
            raise FloatingPointError(f"训练 loss 出现非有限值: step={step}, tokens={tokens_seen}, loss={loss.item()}")

        opt.zero_grad(set_to_none=True)
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
        opt.step()

        tokens_seen += real_toks
        running_loss += float(loss.item()) * real_toks
        running_toks += real_toks

        if step % args.log_every_steps == 0:
            now = time.perf_counter()
            dt = max(1e-6, now - t_start)
            avg_loss = running_loss / max(1, running_toks)
            tok_s = tokens_seen / dt
            print(
                f"[TRAIN {dt:6.1f}s] step={step:,} tok={tokens_seen:,}/{args.tokens:,} "
                f"loss={avg_loss:.4f} lr={cur_lr:.2e} speed={tok_s:,.0f} tok/s",
                flush=True,
            )
            running_loss = 0.0
            running_toks = 0
            t_last_log = now

        if tokens_seen >= next_eval_tokens and tokens_seen < args.tokens:
            do_eval_checkpoint(f"step_{step}")
            while next_eval_tokens <= tokens_seen:
                next_eval_tokens += args.eval_every_tokens

    final_rec = do_eval_checkpoint("final")
    save_checkpoint(
        path=args.out_dir / "last.pt",
        model=model,
        config=model_cfg,
        train_args=train_args_meta,
        git_commit=git_commit,
        seed=args.seed,
        vocab_sha256=vocab.vocab_sha256,
        corpus_manifest_sha256=manifest_sha,
        decontamination=manifest.get("decontamination", {}),
        tokens_seen=tokens_seen,
        step=step,
        val_loss=final_rec["val_loss"],
        val_ppl=final_rec["val_ppl"],
        eval_metrics=final_rec["eval"],
    )

    total_dt = time.perf_counter() - t_start
    summary = {
        "git_commit": git_commit,
        "config": model_cfg,
        "params": n_params,
        "tokens_seen": tokens_seen,
        "steps": step,
        "elapsed_s": round(total_dt, 2),
        "avg_tok_per_s": round(tokens_seen / max(1e-6, total_dt), 1),
        "best_eval": best_record,
        "final_eval": final_rec,
        "history": eval_records,
    }
    (args.out_dir / "summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"训练结束: 总耗时 {total_dt:.1f}s, 均值速度 {summary['avg_tok_per_s']:,.0f} tok/s, 产物位于 {args.out_dir}")
    return summary


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="训练字级神经语言模型并周期性执行离线重排验证")
    parser.add_argument("--data-dir", type=Path, required=True, help="prepare_corpus.py 输出目录")
    parser.add_argument("--vocab", type=Path, required=True, help="vocab.json 路径")
    parser.add_argument("--out-dir", type=Path, required=True, help="checkpoint 与日志输出目录")
    parser.add_argument("--arch", choices=["gru", "transformer", "tf"], required=True)
    parser.add_argument("--d-model", type=int, default=128)
    parser.add_argument("--num-layers", type=int, default=1)
    parser.add_argument("--n-heads", type=int, default=4)
    parser.add_argument("--dropout", type=float, default=0.05)
    parser.add_argument("--seq-len", type=int, default=32)
    parser.add_argument("--batch-size", type=int, default=128)
    parser.add_argument("--tokens", type=int, required=True, help="目标训练真实 token 数（不含 PAD）")
    parser.add_argument("--lr", type=float, default=3e-3)
    parser.add_argument("--single-prob", type=float, default=0.50, help="冷启动独立单句采样概率")
    parser.add_argument("--eval-every-tokens", type=int, default=2_500_000)
    parser.add_argument("--max-val-spans", type=int, default=4096)
    parser.add_argument("--eval-nbest", nargs="*", type=Path, default=[], help="定期评测的 nbest.jsonl 路径列表")
    parser.add_argument("--top-n", type=int, default=16)
    parser.add_argument("--t0-perm-map", type=Path, default=None)
    parser.add_argument("--t0-report", type=Path, default=None)
    parser.add_argument("--log-every-steps", type=int, default=100)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--threads", type=int, default=6)
    args = parser.parse_args()

    run_training(args)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
