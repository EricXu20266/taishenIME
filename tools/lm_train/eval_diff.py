"""配对三分对比（改对 / 改错 / 不变）与 McNemar 精确检验工具。"""

from __future__ import annotations

import argparse
import csv
import json
import math
import sys
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path
from typing import Any


INF_RANK = 10**9


@dataclass
class CaseRow:
    case_id: str
    group: str
    input_str: str
    expected: str
    rank: int | None
    full_rank: int | None
    top1: str
    edit_dist: int
    ref_len: int


def parse_rank(raw: str | None) -> int | None:
    if raw is None:
        return None
    s = raw.strip()
    if not s or s.upper() in {"INF", "NONE", "NULL", "NA"}:
        return None
    val = int(s)
    return val if val > 0 else None


def resolve_columns(headers: list[str], rank_col: str, group_col: str) -> tuple[str, str, str | None, str, str, str]:
    header_set = set(headers)
    if rank_col == "auto":
        resolved_rank = "eng_rank" if "eng_rank" in header_set else "rank"
    else:
        resolved_rank = rank_col
    if resolved_rank not in header_set:
        raise ValueError(f"TSV 缺少名次列 {resolved_rank!r}，已有列: {headers}")

    if group_col == "auto":
        resolved_group = "category" if "category" in header_set else "group"
    else:
        resolved_group = group_col
    if resolved_group not in header_set:
        raise ValueError(f"TSV 缺少分组列 {resolved_group!r}，已有列: {headers}")

    input_col = "pinyin" if "pinyin" in header_set else "input"
    if resolved_rank == "dec_rank":
        top1_col = "dec_top1" if "dec_top1" in header_set else ("eng_top1" if "eng_top1" in header_set else "top1")
        ed_col = "dec_edit_dist" if "dec_edit_dist" in header_set else "edit_dist"
        full_col = None
    else:
        top1_col = "eng_top1" if "eng_top1" in header_set else "top1"
        ed_col = "eng_edit_dist" if "eng_edit_dist" in header_set else "edit_dist"
        full_col = "eng_full_rank" if "eng_full_rank" in header_set else ("full_rank" if "full_rank" in header_set else None)
    return resolved_rank, resolved_group, full_col, input_col, top1_col, ed_col


def load_tsv(path: Path, rank_col: str, group_col: str) -> tuple[dict[str, CaseRow], list[str], str]:
    with path.open("r", encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f, delimiter="\t")
        if reader.fieldnames is None:
            raise ValueError(f"空 TSV 文件: {path}")
        headers = list(reader.fieldnames)
        r_col, g_col, full_col, in_col, top1_col, ed_col = resolve_columns(headers, rank_col, group_col)
        rows: dict[str, CaseRow] = {}
        order: list[str] = []
        for row in reader:
            cid = (row.get("case_id") or "").strip()
            if not cid:
                continue
            if cid in rows:
                raise ValueError(f"{path} 存在重复 case_id: {cid}")
            rows[cid] = CaseRow(
                case_id=cid,
                group=(row.get(g_col) or "").strip(),
                input_str=(row.get(in_col) or "").strip(),
                expected=(row.get("expected") or "").strip(),
                rank=parse_rank(row.get(r_col)),
                full_rank=parse_rank(row.get(full_col)) if full_col else None,
                top1=(row.get(top1_col) or "").strip(),
                edit_dist=int(row[ed_col]) if ed_col in row and row[ed_col] else 0,
                ref_len=int(row["ref_len"]) if "ref_len" in row and row["ref_len"] else 0,
            )
            order.append(cid)
    return rows, order, r_col


def mcnemar_test(improved_b: int, regressed_c: int) -> dict[str, Any]:
    """计算配对 McNemar 精确双侧二项 p 值与 n>=25 时的连续校正 chi2。"""
    n = improved_b + regressed_c
    if n == 0:
        return {"b": improved_b, "c": regressed_c, "n": 0, "p_exact": 1.0, "chi2": None, "significant_005": False}

    if improved_b == regressed_c:
        p_exact = 1.0
    else:
        k = min(improved_b, regressed_c)
        # 2 * sum_{i=0..k} C(n, i) * 0.5^n；用 log2 空间防止大 n 溢出/下溢
        tail_sum = sum(math.comb(n, i) for i in range(k + 1))
        log_p = math.log(tail_sum) - (n - 1) * math.log(2.0)
        p_exact = 1.0 if log_p >= 0.0 else min(1.0, math.exp(log_p))

    chi2 = None
    if n >= 25:
        diff = abs(improved_b - regressed_c)
        chi2 = ((max(0, diff - 1)) ** 2) / n

    return {
        "b": improved_b,
        "c": regressed_c,
        "n": n,
        "p_exact": p_exact,
        "chi2": chi2,
        "significant_005": p_exact < 0.05,
    }


