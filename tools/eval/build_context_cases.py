"""从带词边界注音的开发集记录自动生成上下文配对评测集（`lm-eval` SPEC E1）。

设计约束：
1. 仅消费开发集 `dev_records.jsonl`（默认 `<项目根>/tmp/lm_g3_eval/dev_records.jsonl`），
   严禁读取封板集 `blind-2000` 或 `sentence-blind-500`。
2. 仅取 `abbrev_kind == "full"` 且词段拼接与 `expected` / `pinyin` 严格一致的样本。
3. 每条原句至多产出 1 条短目标（`ctx_short:<category>`，词边界后单个 1–2 音节词块，模拟逐词输入）
   与 1 条长目标（`ctx_long:<category>`，词边界后 3–12 音节剩余片段，模拟续写整句），上文均 >= 2 字。
4. 切点由 `blake2b(case_id + tag)` 确定性选择，重复运行逐字节一致。

用法：
  python tools/eval/build_context_cases.py
  python tools/eval/build_context_cases.py --in tmp/lm_g3_eval/dev_records.jsonl --out tmp/lm_context_eval/context-dev.tsv
"""

from __future__ import annotations

import argparse
from collections import Counter
from hashlib import blake2b
import hashlib
import json
from pathlib import Path
import re
import sys

SEG_RE = re.compile(r"^([\u4e00-\u9fff]+)\(([a-z']+)\)$")


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def det_pick(case_id: str, tag: str, count: int) -> int:
    digest = blake2b(f"{case_id}:{tag}".encode("utf-8"), digest_size=8).digest()
    return int.from_bytes(digest, "little") % count


def parse_segments(raw_segments: str) -> list[tuple[str, list[str]]] | None:
    parts = [p.strip() for p in raw_segments.split("|")]
    if not parts:
        return None
    out: list[tuple[str, list[str]]] = []
    for part in parts:
        m = SEG_RE.match(part)
        if not m:
            return None
        word = m.group(1)
        syls = [s for s in m.group(2).split("'") if s]
        if not syls:
            return None
        out.append((word, syls))
    return out


def build_cases(
    in_path: Path,
    min_ctx_chars: int = 2,
    long_min_syls: int = 3,
    long_max_syls: int = 12,
) -> tuple[list[tuple[str, str, str, str, str]], dict[str, object]]:
    if "blind" in in_path.name.lower():
        raise ValueError(f"拒绝从盲测集生成上下文评测集: {in_path.name}")

    cases: list[tuple[str, str, str, str, str]] = []
    stats: Counter[str] = Counter()
    by_cat: Counter[str] = Counter()
    short_syl_hist: Counter[int] = Counter()
    long_syl_hist: Counter[int] = Counter()
    ctx_len_sum = 0

    with in_path.open("r", encoding="utf-8") as f:
        for raw in f:
            line = raw.strip()
            if not line:
                continue
            stats["rows_total"] += 1
            row = json.loads(line)
            if row.get("abbrev_kind") != "full":
                stats["skipped_non_full"] += 1
                continue
            segs = parse_segments(str(row.get("segments", "")))
            if segs is None:
                stats["skipped_bad_segments"] += 1
                continue
            joined_word = "".join(w for w, _ in segs)
            joined_py = "".join("".join(s) for _, s in segs)
            if joined_word != row.get("expected") or joined_py != row.get("pinyin"):
                stats["skipped_mismatch"] += 1
                continue

            stats["rows_usable"] += 1
            case_id = str(row["case_id"])
            category = str(row["category"])

            # 1) 短目标：任意词边界 k 后的单个 1–2 音节词块（上文 >= min_ctx_chars）
            short_cands: list[tuple[str, str, str, int]] = []
            prefix_chars = 0
            for k, (word, syls) in enumerate(segs):
                if prefix_chars >= min_ctx_chars and 1 <= len(syls) <= 2:
                    ctx = "".join(w for w, _ in segs[:k])
                    py = "".join(syls)
                    short_cands.append((ctx, py, word, len(syls)))
                prefix_chars += len(word)

            if short_cands:
                ctx, py, word, nsyl = short_cands[det_pick(case_id, "short", len(short_cands))]
                cat = f"ctx_short:{category}"
                cases.append((f"{case_id}_S", cat, py, word, ctx))
                stats["cases_short"] += 1
                by_cat[cat] += 1
                short_syl_hist[nsyl] += 1
                ctx_len_sum += len(ctx)

            # 2) 长目标：词边界 k 后的 3..=long_max_syls 音节尾句片段（上文 >= min_ctx_chars）
            long_cands: list[tuple[str, str, str, int]] = []
            prefix_chars = 0
            for k in range(len(segs)):
                if prefix_chars >= min_ctx_chars:
                    rem_syls = sum(len(s) for _, s in segs[k:])
                    if long_min_syls <= rem_syls <= long_max_syls:
                        ctx = "".join(w for w, _ in segs[:k])
                        word = "".join(w for w, _ in segs[k:])
                        py = "".join("".join(s) for _, s in segs[k:])
                        long_cands.append((ctx, py, word, rem_syls))
                prefix_chars += len(segs[k][0])

            if long_cands:
                ctx, py, word, nsyl = long_cands[det_pick(case_id, "long", len(long_cands))]
                cat = f"ctx_long:{category}"
                cases.append((f"{case_id}_L", cat, py, word, ctx))
                stats["cases_long"] += 1
                by_cat[cat] += 1
                long_syl_hist[nsyl] += 1
                ctx_len_sum += len(ctx)

    total_cases = len(cases)
    manifest: dict[str, object] = {
        "generator": "tools/eval/build_context_cases.py",
        "source_relpath": in_path.as_posix(),
        "source_sha256": sha256_file(in_path),
        "params": {
            "min_ctx_chars": min_ctx_chars,
            "long_min_syls": long_min_syls,
            "long_max_syls": long_max_syls,
        },
        "counts": dict(stats),
        "total_cases": total_cases,
        "avg_ctx_chars": round(ctx_len_sum / total_cases, 2) if total_cases else 0.0,
        "short_syllable_hist": {str(k): v for k, v in sorted(short_syl_hist.items())},
        "long_syllable_hist": {str(k): v for k, v in sorted(long_syl_hist.items())},
        "by_category": dict(sorted(by_cat.items())),
    }
    return cases, manifest


