"""二期 §5.5 本地开源因果大模型（如 Qwen2.5-7B/14B）软标签离线打分器。

核心职责：
1. 读取 Rust `dump_disc_pool` 产出的难负例候选池 JSONL；
2. 用本地开源 HuggingFace CausalLM 对每组 Top-N 候选句批量计算精确序列对数似然：
     s_teacher(y_i) = sum_{t=0}^{L-1} log P_teacher(tok_t | anchor, tok_<t)
   （强制前置 BOS/EOS 或自定义中性锚点前缀，确保候选句第 1 个 token 同样参与概率打分，
    杜绝句首同音字如「在/再」「他/她」漏算）；
3. 支持断点续跑（`--resume`）、多候选长度分桶批处理、FP32 log-softmax 与进度统计，
   输出 `{"id": "...", "scores": [...]}` 供 `train_disc.py --teacher-scores` 消费。

说明：
- 本地开源权重（如 Apache-2.0 的 Qwen2.5-7B / 14B）可免费产出精确连续 log-prob，无商用 API ToS
  蒸馏限制与速率/费用瓶颈；
- 若另行使用外部排序器构造弱软标签（按名次与置信度分档），也可直接按 `{"id": ..., "probs": [...]}`
  格式喂给 `train_disc.py --kd-mode weak_probs`。
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path
from typing import Any, Callable

import torch
import torch.nn.functional as F


def score_encoded_sequences(
    forward_logits_fn: Callable[[torch.Tensor, torch.Tensor], torch.Tensor],
    anchor_ids: list[int],
    cand_token_lists: list[list[int]],
    pad_token_id: int,
    device: torch.device,
) -> list[float]:
    """批量计算一组已编码候选序列在给定锚点前缀后的精确序列对数似然（FP32 log_softmax）。"""
    if not cand_token_lists:
        return []
    if not anchor_ids:
        raise ValueError("anchor_ids 不能为空（至少需要 1 个 BOS/锚点 token 才能为候选首 token 打分）")

    prefix_len = len(anchor_ids)
    full_seqs = [anchor_ids + seq for seq in cand_token_lists]
    max_len = max(len(s) for s in full_seqs)
    bsz = len(full_seqs)

    input_ids = torch.full((bsz, max_len), int(pad_token_id), dtype=torch.long, device=device)
    attn_mask = torch.zeros((bsz, max_len), dtype=torch.long, device=device)
    for i, seq in enumerate(full_seqs):
        n = len(seq)
        input_ids[i, :n] = torch.tensor(seq, dtype=torch.long, device=device)
        attn_mask[i, :n] = 1

    with torch.inference_mode():
        logits = forward_logits_fn(input_ids, attn_mask)
        # shift: logits[:, t] 预测 input_ids[:, t + 1]
        shift_logits = logits[:, :-1, :].float()
        shift_labels = input_ids[:, 1:]

        # 仅统计候选正文 token（跳过锚点前缀部分与右侧 PAD）
        cand_mask = torch.zeros_like(shift_labels, dtype=torch.bool)
        for i, seq in enumerate(cand_token_lists):
            c_len = len(seq)
            if c_len > 0:
                start = prefix_len - 1
                cand_mask[i, start : start + c_len] = True

        active_logits = shift_logits[cand_mask]
        active_labels = shift_labels[cand_mask]
        if active_labels.numel() == 0:
            return [0.0] * bsz

        row_ids = torch.arange(bsz, device=device).unsqueeze(1).expand_as(shift_labels)[cand_mask]
        tok_lp = -F.cross_entropy(active_logits, active_labels, reduction="none")
        totals = torch.zeros(bsz, dtype=torch.float32, device=device)
        totals.index_add_(0, row_ids, tok_lp)

    return [round(float(x), 5) for x in totals.detach().cpu().tolist()]


def _load_completed_ids(out_path: Path) -> set[str]:
    done: set[str] = set()
    if not out_path.is_file():
        return done
    with out_path.open("r", encoding="utf-8") as f:
        for raw in f:
            line = raw.strip()
            if not line:
                continue
            try:
                row = json.loads(line)
                cid = str(row.get("id") or row.get("case_id") or "")
                if cid:
                    done.add(cid)
            except json.JSONDecodeError:
                continue
    return done


def _iter_pool_rows(pool_path: Path, top_n: int) -> list[tuple[str, list[str]]]:
    items: list[tuple[str, list[str]]] = []
    with pool_path.open("r", encoding="utf-8") as f:
        for raw in f:
            line = raw.strip()
            if not line:
                continue
            row = json.loads(line)
            cid = str(row.get("id") or row.get("case_id") or "")
            if "cands" in row:
                texts = [str(c[0]) for c in row["cands"][:top_n]]
            else:
                texts = [str(c["text"]) for c in (row.get("candidates") or [])[:top_n]]
            if cid and texts:
                items.append((cid, texts))
    return items


def run_local_scoring(args: argparse.Namespace) -> dict[str, Any]:
    try:
        from transformers import AutoModelForCausalLM, AutoTokenizer
    except ImportError as exc:
        raise RuntimeError(
            "缺少 transformers 依赖，请在 GPU 训练机安装: pip install transformers accelerate"
        ) from exc

    t0 = time.perf_counter()
    done_ids = _load_completed_ids(args.out) if args.resume else set()
    all_items = _iter_pool_rows(args.disc_pool, args.top_n)
    if args.max_groups > 0:
        all_items = all_items[: args.max_groups]
    pending = [(cid, texts) for cid, texts in all_items if cid not in done_ids]

    print(
        f"[score_teacher] 池总数={len(all_items):,}, 已跳过(resume)={len(done_ids):,}, 待打分={len(pending):,}",
        flush=True,
    )
    if not pending:
        return {"total": len(all_items), "scored": 0, "skipped_resume": len(done_ids), "elapsed_s": 0.0}

    dtype_map = {
        "bf16": torch.bfloat16,
        "fp16": torch.float16,
        "fp32": torch.float32,
    }
    if args.dtype == "auto":
        if torch.cuda.is_available():
            torch_dtype = torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16
        else:
            torch_dtype = torch.float32
    else:
        torch_dtype = dtype_map[args.dtype]

    tokenizer = AutoTokenizer.from_pretrained(args.model, trust_remote_code=args.trust_remote_code)
    model = AutoModelForCausalLM.from_pretrained(
        args.model,
        torch_dtype=torch_dtype,
        device_map="auto" if torch.cuda.is_available() else None,
        trust_remote_code=args.trust_remote_code,
    )
    model.eval()
    device = next(model.parameters()).device

    pad_id = tokenizer.pad_token_id
    if pad_id is None:
        pad_id = tokenizer.eos_token_id if tokenizer.eos_token_id is not None else 0

    if args.prompt_prefix:
        anchor_ids = tokenizer.encode(args.prompt_prefix, add_special_tokens=True)
    else:
        bos = tokenizer.bos_token_id if tokenizer.bos_token_id is not None else tokenizer.eos_token_id
        if bos is None:
            anchor_ids = tokenizer.encode("\n", add_special_tokens=False)
        else:
            anchor_ids = [int(bos)]

    def forward_logits(inp: torch.Tensor, mask: torch.Tensor) -> torch.Tensor:
        return model(input_ids=inp, attention_mask=mask, use_cache=False).logits

    args.out.parent.mkdir(parents=True, exist_ok=True)
    mode = "a" if args.resume and args.out.exists() else "w"
    scored_groups = 0
    scored_cands = 0

    # 按 batch_cands 打包发送给 GPU，最大化吞吐同时避免 OOM
    with args.out.open(mode, encoding="utf-8", newline="\n") as fout:
        idx = 0
        n_pending = len(pending)
        while idx < n_pending:
            batch_ids: list[str] = []
            batch_spans: list[tuple[int, int]] = []
            flat_tokens: list[list[int]] = []

            while idx < n_pending:
                cid, texts = pending[idx]
                enc = [tokenizer.encode(t, add_special_tokens=False) for t in texts]
                if flat_tokens and len(flat_tokens) + len(enc) > args.batch_cands:
                    break
                s = len(flat_tokens)
                flat_tokens.extend(enc)
                batch_ids.append(cid)
                batch_spans.append((s, len(flat_tokens)))
                idx += 1

            flat_scores = score_encoded_sequences(
                forward_logits_fn=forward_logits,
                anchor_ids=anchor_ids,
                cand_token_lists=flat_tokens,
                pad_token_id=int(pad_id),
                device=device,
            )
            for cid, (s, e) in zip(batch_ids, batch_spans):
                rec = {"id": cid, "scores": flat_scores[s:e]}
                fout.write(json.dumps(rec, ensure_ascii=False) + "\n")
                scored_groups += 1
                scored_cands += e - s

            if scored_groups % max(1, args.log_every) < len(batch_ids) or idx >= n_pending:
                fout.flush()
                elapsed = time.perf_counter() - t0
                cps = scored_cands / max(1e-6, elapsed)
                gps = scored_groups / max(1e-6, elapsed)
                eta = (n_pending - idx) / max(1e-6, gps)
                print(
                    f"[score_teacher] {idx:,}/{n_pending:,} groups ({gps:6.1f} grp/s, {cps:7.1f} cand/s, ETA={eta/60:.1f}m)",
                    flush=True,
                )

    elapsed = time.perf_counter() - t0
    return {
        "model": args.model,
        "total": len(all_items),
        "scored": scored_groups,
        "scored_cands": scored_cands,
        "skipped_resume": len(done_ids),
        "elapsed_s": round(elapsed, 2),
    }


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="二期 §5.5 本地开源因果大模型软标签离线打分器")
    parser.add_argument("--model", type=str, required=True, help="本地路径或 HF 模型名（如 Qwen/Qwen2.5-7B）")
    parser.add_argument("--disc-pool", type=Path, required=True, help="Rust dump_disc_pool 产出的难负例 JSONL")
    parser.add_argument("--out", type=Path, required=True, help="输出老师软标签 JSONL 路径")
    parser.add_argument("--top-n", type=int, default=16)
    parser.add_argument("--batch-cands", type=int, default=256, help="每次前向打包的最大候选条数")
    parser.add_argument("--prompt-prefix", type=str, default="", help="可选统一前缀文本（留空则自动前置单 BOS/EOS token）")
    parser.add_argument("--dtype", choices=["auto", "bf16", "fp16", "fp32"], default="auto")
    parser.add_argument("--trust-remote-code", action="store_true")
    parser.add_argument("--resume", action="store_true", help="断点续跑，跳过输出文件中已存在的 id")
    parser.add_argument("--max-groups", type=int, default=0, help="调试截断组数（0=全量）")
    parser.add_argument("--log-every", type=int, default=500)
    args = parser.parse_args()

    rep = run_local_scoring(args)
    print(f"[score_teacher] 完成: {json.dumps(rep, ensure_ascii=False)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
