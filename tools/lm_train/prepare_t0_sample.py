"""G1-2 AI 离线判定 T0 分层盲测抽样与去位次偏置洗牌脚本。"""

from __future__ import annotations

import argparse
import json
import random
import sys
from collections import defaultdict
from pathlib import Path
from typing import Any


def pinyin_mode_hint(pinyin: str, category: str) -> str:
    has_vowel = any(ch in "aeiouüv" for ch in pinyin.lower())
    if not has_vowel:
        return "纯声母简拼"
    if category == "abbrev_mixed":
        return "简拼/混拼"
    return "全拼"


def load_nbest(path: Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as f:
        for line in f:
            s = line.strip()
            if not s:
                continue
            rows.append(json.loads(s))
    return rows


def stratified_sample(
    rows: list[dict[str, Any]],
    sample_ratio: float,
    seed: int,
    take_all: bool = False,
) -> tuple[list[dict[str, Any]], dict[str, int]]:
    by_cat: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for row in rows:
        by_cat[row["category"]].append(row)

    rng = random.Random(seed)
    sampled: list[dict[str, Any]] = []
    counts: dict[str, int] = {}
    for cat in sorted(by_cat.keys()):
        grp = sorted(by_cat[cat], key=lambda r: r["case_id"])
        if take_all or sample_ratio >= 1.0:
            picked = grp
        else:
            k = max(1, min(len(grp), round(len(grp) * sample_ratio)))
            picked = rng.sample(grp, k)
        counts[cat] = len(picked)
        sampled.extend(picked)

    sampled.sort(key=lambda r: r["case_id"])
    return sampled, counts


def prepare_t0_batches(
    nbest_path: Path,
    out_dir: Path,
    sample_ratio: float = 0.30,
    take_all: bool = False,
    top_n: int = 20,
    batch_size: int = 10,
    seed: int = 42,
) -> dict[str, Any]:
    rows = load_nbest(nbest_path)
    sampled, cat_counts = stratified_sample(rows, sample_ratio=sample_ratio, seed=seed, take_all=take_all)
    out_dir.mkdir(parents=True, exist_ok=True)

    # 清理旧批次文件，避免残留
    for old_batch in out_dir.glob("batch_*.txt"):
        old_batch.unlink()

    perm_map: dict[str, dict[str, Any]] = {}
    batch_texts: list[tuple[str, list[str]]] = []
    b11_top1_hits = 0
    b11_topn_hits = 0

    for row in sampled:
        cid = row["case_id"]
        cands = row["candidates"][:top_n]
        indices = list(range(len(cands)))
        item_rng = random.Random(f"{seed}:{cid}")
        item_rng.shuffle(indices)

        choices_map: dict[str, dict[str, Any]] = {}
        expected = row["expected"]
        if cands and cands[0]["text"] == expected:
            b11_top1_hits += 1
        if any(c["text"] == expected for c in cands):
            b11_topn_hits += 1

        mode = pinyin_mode_hint(row["pinyin"], row["category"])
        block_lines = [f"=== {cid} | 拼音: {row['pinyin']} | 类型: {mode} ==="]
        for disp_idx, orig_idx in enumerate(indices, start=1):
            c = cands[orig_idx]
            choices_map[str(disp_idx)] = {
                "coarse_rank": c["rank"],
                "text": c["text"],
                "score": c["score"],
                "segment_count": c.get("segment_count"),
                "clean_coverage": c.get("clean_coverage"),
            }
            block_lines.append(f"  {disp_idx:>2}. {c['text']}")

        perm_map[cid] = {
            "case_id": cid,
            "category": row["category"],
            "pinyin": row["pinyin"],
            "expected": expected,
            "eng_rank": row.get("eng_rank"),
            "dec_rank": row.get("dec_rank"),
            "num_candidates": len(cands),
            "choices": choices_map,
        }
        batch_texts.append((cid, block_lines))

    batch_files: list[dict[str, Any]] = []
    for b_idx in range(0, len(batch_texts), batch_size):
        chunk = batch_texts[b_idx : b_idx + batch_size]
        b_num = b_idx // batch_size + 1
        b_name = f"batch_{b_num:02d}.txt"
        header = (
            f"# T0 盲测判定批次 {b_num:02d}（共 {len(chunk)} 句，候选已乱序，无标准答案与模型分数）\n"
            f"# 任务：根据拼音输入与候选文本，选出最通顺、最符合真实中文输入法用户意图的一条编号（1..K）。\n\n"
        )
        body = "\n\n".join("\n".join(lines) for _, lines in chunk) + "\n"
        (out_dir / b_name).write_text(header + body, encoding="utf-8")
        batch_files.append({"file": b_name, "case_ids": [cid for cid, _ in chunk]})

    n_total = len(sampled)
    meta = {
        "nbest_source": nbest_path.name,
        "seed": seed,
        "sample_ratio": 1.0 if take_all else sample_ratio,
        "take_all": take_all,
        "top_n": top_n,
        "batch_size": batch_size,
        "total_sampled": n_total,
        "num_batches": len(batch_files),
        "by_category_counts": cat_counts,
        "b1_1_sample_top1": b11_top1_hits,
        "b1_1_sample_top1_pct": 0.0 if n_total == 0 else round(b11_top1_hits * 100.0 / n_total, 2),
        "b1_1_sample_dectopn": b11_topn_hits,
        "b1_1_sample_dectopn_pct": 0.0 if n_total == 0 else round(b11_topn_hits * 100.0 / n_total, 2),
        "batches": batch_files,
    }
    (out_dir / "perm_map.json").write_text(json.dumps(perm_map, ensure_ascii=False, indent=2), encoding="utf-8")
    (out_dir / "sample_meta.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")
    return meta


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="G1-2 AI 离线判定 T0 分层盲测抽样与乱序脚本")
    parser.add_argument(
        "--nbest",
        type=Path,
        default=Path("tmp/lm_runs/g0_g1/b1_1_beam24/blind_nbest.jsonl"),
        help="粗排 Top-N JSONL 路径",
    )
    parser.add_argument("--sample-ratio", type=float, default=0.30, help="分层抽样比例（默认 0.30）")
    parser.add_argument("--all", action="store_true", help="导出全量用例")
    parser.add_argument("--top-n", type=int, default=20, help="每条抽取前 N 条粗排候选（默认 20）")
    parser.add_argument("--batch-size", type=int, default=10, help="每批用例数（默认 10）")
    parser.add_argument("--seed", type=int, default=42, help="随机种子（默认 42）")
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=Path("tmp/lm_runs/g0_g1/t0_probe"),
        help="输出目录（默认 tmp/lm_runs/g0_g1/t0_probe）",
    )
    args = parser.parse_args()

    meta = prepare_t0_batches(
        nbest_path=args.nbest,
        out_dir=args.out_dir,
        sample_ratio=args.sample_ratio,
        take_all=args.all,
        top_n=args.top_n,
        batch_size=args.batch_size,
        seed=args.seed,
    )
    print(json.dumps(meta, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