def write_outputs(
    cases: list[tuple[str, str, str, str, str]],
    manifest: dict[str, object],
    out_tsv: Path,
) -> None:
    out_tsv.parent.mkdir(parents=True, exist_ok=True)
    header = (
        "# 泰深输入法自动生成上下文配对评测集（UTF-8 / LF，由 tools/eval/build_context_cases.py 派生自 dev-2000）\n"
        "# 格式：id<TAB>category<TAB>pinyin<TAB>expected<TAB>ctx\n"
    )
    body = "".join(f"{cid}\t{cat}\t{py}\t{exp}\t{ctx}\n" for cid, cat, py, exp, ctx in cases)
    content = (header + body).encode("utf-8")
    out_tsv.write_bytes(content)

    manifest_out = dict(manifest)
    manifest_out["output_sha256"] = hashlib.sha256(content).hexdigest()
    manifest_path = out_tsv.with_suffix(".manifest.json")
    manifest_path.write_text(
        json.dumps(manifest_out, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )


def main() -> int:
    root = repo_root()
    ap = argparse.ArgumentParser(description="从 dev_records.jsonl 生成上下文配对评测集")
    ap.add_argument(
        "--in",
        dest="in_path",
        default="tmp/lm_g3_eval/dev_records.jsonl",
        help="输入 JSONL 相对或绝对路径",
    )
    ap.add_argument(
        "--out",
        dest="out_path",
        default="tmp/lm_context_eval/context-dev.tsv",
        help="输出 TSV 相对或绝对路径",
    )
    args = ap.parse_args()

    in_p = Path(args.in_path)
    out_p = Path(args.out_path)
    in_resolved = in_p if in_p.is_absolute() else (root / in_p)
    out_resolved = out_p if out_p.is_absolute() else (root / out_p)

    if not in_resolved.is_file():
        print(f"[ERR] 输入文件不存在: {in_p}", file=sys.stderr)
        return 2

    # manifest 中仅记录相对路径，避免落入本机绝对路径
    try:
        rel_for_manifest = in_resolved.relative_to(root)
    except ValueError:
        rel_for_manifest = Path(in_resolved.name)

    cases, manifest = build_cases(in_resolved)
    manifest["source_relpath"] = rel_for_manifest.as_posix()
    write_outputs(cases, manifest, out_resolved)

    print(
        f"[OK] cases={manifest['total_cases']} "
        f"(short={manifest['counts']['cases_short']}, long={manifest['counts']['cases_long']}) "  # type: ignore[index]
        f"avg_ctx={manifest['avg_ctx_chars']} -> {out_p}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
