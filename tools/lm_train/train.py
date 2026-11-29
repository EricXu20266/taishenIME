"""字级神经语言模型训练入口（支持单/多域动态配比采样、CUDA/AMP、预取、断点续训与离线 Trie 重排）。"""

from __future__ import annotations

import argparse
import json
import math
import queue
import subprocess
import sys
import threading
import time
from contextlib import nullcontext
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

    def fill_row(self, buf_row: np.ndarray, span_idx: int, is_single: bool, win_len: int) -> None:
        toks = self.tokens
        offs = self.offsets
        lids = self.line_ids
        n_spans = self.num_spans

        pos = 0
        buf_row[pos] = BOS_ID
        pos += 1

        s = int(offs[span_idx])
        e = int(offs[span_idx + 1])
        n_take = min(e - s, win_len - pos)
        if n_take > 0:
            buf_row[pos : pos + n_take] = toks[s : s + n_take]
            pos += n_take
        if pos < win_len:
            buf_row[pos] = EOS_ID
            pos += 1

        if not is_single:
            base_lid = int(lids[span_idx])
            j = span_idx
            while pos < win_len:
                nxt = j + 1
                if nxt >= n_spans or int(lids[nxt]) != base_lid:
                    break
                j = nxt
                buf_row[pos] = BOS_ID
                pos += 1
                if pos >= win_len:
                    break
                sj = int(offs[j])
                ej = int(offs[j + 1])
                n_take = min(ej - sj, win_len - pos)
                if n_take > 0:
                    buf_row[pos : pos + n_take] = toks[sj : sj + n_take]
                    pos += n_take
                if pos < win_len:
                    buf_row[pos] = EOS_ID
                    pos += 1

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

        for b in range(batch_size):
            self.fill_row(buf[b], int(start_idxs[b]), bool(is_single[b]), win_len)

        x_np = buf[:, :-1].copy()
        y_np = buf[:, 1:].copy()
        real_tokens = int((y_np != PAD_ID).sum())
        return torch.from_numpy(x_np), torch.from_numpy(y_np), real_tokens


class MultiDomainSpanCorpus:
    """按给定概率权重动态采样多域 MemmapSpanCorpus。"""

    def __init__(
        self,
        domain_corpora: dict[str, MemmapSpanCorpus],
        domain_weights: dict[str, float],
    ) -> None:
        if not domain_corpora:
            raise ValueError("多域语料字典不能为空")
        self.names = list(domain_corpora.keys())
        self.corpora = [domain_corpora[k] for k in self.names]
        raw_w = [float(domain_weights[k]) for k in self.names]
        tot_w = sum(raw_w)
        if tot_w <= 0.0 or any(w < 0.0 for w in raw_w):
            raise ValueError(f"非法多域采样权重: {domain_weights}")
        self.probs = np.array([w / tot_w for w in raw_w], dtype=np.float64)
        self.weights = {name: float(p) for name, p in zip(self.names, self.probs)}

    def close(self) -> None:
        for corp in self.corpora:
            corp.close()

    def sample_batch(
        self,
        rng: np.random.Generator,
        batch_size: int,
        seq_len: int,
        single_prob: float = 0.50,
    ) -> tuple[torch.Tensor, torch.Tensor, int]:
        win_len = seq_len + 1
        buf = np.zeros((batch_size, win_len), dtype=np.int64)
        dom_choices = rng.choice(len(self.corpora), size=batch_size, p=self.probs)
        unit_u = rng.random(batch_size)
        is_single = rng.random(batch_size) < single_prob

        for b in range(batch_size):
            corp = self.corpora[int(dom_choices[b])]
            span_idx = min(corp.num_spans - 1, int(unit_u[b] * corp.num_spans))
            corp.fill_row(buf[b], span_idx, bool(is_single[b]), win_len)

        x_np = buf[:, :-1].copy()
        y_np = buf[:, 1:].copy()
        real_tokens = int((y_np != PAD_ID).sum())
        return torch.from_numpy(x_np), torch.from_numpy(y_np), real_tokens