def is_hit(rank: int | None, k: int) -> bool:
    return rank is not None and rank <= k


def compute_subset_metrics(
    pairs: list[tuple[CaseRow, CaseRow]],
    top_k: int,
) -> dict[str, Any]:
    total = len(pairs)
    b_t1 = b_t3 = b_t5 = b_oracle = b_full1 = b_ed = 0
    c_t1 = c_t3 = c_t5 = c_oracle = c_full1 = c_ed = 0
    ref_chars = 0

    both_hit = 0
    both_miss = 0
    improved: list[tuple[CaseRow, CaseRow]] = []
    regressed: list[tuple[CaseRow, CaseRow]] = []

    for base, cand in pairs:
        b_t1 += int(is_hit(base.rank, 1))
        b_t3 += int(is_hit(base.rank, 3))
        b_t5 += int(is_hit(base.rank, 5))
        b_oracle += int(base.rank is not None)
        b_full1 += int(is_hit(base.full_rank, 1))
        b_ed += base.edit_dist

        c_t1 += int(is_hit(cand.rank, 1))
        c_t3 += int(is_hit(cand.rank, 3))
        c_t5 += int(is_hit(cand.rank, 5))
        c_oracle += int(cand.rank is not None)
        c_full1 += int(is_hit(cand.full_rank, 1))
        c_ed += cand.edit_dist

        ref_chars += base.ref_len

        bh = is_hit(base.rank, top_k)
        ch = is_hit(cand.rank, top_k)
        if bh and ch:
            both_hit += 1
        elif not bh and ch:
            improved.append((base, cand))
        elif bh and not ch:
            regressed.append((base, cand))
        else:
            both_miss += 1

    mc = mcnemar_test(len(improved), len(regressed))

    def pct(x: int, d: int) -> float:
        return 0.0 if d == 0 else x * 100.0 / d

    def cer_acc(ed: int) -> float:
        return 0.0 if ref_chars == 0 else (1.0 - ed / ref_chars) * 100.0

    return {
        "n": total,
        "base": {
            "top1": pct(b_t1, total),
            "top3": pct(b_t3, total),
            "top5": pct(b_t5, total),
            "oracle": pct(b_oracle, total),
            "inpool_top1": pct(b_t1, b_oracle),
            "full_top1": pct(b_full1, total),
            "one_minus_cer": cer_acc(b_ed),
            "top1_count": b_t1,
            "oracle_count": b_oracle,
        },
        "cand": {
            "top1": pct(c_t1, total),
            "top3": pct(c_t3, total),
            "top5": pct(c_t5, total),
            "oracle": pct(c_oracle, total),
            "inpool_top1": pct(c_t1, c_oracle),
            "full_top1": pct(c_full1, total),
            "one_minus_cer": cer_acc(c_ed),
            "top1_count": c_t1,
            "oracle_count": c_oracle,
        },
        "paired": {
            "both_hit": both_hit,
            "both_miss": both_miss,
            "improved": len(improved),
            "regressed": len(regressed),
            "net": len(improved) - len(regressed),
            "mcnemar": mc,
        },
        "improved_cases": improved,
        "regressed_cases": regressed,
    }


