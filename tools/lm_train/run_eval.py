"""固化环境锁定的评测调用脚本（blind / corpus / exam）。"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def git_head_commit(root: Path) -> str:
    try:
        out = subprocess.check_output(
            ["git", "rev-parse", "HEAD"],
            cwd=root,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        return out.strip()
    except Exception:
        return "unknown"


def resolve_path(root: Path, raw: str) -> Path:
    p = Path(raw)
    return p if p.is_absolute() else (root / p)


def run_step(
    cmd: list[str],
    cwd: Path,
    env: dict[str, str],
    stdout_path: Path,
    stderr_path: Path,
    allow_nonzero: bool = False,
) -> int:
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    stdout_path.write_text(proc.stdout, encoding="utf-8")
    stderr_path.write_text(proc.stderr, encoding="utf-8")
    if proc.returncode != 0 and not allow_nonzero:
        raise RuntimeError(
            f"命令失败 (rc={proc.returncode}): {' '.join(cmd)}\n"
            f"stderr:\n{proc.stderr[-1500:]}"
        )
    return proc.returncode


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    root = repo_root()
    parser = argparse.ArgumentParser(description="锁定 TAISHEN_TUNING / TAISHEN_LM_FILE 的标准评测运行器")
    parser.add_argument("--name", required=True, help="实验运行标识")
    parser.add_argument("--lm", required=True, help="legacy 或 TSLM 容器路径")
    parser.add_argument(
        "--neural-lm",
        default="off",
        help="神经 LM TSNL0001 容器路径，或 off 禁用（默认 off，防止本机环境串扰）",
    )
    parser.add_argument(
        "--tuning",
        default="tmp/tuning-eval-lm.json",
        help="TAISHEN_TUNING JSON 路径（默认 tmp/tuning-eval-lm.json）",
    )
    parser.add_argument("--beam", type=int, default=12, help="TS_BEAM_WIDTH（默认 12）")
    parser.add_argument("--decode-top", type=int, default=50, help="sentence_blind_eval --decode-top（默认 50）")
    parser.add_argument("--out-dir", default=None, help="输出目录（默认 tmp/lm_runs/<name>）")
    parser.add_argument("--tasks", default="blind", help="逗号分隔任务: blind,corpus,exam")
    parser.add_argument("--file", default=None, help="sentence_blind_eval --file 自定义 TSV 路径（默认 sentence-blind-500.tsv）")
    parser.add_argument("--skip-nbest", action="store_true", help="跳过导出 blind_nbest.jsonl")
    args = parser.parse_args()

    tuning_path = resolve_path(root, args.tuning)
    if not tuning_path.is_file():
        raise FileNotFoundError(f"缺少 TAISHEN_TUNING 配置文件: {tuning_path}")
    tuning_bytes = tuning_path.read_bytes()
    tuning_json = json.loads(tuning_bytes.decode("utf-8"))
    tuning_sha = sha256_bytes(tuning_bytes)

    if args.lm.strip().lower() == "legacy":
        lm_env_val = "legacy"
        lm_sha = sha256_file(root / "resources" / "lm" / "lm_data.bin") if (root / "resources" / "lm" / "lm_data.bin").is_file() else None
    else:
        lm_path = resolve_path(root, args.lm)
        if not lm_path.is_file():
            raise FileNotFoundError(f"LM 容器文件不存在: {lm_path}")
        lm_env_val = str(lm_path)
        lm_sha = sha256_file(lm_path)

    if args.neural_lm.strip().lower() in ("off", "none", "0", ""):
        neural_env_val = "off"
        neural_sha = None
    else:
        neural_path = resolve_path(root, args.neural_lm)
        if not neural_path.is_file():
            raise FileNotFoundError(f"神经 LM 容器文件不存在: {neural_path}")
        neural_env_val = str(neural_path)
        neural_sha = sha256_file(neural_path)

    out_dir = resolve_path(root, args.out_dir) if args.out_dir else (root / "tmp" / "lm_runs" / args.name)
    out_dir.mkdir(parents=True, exist_ok=True)

    tasks = [t.strip().lower() for t in args.tasks.split(",") if t.strip()]
    valid_tasks = {"blind", "corpus", "exam"}
    unknown = set(tasks) - valid_tasks
    if unknown or not tasks:
        raise ValueError(f"非法 --tasks: {args.tasks!r}（仅支持 blind,corpus,exam）")

    examples_dir = root / "engine" / "target" / "release" / "examples"
    exe_map = {
        "blind": examples_dir / "sentence_blind_eval.exe",
        "corpus": examples_dir / "corpus_eval.exe",
        "exam": examples_dir / "exam.exe",
    }
    for t in tasks:
        if not exe_map[t].is_file():
            raise FileNotFoundError(
                f"缺少已编译的 release example: {exe_map[t]}；"
                f"请先执行 cargo build --release --manifest-path engine/Cargo.toml --example {exe_map[t].stem}"
            )

    env = os.environ.copy()
    for stale_key in ("TS_LM_OFF", "TS_NEURAL_LM_OFF", "TS_SENTENCE_LEGACY", "TAISHEN_BIGRAM"):
        env.pop(stale_key, None)
    env["TAISHEN_TUNING"] = str(tuning_path)
    env["TAISHEN_LM_FILE"] = lm_env_val
    env["TAISHEN_NEURAL_LM_FILE"] = neural_env_val
    env["TS_BEAM_WIDTH"] = str(args.beam)

    results: dict[str, dict[str, object]] = {}

    eval_file_path = resolve_path(root, args.file) if args.file else None
    if eval_file_path is not None and not eval_file_path.is_file():
        raise FileNotFoundError(f"评测 TSV 文件不存在: {eval_file_path}")

    if "blind" in tasks:
        cases_tsv = out_dir / "blind_cases.tsv"
        nbest_jsonl = out_dir / "blind_nbest.jsonl"
        cmd = [
            str(exe_map["blind"]),
            "--decode-top",
            str(args.decode_top),
            "--dump-cases",
            str(cases_tsv),
        ]
        if eval_file_path is not None:
            cmd.extend(["--file", str(eval_file_path)])
        if not args.skip_nbest:
            cmd.extend(["--dump-nbest", str(nbest_jsonl)])
        rc = run_step(
            cmd,
            cwd=root,
            env=env,
            stdout_path=out_dir / "blind.stdout.txt",
            stderr_path=out_dir / "blind.stderr.txt",
        )
        results["blind"] = {
            "returncode": rc,
            "cases_tsv": cases_tsv.name,
            "nbest_jsonl": None if args.skip_nbest else nbest_jsonl.name,
        }

    if "corpus" in tasks:
        ranks_tsv = out_dir / "corpus_ranks.tsv"
        cmd = [
            str(exe_map["corpus"]),
            "--dump-ranks",
            str(ranks_tsv),
        ]
        rc = run_step(
            cmd,
            cwd=root,
            env=env,
            stdout_path=out_dir / "corpus.stdout.txt",
            stderr_path=out_dir / "corpus.stderr.txt",
        )
        results["corpus"] = {
            "returncode": rc,
            "ranks_tsv": ranks_tsv.name,
        }

    if "exam" in tasks:
        cmd = [str(exe_map["exam"])]
        rc = run_step(
            cmd,
            cwd=root,
            env=env,
            stdout_path=out_dir / "exam.stdout.txt",
            stderr_path=out_dir / "exam.stderr.txt",
            allow_nonzero=True,
        )
        results["exam"] = {
            "returncode": rc,
        }

    meta = {
        "name": args.name,
        "timestamp": dt.datetime.now(dt.timezone.utc).astimezone().isoformat(timespec="seconds"),
        "git_commit": git_head_commit(root),
        "tuning_path": str(tuning_path.relative_to(root)) if tuning_path.is_relative_to(root) else tuning_path.name,
        "tuning_json": tuning_json,
        "tuning_sha256": tuning_sha,
        "lm_spec": args.lm,
        "lm_sha256": lm_sha,
        "neural_lm_spec": args.neural_lm,
        "neural_lm_sha256": neural_sha,
        "beam_width": args.beam,
        "decode_top": args.decode_top,
        "eval_file": (
            str(eval_file_path.relative_to(root))
            if (eval_file_path is not None and eval_file_path.is_relative_to(root))
            else (eval_file_path.name if eval_file_path is not None else "default(sentence-blind-500.tsv)")
        ),
        "eval_file_sha256": sha256_file(eval_file_path) if eval_file_path is not None else None,
        "tasks": results,
    }
    (out_dir / "meta.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"[run_eval] 完成 {args.name} -> {out_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