class _DeterministicBatchPrefetcher:
    """单后台线程确定性预取器（严格保持与同步 sample_batch 一致的 batch 序列）。"""

    def __init__(
        self,
        corpus: MemmapSpanCorpus | MultiDomainSpanCorpus,
        rng: np.random.Generator,
        batch_size: int,
        seq_len: int,
        single_prob: float,
        prefetch_count: int,
        pin_memory: bool,
    ) -> None:
        self.corpus = corpus
        self.rng = rng
        self.batch_size = batch_size
        self.seq_len = seq_len
        self.single_prob = single_prob
        self.pin_memory = pin_memory
        self.prefetch_count = max(0, int(prefetch_count))
        self._q: queue.Queue[tuple[torch.Tensor, torch.Tensor, int] | BaseException] | None = None
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None

        if self.prefetch_count > 0:
            self._q = queue.Queue(maxsize=self.prefetch_count)
            self._thread = threading.Thread(target=self._worker, daemon=True)
            self._thread.start()

    def _worker(self) -> None:
        assert self._q is not None
        try:
            while not self._stop.is_set():
                x, y, real_toks = self.corpus.sample_batch(
                    self.rng,
                    batch_size=self.batch_size,
                    seq_len=self.seq_len,
                    single_prob=self.single_prob,
                )
                if self.pin_memory:
                    x = x.pin_memory()
                    y = y.pin_memory()
                item = (x, y, real_toks)
                while not self._stop.is_set():
                    try:
                        self._q.put(item, timeout=0.05)
                        break
                    except queue.Full:
                        continue
        except BaseException as exc:  # noqa: BLE001
            try:
                self._q.put(exc, timeout=0.2)
            except queue.Full:
                pass

    def next_batch(self) -> tuple[torch.Tensor, torch.Tensor, int]:
        if self._q is None:
            x, y, real_toks = self.corpus.sample_batch(
                self.rng,
                batch_size=self.batch_size,
                seq_len=self.seq_len,
                single_prob=self.single_prob,
            )
            if self.pin_memory:
                x = x.pin_memory()
                y = y.pin_memory()
            return x, y, real_toks
        item = self._q.get()
        if isinstance(item, BaseException):
            raise item
        return item

    def close(self) -> None:
        self._stop.set()
        if self._q is not None:
            while not self._q.empty():
                try:
                    self._q.get_nowait()
                except queue.Empty:
                    break
        if self._thread is not None:
            self._thread.join(timeout=2.0)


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

    raw_model = getattr(model, "_orig_mod", model)
    hidden_out = model.forward_hidden(x)
    h_norm = hidden_out[0] if isinstance(hidden_out, tuple) else hidden_out
    mask = y != PAD_ID
    h_act = h_norm[mask]
    y_act = y[mask]
    n_act = int(y_act.numel())
    if n_act == 0:
        return h_norm.sum() * 0.0, 0
    logits = F.linear(h_act, raw_model.emb.weight, raw_model.out_bias)
    loss = F.cross_entropy(logits.float(), y_act, reduction=reduction)
    return loss, n_act


def evaluate_val_ppl(
    model: torch.nn.Module,
    val_batches: list[tuple[torch.Tensor, torch.Tensor, int]],
    device: torch.device | None = None,
) -> tuple[float, float]:
    was_training = model.training
    model.eval()
    dev = device or next(model.parameters()).device
    total_nll = 0.0
    total_toks = 0
    try:
        with torch.inference_mode(), torch.amp.autocast(device_type=dev.type, enabled=False):
            for x, y, _ in val_batches:
                xd = x.to(dev, non_blocking=dev.type == "cuda")
                yd = y.to(dev, non_blocking=dev.type == "cuda")
                nll, n_act = compute_active_ce_loss(model, xd, yd, reduction="sum")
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