def compare_eval_runs(
    base_path: Path,
    cand_path: Path,
    rank_col: str = "auto",
    top_k: int = 1,
    group_col: str = "auto",
) -> dict[str, Any]:
    base_rows, order, resolved_base_col = load_tsv(base_path, rank_col, group_col)
    cand_rows, cand_order, resolved_cand_col = load_tsv(cand_path, rank_col, group_col)

    base_keys = set(base_rows.keys())
    cand_keys = set(cand_rows.keys())
    if base_keys != cand_keys:
        missing_in_cand = sorted(base_keys - cand_keys)[:5]
        missing_in_base = sorted(cand_keys - base_keys)[:5]
        raise ValueError(
            f"case_id 集合不一致: base={len(base_keys)} cand={len(cand_keys)} "
            f"cand缺={missing_in_cand} base缺={missing_in_base}"
        )
    if resolved_base_col != resolved_cand_col:
        raise ValueError(f"对比列名不一致: {resolved_base_col} vs {resolved_cand_col}")

    pairs: list[tuple[CaseRow, CaseRow]] = []
    by_group: dict[str, list[tuple[CaseRow, CaseRow]]] = defaultdict(list)
    for cid in order:
        b = base_rows[cid]
        c = cand_rows[cid]
        if b.expected != c.expected or b.input_str != c.input_str:
            raise ValueError(f"case_id={cid} 用例内容不一致: {b} vs {c}")
        pairs.append((b, c))
        by_group[b.group].append((b, c))

    overall = compute_subset_metrics(pairs, top_k)
    groups = {g: compute_subset_metrics(gp, top_k) for g, gp in sorted(by_group.items())}
    return {
        "base_path": str(base_path),
        "cand_path": str(cand_path),
        "rank_col": resolved_base_col,
        "top_k": top_k,
        "overall": overall,
        "groups": groups,
    }


def fmt_rank(r: int | None) -> str:
    return str(r) if r is not None else "INF"