def lr_at_progress(
    base_lr: float,
    progress: float,
    warmup_frac: float = 0.05,
    min_lr_ratio: float = 0.1,
) -> float:
    p = min(1.0, max(0.0, progress))
    if p < warmup_frac:
        scale = max(0.05, p / max(1e-6, warmup_frac))
    else:
        cos_t = (p - warmup_frac) / max(1e-6, 1.0 - warmup_frac)
        scale = min_lr_ratio + (1.0 - min_lr_ratio) * 0.5 * (1.0 + math.cos(math.pi * cos_t))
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


def _clean_cpu_state_dict(model: torch.nn.Module) -> dict[str, torch.Tensor]:
    raw_model = getattr(model, "_orig_mod", model)
    return {k: v.detach().cpu() for k, v in raw_model.state_dict().items()}


def save_checkpoint(
    path: Path,
    model: torch.nn.Module,
    config: dict[str, Any],
    train_args: dict[str, Any],
    git_commit: str,
    seed: int,
    vocab_sha256: str,
    corpus_manifest_sha256: str | dict[str, str],
    decontamination: dict[str, Any],
    tokens_seen: int,
    step: int,
    val_loss: float,
    val_ppl: float,
    eval_metrics: dict[str, Any],
    domain_weights: dict[str, float] | None = None,
    val_ppl_by_domain: dict[str, float] | None = None,
    resume_state: dict[str, Any] | None = None,
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    payload: dict[str, Any] = {
        "schema_version": 2,
        "git_commit": git_commit,
        "seed": seed,
        "config": config,
        "train_args": train_args,
        "vocab_sha256": vocab_sha256,
        "corpus_manifest_sha256": corpus_manifest_sha256,
        "domain_weights": domain_weights,
        "decontamination": decontamination,
        "tokens_seen": int(tokens_seen),
        "step": int(step),
        "val_loss": float(val_loss),
        "val_ppl": float(val_ppl),
        "val_ppl_by_domain": val_ppl_by_domain,
        "eval_metrics": eval_metrics,
        "model_state_dict": _clean_cpu_state_dict(model),
    }
    if resume_state is not None:
        payload["resume_state"] = resume_state
    torch.save(payload, path)


def _parse_domain_specs(
    domain_dirs_args: list[str] | None,
    domain_weights_arg: str | None,
) -> tuple[dict[str, Path], dict[str, float]]:
    if not domain_dirs_args:
        raise ValueError("必须提供 --domain-dirs NAME=PATH")
    dirs: dict[str, Path] = {}
    for item in domain_dirs_args:
        if "=" not in item:
            raise ValueError(f"--domain-dirs 格式必须为 NAME=PATH，实得 {item!r}")
        name, raw_path = item.split("=", 1)
        name = name.strip()
        if not name or name in dirs:
            raise ValueError(f"非法的或重复的域名: {name!r}")
        dirs[name] = Path(raw_path.strip())

    if not domain_weights_arg:
        weights = {k: 1.0 / len(dirs) for k in dirs}
    else:
        weights = {}
        for part in domain_weights_arg.split(","):
            part = part.strip()
            if not part:
                continue
            if "=" not in part:
                raise ValueError(f"--domain-weights 格式必须为 NAME=W,NAME=W，实得 {part!r}")
            name, w_str = part.split("=", 1)
            name = name.strip()
            if name not in dirs:
                raise ValueError(f"--domain-weights 中的域 {name!r} 未在 --domain-dirs 中声明")
            weights[name] = float(w_str)
        for name in dirs:
            if name not in weights:
                raise ValueError(f"--domain-weights 缺少域 {name!r}")
    return dirs, weights


def _resolve_device_and_amp(args: argparse.Namespace) -> tuple[torch.device, str, torch.dtype | None]:
    req_dev = getattr(args, "device", "auto")
    dev_str = ("cuda" if torch.cuda.is_available() else "cpu") if req_dev == "auto" else req_dev
    if dev_str == "cuda" and not torch.cuda.is_available():
        raise RuntimeError("请求 --device cuda 但当前环境无可用 CUDA GPU")
    device = torch.device(dev_str)

    req_amp = getattr(args, "amp", "auto")
    if device.type == "cpu" or req_amp == "none":
        return device, "none", None
    if req_amp == "auto":
        if torch.cuda.is_bf16_supported():
            return device, "bf16", torch.bfloat16
        return device, "fp16", torch.float16
    if req_amp == "bf16":
        return device, "bf16", torch.bfloat16
    if req_amp == "fp16":
        return device, "fp16", torch.float16
    raise ValueError(f"未知 AMP 模式: {req_amp!r}")


def _merge_decontam_manifests(manifests: dict[str, dict[str, Any]]) -> dict[str, Any]:
    return {
        "by_domain": {k: m.get("decontamination", {}) for k, m in manifests.items()},
        "lines_removed_total": sum(
            int(m.get("decontamination", {}).get("lines_removed_total", 0)) for m in manifests.values()
        ),
    }


def run_training(args: argparse.Namespace) -> dict[str, Any]:
    threads = int(getattr(args, "threads", 6))
    torch.set_num_threads(threads)
    torch.manual_seed(args.seed)
    np_rng = np.random.default_rng(args.seed)

    vocab = CharVocab.load(args.vocab)
    domain_dirs_args = getattr(args, "domain_dirs", None)
    data_dir = getattr(args, "data_dir", None)

    if domain_dirs_args and data_dir is not None:
        raise ValueError("--data-dir 与 --domain-dirs 不能同时使用")
    if not domain_dirs_args and data_dir is None:
        raise ValueError("必须提供 --data-dir 或 --domain-dirs")

    train_corpora_to_close: list[MemmapSpanCorpus] = []
    val_corpora: dict[str, MemmapSpanCorpus] = {}
    domain_weights: dict[str, float] | None = None
    manifest_shas: str | dict[str, str]
    decontam_meta: dict[str, Any]

    try:
        if domain_dirs_args:
            dom_paths, dom_weights_raw = _parse_domain_specs(
                domain_dirs_args, getattr(args, "domain_weights", None)
            )
            manifests: dict[str, dict[str, Any]] = {}
            sha_map: dict[str, str] = {}
            tr_map: dict[str, MemmapSpanCorpus] = {}
            for name, dpath in dom_paths.items():
                mp = dpath / "corpus_manifest.json"
                if not mp.exists():
                    raise FileNotFoundError(f"缺少域 {name} 语料清单: {mp}")
                m = json.loads(mp.read_text(encoding="utf-8"))
                if m.get("vocab_sha256") != vocab.vocab_sha256:
                    raise ValueError(
                        f"域 {name} 词表哈希不一致: vocab={vocab.vocab_sha256}, manifest={m.get('vocab_sha256')}"
                    )
                manifests[name] = m
                sha_map[name] = decontaminate.sha256_file(mp)
                tc = MemmapSpanCorpus(dpath, "train")
                vc = MemmapSpanCorpus(dpath, "val")
                tr_map[name] = tc
                val_corpora[name] = vc
                train_corpora_to_close.append(tc)
            train_corpus: MemmapSpanCorpus | MultiDomainSpanCorpus = MultiDomainSpanCorpus(tr_map, dom_weights_raw)
            domain_weights = dict(train_corpus.weights)
            manifest_shas = sha_map
            decontam_meta = _merge_decontam_manifests(manifests)
        else:
            assert data_dir is not None
            manifest_path = data_dir / "corpus_manifest.json"
            if not manifest_path.exists():
                raise FileNotFoundError(f"缺少语料清单: {manifest_path}")
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            if manifest.get("vocab_sha256") != vocab.vocab_sha256:
                raise ValueError(
                    f"词表哈希不一致: vocab={vocab.vocab_sha256}, corpus_manifest={manifest.get('vocab_sha256')}"
                )
            manifest_shas = decontaminate.sha256_file(manifest_path)
            decontam_meta = manifest.get("decontamination", {})
            tc = MemmapSpanCorpus(data_dir, "train")
            vc = MemmapSpanCorpus(data_dir, "val")
            train_corpora_to_close.append(tc)
            val_corpora["default"] = vc
            train_corpus = tc

        return _run_training_inner(
            args=args,
            vocab=vocab,
            manifest_sha=manifest_shas,
            decontamination=decontam_meta,
            domain_weights=domain_weights,
            train_corpus=train_corpus,
            val_corpora=val_corpora,
            np_rng=np_rng,
        )
    finally:
        for tc in train_corpora_to_close:
            tc.close()
        for vc in val_corpora.values():
            vc.close()


def _run_training_inner(
    args: argparse.Namespace,
    vocab: CharVocab,
    manifest_sha: str | dict[str, str],
    decontamination: dict[str, Any],
    domain_weights: dict[str, float] | None,
    train_corpus: MemmapSpanCorpus | MultiDomainSpanCorpus,
    val_corpora: dict[str, MemmapSpanCorpus],
    np_rng: np.random.Generator,
) -> dict[str, Any]:
    device, amp_mode, amp_dtype = _resolve_device_and_amp(args)
    grad_accum = max(1, int(getattr(args, "grad_accum", 1)))
    warmup_frac = float(getattr(args, "warmup_frac", 0.05))
    weight_decay = float(getattr(args, "weight_decay", 0.01))
    min_lr_ratio = float(getattr(args, "min_lr_ratio", 0.1))
    use_compile = bool(getattr(args, "compile", False))
    prefetch_req = getattr(args, "prefetch", -1)
    prefetch = (4 if device.type == "cuda" else 0) if prefetch_req < 0 else int(prefetch_req)
    resume_path: Path | None = getattr(args, "resume", None)

    val_batches_by_domain = {
        dom: build_val_batches(vc, seq_len=args.seq_len, max_spans=args.max_val_spans, batch_size=128)
        for dom, vc in val_corpora.items()
    }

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

    base_model = models.build_model(model_cfg).to(device)
    n_params = models.count_parameters(base_model)
    opt = make_optimizer(base_model, lr=args.lr, weight_decay=weight_decay)
    use_grad_scaler = device.type == "cuda" and amp_mode == "fp16"
    scaler = torch.amp.GradScaler("cuda", enabled=use_grad_scaler)

    tokens_seen = 0
    step = 0
    next_eval_tokens = args.eval_every_tokens
    best_score: tuple[int, int, float] | None = None
    best_record: dict[str, Any] | None = None
    eval_records: list[dict[str, Any]] = []

    if resume_path is not None:
        ckpt = torch.load(resume_path, map_location="cpu", weights_only=False)
        if ckpt.get("vocab_sha256") != vocab.vocab_sha256:
            raise ValueError("断点恢复词表哈希不匹配")
        base_model.load_state_dict(ckpt["model_state_dict"])
        tokens_seen = int(ckpt["tokens_seen"])
        step = int(ckpt["step"])
        rs = ckpt.get("resume_state") or {}
        if "optimizer_state_dict" in rs:
            opt.load_state_dict(rs["optimizer_state_dict"])
        if use_grad_scaler and rs.get("scaler_state_dict"):
            scaler.load_state_dict(rs["scaler_state_dict"])
        if "next_eval_tokens" in rs:
            next_eval_tokens = int(rs["next_eval_tokens"])
        else:
            while next_eval_tokens <= tokens_seen:
                next_eval_tokens += args.eval_every_tokens
        if "rng_bit_generator_state" in rs:
            np_rng.bit_generator.state = rs["rng_bit_generator_state"]
        if rs.get("best_score") is not None:
            best_score = tuple(rs["best_score"])  # type: ignore[assignment]
        best_record = rs.get("best_record")
        eval_records = list(rs.get("eval_records") or [])

    model: torch.nn.Module = base_model
    if use_compile and hasattr(torch, "compile"):
        model = torch.compile(base_model)

    git_commit = get_git_commit()
    train_args_meta = {
        "seq_len": args.seq_len,
        "batch_size": args.batch_size,
        "grad_accum": grad_accum,
        "target_tokens": args.tokens,
        "lr": args.lr,
        "warmup_frac": warmup_frac,
        "weight_decay": weight_decay,
        "min_lr_ratio": min_lr_ratio,
        "single_prob": args.single_prob,
        "threads": args.threads,
        "device": device.type,
        "amp": amp_mode,
        "compile": use_compile,
        "top_n": args.top_n,
        "domain_weights": domain_weights,
    }

    args.out_dir.mkdir(parents=True, exist_ok=True)
    history_path = args.out_dir / "history.jsonl"
    if resume_path is None and history_path.exists():
        history_path.unlink()

    dom_desc = f", domains={domain_weights}" if domain_weights else ""
    print(
        f"启动训练: arch={args.arch}, d={args.d_model}, L={args.num_layers}, params={n_params:,}, "
        f"vocab={vocab.vocab_size}, tokens_budget={args.tokens:,}, device={device.type}, amp={amp_mode}, "
        f"grad_accum={grad_accum}, prefetch={prefetch}, seed={args.seed}{dom_desc}",
        flush=True,
    )

    running_loss = 0.0
    running_toks = 0
    t_start = time.perf_counter()

    def eval_all_val_domains() -> tuple[float, float, dict[str, float]]:
        dom_ppls: dict[str, float] = {}
        weighted_loss = 0.0
        total_w = 0.0
        for dom, v_batches in val_batches_by_domain.items():
            vloss, vppl = evaluate_val_ppl(base_model, v_batches, device=device)
            dom_ppls[dom] = round(vppl, 3)
            w = domain_weights.get(dom, 1.0) if domain_weights else 1.0
            weighted_loss += w * vloss
            total_w += w
        mean_loss = weighted_loss / max(1e-9, total_w)
        mean_ppl = math.exp(min(20.0, mean_loss))
        return mean_loss, mean_ppl, dom_ppls

    def do_eval_checkpoint(tag: str) -> dict[str, Any]:
        val_loss, val_ppl, val_ppl_by_dom = eval_all_val_domains()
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
            eval_metrics[key] = res

        elapsed = time.perf_counter() - t_start
        record = {
            "tag": tag,
            "step": step,
            "tokens_seen": tokens_seen,
            "elapsed_s": round(elapsed, 2),
            "val_loss": round(val_loss, 5),
            "val_ppl": round(val_ppl, 3),
            "val_ppl_by_domain": val_ppl_by_dom,
            "eval": eval_metrics,
        }
        with history_path.open("a", encoding="utf-8") as hf:
            hf.write(json.dumps(record, ensure_ascii=False) + "\n")
        eval_records.append(record)

        dom_str = ""
        if len(val_ppl_by_dom) > 1:
            dom_str = " (" + ", ".join(f"{k}={v:.1f}" for k, v in val_ppl_by_dom.items()) + ")"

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
                f"[EVAL {elapsed:6.1f}s] step={step:,} tok={tokens_seen:,} | val_ppl={val_ppl:.2f}{dom_str}{ppl_bits} | "
                f"{primary_key}: OOF={oof['nn_top1_pct']:.2f}% (b={oof['improved']}/c={oof['regressed']}, "
                f"p={oof['mcnemar']['p_exact']:.3g}, pool_rec={oof['pool_ceiling_recovery_pct']:.1f}%) "
                f"| best_w={pm['best_w']} ({fb['nn_top1_pct']:.2f}%){pnn_str}{t0_str}",
                flush=True,
            )
            score_key = (int(oof["nn_hits"]), int(fb["nn_hits"]), -float(val_ppl))
        else:
            print(f"[EVAL {elapsed:6.1f}s] step={step:,} tok={tokens_seen:,} | val_ppl={val_ppl:.2f}{dom_str}", flush=True)
            score_key = (0, 0, -float(val_ppl))

        nonlocal best_score, best_record
        if best_score is None or score_key > best_score:
            best_score = score_key
            best_record = record
            save_checkpoint(
                path=args.out_dir / "best.pt",
                model=base_model,
                config=model_cfg,
                train_args=train_args_meta,
                git_commit=git_commit,
                seed=args.seed,
                vocab_sha256=vocab.vocab_sha256,
                corpus_manifest_sha256=manifest_sha,
                decontamination=decontamination,
                tokens_seen=tokens_seen,
                step=step,
                val_loss=val_loss,
                val_ppl=val_ppl,
                eval_metrics=eval_metrics,
                domain_weights=domain_weights,
                val_ppl_by_domain=val_ppl_by_dom,
            )

        # 每次评估点同步落盘最新 last.pt（防抢占式云端 GPU 中途断电丢失训练进度）
        next_eval_for_resume = next_eval_tokens
        while next_eval_for_resume <= tokens_seen:
            next_eval_for_resume += args.eval_every_tokens
        resume_payload = {
            "optimizer_state_dict": opt.state_dict(),
            "scaler_state_dict": scaler.state_dict() if use_grad_scaler else None,
            "next_eval_tokens": next_eval_for_resume,
            "rng_bit_generator_state": np_rng.bit_generator.state,
            "best_score": list(best_score) if best_score is not None else None,
            "best_record": best_record,
            "eval_records": eval_records,
        }
        save_checkpoint(
            path=args.out_dir / "last.pt",
            model=base_model,
            config=model_cfg,
            train_args=train_args_meta,
            git_commit=git_commit,
            seed=args.seed,
            vocab_sha256=vocab.vocab_sha256,
            corpus_manifest_sha256=manifest_sha,
            decontamination=decontamination,
            tokens_seen=tokens_seen,
            step=step,
            val_loss=val_loss,
            val_ppl=val_ppl,
            eval_metrics=eval_metrics,
            domain_weights=domain_weights,
            val_ppl_by_domain=val_ppl_by_dom,
            resume_state=resume_payload,
        )
        return record

    prefetcher = _DeterministicBatchPrefetcher(
        corpus=train_corpus,
        rng=np_rng,
        batch_size=args.batch_size,
        seq_len=args.seq_len,
        single_prob=args.single_prob,
        prefetch_count=prefetch,
        pin_memory=(device.type == "cuda"),
    )
    try:
        while tokens_seen < args.tokens:
            step += 1
            cur_lr = lr_at_progress(
                args.lr,
                tokens_seen / args.tokens,
                warmup_frac=warmup_frac,
                min_lr_ratio=min_lr_ratio,
            )
            for pg in opt.param_groups:
                pg["lr"] = cur_lr

            opt.zero_grad(set_to_none=True)
            step_loss_sum = 0.0
            step_toks = 0

            for _micro in range(grad_accum):
                x_cpu, y_cpu, real_toks = prefetcher.next_batch()
                x = x_cpu.to(device, non_blocking=device.type == "cuda")
                y = y_cpu.to(device, non_blocking=device.type == "cuda")

                amp_ctx = (
                    torch.amp.autocast(device_type=device.type, dtype=amp_dtype)
                    if amp_dtype is not None
                    else nullcontext()
                )
                with amp_ctx:
                    loss, _ = compute_active_ce_loss(model, x, y, reduction="mean")
                if not torch.isfinite(loss):
                    raise FloatingPointError(
                        f"训练 loss 出现非有限值: step={step}, tokens={tokens_seen}, loss={loss.item()}"
                    )
                scaled_loss = loss / grad_accum
                if use_grad_scaler:
                    scaler.scale(scaled_loss).backward()
                else:
                    scaled_loss.backward()

                step_loss_sum += float(loss.item()) * real_toks
                step_toks += real_toks
                tokens_seen += real_toks

            if use_grad_scaler:
                scaler.unscale_(opt)
                torch.nn.utils.clip_grad_norm_(base_model.parameters(), 1.0)
                scaler.step(opt)
                scaler.update()
            else:
                torch.nn.utils.clip_grad_norm_(base_model.parameters(), 1.0)
                opt.step()

            running_loss += step_loss_sum
            running_toks += step_toks

            if step % args.log_every_steps == 0:
                dt = max(1e-6, time.perf_counter() - t_start)
                avg_loss = running_loss / max(1, running_toks)
                tok_s = tokens_seen / dt
                print(
                    f"[TRAIN {dt:6.1f}s] step={step:,} tok={tokens_seen:,}/{args.tokens:,} "
                    f"loss={avg_loss:.4f} lr={cur_lr:.2e} speed={tok_s:,.0f} tok/s",
                    flush=True,
                )
                running_loss = 0.0
                running_toks = 0

            if tokens_seen >= next_eval_tokens and tokens_seen < args.tokens:
                do_eval_checkpoint(f"step_{step}")
                while next_eval_tokens <= tokens_seen:
                    next_eval_tokens += args.eval_every_tokens
    finally:
        prefetcher.close()

    final_rec = do_eval_checkpoint("final")

    total_dt = time.perf_counter() - t_start
    summary = {
        "git_commit": git_commit,
        "config": model_cfg,
        "train_args": train_args_meta,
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
    parser.add_argument("--data-dir", type=Path, default=None, help="单域 prepare_corpus.py 输出目录")
    parser.add_argument(
        "--domain-dirs",
        nargs="+",
        default=None,
        help="多域目录列表，格式为 NAME=PATH（与 --data-dir 互斥）",
    )
    parser.add_argument(
        "--domain-weights",
        type=str,
        default=None,
        help="多域采样权重，格式为 NAME=W,NAME=W（默认均匀）",
    )
    parser.add_argument("--vocab", type=Path, required=True, help="vocab.json 路径")
    parser.add_argument("--out-dir", type=Path, required=True, help="checkpoint 与日志输出目录")
    parser.add_argument("--arch", choices=["gru", "transformer", "tf"], required=True)
    parser.add_argument("--d-model", type=int, default=128)
    parser.add_argument("--num-layers", type=int, default=1)
    parser.add_argument("--n-heads", type=int, default=4)
    parser.add_argument("--dropout", type=float, default=0.05)
    parser.add_argument("--seq-len", type=int, default=32)
    parser.add_argument("--batch-size", type=int, default=128)
    parser.add_argument("--grad-accum", type=int, default=1, help="梯度累积步数（默认 1）")
    parser.add_argument("--tokens", type=int, required=True, help="目标训练真实 token 数（不含 PAD）")
    parser.add_argument("--lr", type=float, default=3e-3)
    parser.add_argument("--warmup-frac", type=float, default=0.05)
    parser.add_argument("--weight-decay", type=float, default=0.01)
    parser.add_argument("--min-lr-ratio", type=float, default=0.1)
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
    parser.add_argument("--device", choices=["auto", "cpu", "cuda"], default="auto")
    parser.add_argument("--amp", choices=["auto", "none", "bf16", "fp16"], default="auto")
    parser.add_argument("--compile", action="store_true", help="启用 torch.compile 加速前向")
    parser.add_argument("--prefetch", type=int, default=-1, help="后台预取批次数（默认 CUDA=4, CPU=0）")
    parser.add_argument("--resume", type=Path, default=None, help="从 last.pt 断点续训")
    args = parser.parse_args()

    run_training(args)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