def render_markdown(res: dict[str, Any], show_improved: int = 20) -> str:
    ov = res["overall"]
    mc = ov["paired"]["mcnemar"]
    lines: list[str] = []
    lines.append(f"## 配对三分对比（`{res['rank_col']}` @ Top-{res['top_k']}）")
    lines.append("")
    lines.append(f"- N = {ov['n']}")
    lines.append(
        f"- Base: Top-1={ov['base']['top1']:.2f}% ({ov['base']['top1_count']}/{ov['n']}) | "
        f"Top-3={ov['base']['top3']:.2f}% | Top-5={ov['base']['top5']:.2f}% | "
        f"Oracle={ov['base']['oracle']:.2f}% ({ov['base']['oracle_count']}/{ov['n']}) | "
        f"InPool-T1={ov['base']['inpool_top1']:.2f}% | 1-CER={ov['base']['one_minus_cer']:.2f}%"
    )
    lines.append(
        f"- Cand: Top-1={ov['cand']['top1']:.2f}% ({ov['cand']['top1_count']}/{ov['n']}) | "
        f"Top-3={ov['cand']['top3']:.2f}% | Top-5={ov['cand']['top5']:.2f}% | "
        f"Oracle={ov['cand']['oracle']:.2f}% ({ov['cand']['oracle_count']}/{ov['n']}) | "
        f"InPool-T1={ov['cand']['inpool_top1']:.2f}% | 1-CER={ov['cand']['one_minus_cer']:.2f}%"
    )
    chi2_str = f"{mc['chi2']:.4f}" if mc["chi2"] is not None else "N/A (b+c<25)"
    sig_str = "是 (p<0.05)" if mc["significant_005"] else "否"
    lines.append(
        f"- **配对三分**：改对 `b`={ov['paired']['improved']} | 改错 `c`={ov['paired']['regressed']} | "
        f"同对={ov['paired']['both_hit']} | 同错={ov['paired']['both_miss']} | "
        f"净增 `{ov['paired']['net']:+d}` | 精确双侧 $p={mc['p_exact']:.6g}$ | "
        f"$\\chi^2$={chi2_str} | 显著={sig_str}"
    )
    lines.append("")
    lines.append("| 分组 | N | Base T1 | Cand T1 | Base Oracle | Cand Oracle | Base 1-CER | Cand 1-CER | 改对 b | 改错 c | 净增 | 精确 p |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for g, gm in res["groups"].items():
        gmc = gm["paired"]["mcnemar"]
        lines.append(
            f"| {g} | {gm['n']} | {gm['base']['top1']:.1f}% | {gm['cand']['top1']:.1f}% | "
            f"{gm['base']['oracle']:.1f}% | {gm['cand']['oracle']:.1f}% | "
            f"{gm['base']['one_minus_cer']:.1f}% | {gm['cand']['one_minus_cer']:.1f}% | "
            f"{gm['paired']['improved']} | {gm['paired']['regressed']} | {gm['paired']['net']:+d} | "
            f"{gmc['p_exact']:.4g} |"
        )
    lines.append(
        f"| **TOTAL** | **{ov['n']}** | **{ov['base']['top1']:.1f}%** | **{ov['cand']['top1']:.1f}%** | "
        f"**{ov['base']['oracle']:.1f}%** | **{ov['cand']['oracle']:.1f}%** | "
        f"**{ov['base']['one_minus_cer']:.1f}%** | **{ov['cand']['one_minus_cer']:.1f}%** | "
        f"**{ov['paired']['improved']}** | **{ov['paired']['regressed']}** | **{ov['paired']['net']:+d}** | "
        f"**{mc['p_exact']:.4g}** |"
    )

    reg_cases: list[tuple[CaseRow, CaseRow]] = ov["regressed_cases"]
    lines.append("")
    lines.append(f"### 全部改错案例（{len(reg_cases)} 条）")
    if not reg_cases:
        lines.append("（无改错案例）")
    else:
        lines.append("| case_id | 分组 | 输入 | 期望 | Base名次 / Top1 | Cand名次 / Top1 |")
        lines.append("|---|---|---|---|---|---|")
        for b, c in reg_cases:
            lines.append(
                f"| {b.case_id} | {b.group} | `{b.input_str}` | {b.expected} | "
                f"{fmt_rank(b.rank)} / {b.top1} | {fmt_rank(c.rank)} / {c.top1} |"
            )

    imp_cases: list[tuple[CaseRow, CaseRow]] = ov["improved_cases"]
    lines.append("")
    lines.append(f"### 改对案例（共 {len(imp_cases)} 条，展示前 {min(show_improved, len(imp_cases))} 条）")
    if not imp_cases or show_improved <= 0:
        lines.append("（无）")
    else:
        lines.append("| case_id | 分组 | 输入 | 期望 | Base名次 / Top1 | Cand名次 / Top1 |")
        lines.append("|---|---|---|---|---|---|")
        for b, c in imp_cases[:show_improved]:
            lines.append(
                f"| {b.case_id} | {b.group} | `{b.input_str}` | {b.expected} | "
                f"{fmt_rank(b.rank)} / {b.top1} | {fmt_rank(c.rank)} / {c.top1} |"
            )

    return "\n".join(lines) + "\n"


def to_json_payload(res: dict[str, Any]) -> dict[str, Any]:
    def strip_cases(m: dict[str, Any]) -> dict[str, Any]:
        return {
            "n": m["n"],
            "base": m["base"],
            "cand": m["cand"],
            "paired": m["paired"],
            "regressed": [
                {
                    "case_id": b.case_id,
                    "group": b.group,
                    "input": b.input_str,
                    "expected": b.expected,
                    "base_rank": b.rank,
                    "base_top1": b.top1,
                    "cand_rank": c.rank,
                    "cand_top1": c.top1,
                }
                for b, c in m["regressed_cases"]
            ],
            "improved": [
                {
                    "case_id": b.case_id,
                    "group": b.group,
                    "input": b.input_str,
                    "expected": b.expected,
                    "base_rank": b.rank,
                    "base_top1": b.top1,
                    "cand_rank": c.rank,
                    "cand_top1": c.top1,
                }
                for b, c in m["improved_cases"]
            ],
        }

    return {
        "rank_col": res["rank_col"],
        "top_k": res["top_k"],
        "overall": strip_cases(res["overall"]),
        "groups": {g: strip_cases(gm) for g, gm in res["groups"].items()},
    }


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description="配对三分对比与 McNemar 检验")
    parser.add_argument("base_tsv", type=Path)
    parser.add_argument("cand_tsv", type=Path)
    parser.add_argument("--rank-col", default="auto", help="对比名次列（默认 auto: eng_rank 优先，其次 rank）")
    parser.add_argument("--top-k", type=int, default=1, help="判定命中的 Top-K 门槛（默认 1）")
    parser.add_argument("--group-col", default="auto", help="分组列（默认 auto: category 优先，其次 group）")
    parser.add_argument("--show-improved", type=int, default=20, help="展示前 N 条改对案例")
    parser.add_argument("--md-out", type=Path, default=None, help="写入 Markdown 报告路径")
    parser.add_argument("--json-out", type=Path, default=None, help="写入 JSON 结果路径")
    args = parser.parse_args()

    res = compare_eval_runs(
        args.base_tsv,
        args.cand_tsv,
        rank_col=args.rank_col,
        top_k=args.top_k,
        group_col=args.group_col,
    )
    md = render_markdown(res, show_improved=args.show_improved)
    print(md)

    if args.md_out is not None:
        args.md_out.parent.mkdir(parents=True, exist_ok=True)
        args.md_out.write_text(md, encoding="utf-8")
    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(
            json.dumps(to_json_payload(res), ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
