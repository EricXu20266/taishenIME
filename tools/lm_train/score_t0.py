"""G1-2 AI 离线判定 T0 计分与配对统计脚本。"""

from __future__ import annotations

import argparse
import csv
import json
import sys
from collections import defaultdict
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

import eval_diff


def char_edit_distance(a: str, b: str) -> int:
    if not a:
        return len(b)
    if not b:
        return len(a)
    prev = list(range(len(b) + 1))
    curr = [0] * (len(b) + 1)
    for i, ca in enumerate(a):
        curr[0] = i + 1
        for j, cb in enumerate(b):
            cost = 0 if ca == cb else 1
            curr[j + 1] = min(prev[j + 1] + 1, curr[j] + 1, prev[j] + cost)
        prev, curr = curr, prev
    return prev[len(b)]


def load_choices(paths: list[Path]) -> dict[str, int]:
    choices: dict[str, int] = {}
    for p in paths:
        with p.open("r", encoding="utf-8-sig") as f:
            for lineno, raw in enumerate(f, start=1):
                line = raw.strip()
                if not line or line.startswith("#"):
                    continue
                if line.startswith("{"):
                    obj = json.loads(line)
                    cid = str(obj["case_id"]).strip()
                    idx = int(obj["choice"])
                else:
                    parts = line.split("\t")
                    if len(parts) < 2:
                        raise ValueError(f"{p}:{lineno} 格式错误（需要 case_id<TAB>choice_idx）: {line}")
                    cid = parts[0].strip()
                    idx = int(parts[1].strip())
                if cid in choices:
                    raise ValueError(f"重复判定 case_id: {cid}（文件 {p}:{lineno}）")
                choices[cid] = idx
    return choices


def load_cases_tsv(path: Path | None) -> dict[str, dict[str, str]]:
    if path is None:
        return {}
    out: dict[str, dict[str, str]] = {}
    with path.open("r", encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            out[row["case_id"]] = row
    return out


def score_t0_results(
    perm_map_path: Path,
    choice_paths: list[Path],
    cases_tsv_path: Path | None = None,
) -> dict[str, Any]:
    perm_map: dict[str, dict[str, Any]] = json.loads(perm_map_path.read_text(encoding="utf-8"))
    choices = load_choices(choice_paths)
    cases_meta = load_cases_tsv(cases_tsv_path)

    expected_ids = set(perm_map.keys())
    got_ids = set(choices.keys())
    if expected_ids != got_ids:
        missing = sorted(expected_ids - got_ids)[:10]
        extra = sorted(got_ids - expected_ids)[:10]
        raise ValueError(
            f"判定 case_id 覆盖不一致: 预期 {len(expected_ids)} 条, 实得 {len(got_ids)} 条, "
            f"缺失={missing}, 多余={extra}"
        )

    def init_bucket() -> dict[str, Any]:
        return {
            "n": 0,
            "b11_top1": 0,
            "dectopn_hit": 0,
            "t0_top1": 0,
            "b11_ed": 0,
            "t0_ed": 0,
            "ref_chars": 0,
            "both_hit": 0,
            "both_miss": 0,
            "improved": 0,
            "regressed": 0,
        }

    overall = init_bucket()
    by_cat: dict[str, dict[str, Any]] = defaultdict(init_bucket)
    regressed_list: list[dict[str, Any]] = []
    improved_list: list[dict[str, Any]] = []
    inpool_missed_by_t0: list[dict[str, Any]] = []

    for cid in sorted(perm_map.keys()):
        entry = perm_map[cid]
        c_idx = choices[cid]
        n_cand = entry["num_candidates"]
        if c_idx < 1 or c_idx > n_cand:
            raise ValueError(f"{cid} 选择编号越界: choice={c_idx}, 合法范围 1..{n_cand}")

        chosen = entry["choices"][str(c_idx)]
        chosen_text = chosen["text"]
        expected = entry["expected"]
        cat = entry["category"]

        # 还原 B1.1 粗排 Top-1 文本（coarse_rank == 1）
        b11_top1_text = ""
        for ch_obj in entry["choices"].values():
            if ch_obj["coarse_rank"] == 1:
                b11_top1_text = ch_obj["text"]
                break
        if cid in cases_meta and cases_meta[cid].get("dec_top1"):
            b11_top1_text = cases_meta[cid]["dec_top1"]

        in_topn = any(ch_obj["text"] == expected for ch_obj in entry["choices"].values())
        b11_hit = b11_top1_text == expected
        t0_hit = chosen_text == expected

        ref_len = len(expected)
        b11_ed = char_edit_distance(b11_top1_text, expected)
        t0_ed = char_edit_distance(chosen_text, expected)

        for bucket in (overall, by_cat[cat]):
            bucket["n"] += 1
            bucket["b11_top1"] += int(b11_hit)
            bucket["dectopn_hit"] += int(in_topn)
            bucket["t0_top1"] += int(t0_hit)
            bucket["b11_ed"] += b11_ed
            bucket["t0_ed"] += t0_ed
            bucket["ref_chars"] += ref_len
            if b11_hit and t0_hit:
                bucket["both_hit"] += 1
            elif not b11_hit and t0_hit:
                bucket["improved"] += 1
            elif b11_hit and not t0_hit:
                bucket["regressed"] += 1
            else:
                bucket["both_miss"] += 1

        detail = {
            "case_id": cid,
            "category": cat,
            "pinyin": entry["pinyin"],
            "expected": expected,
            "b11_top1": b11_top1_text,
            "t0_choice": chosen_text,
            "t0_coarse_rank": chosen["coarse_rank"],
            "dec_rank": entry.get("dec_rank"),
        }
        if not b11_hit and t0_hit:
            improved_list.append(detail)
        elif b11_hit and not t0_hit:
            regressed_list.append(detail)
        if in_topn and not t0_hit:
            inpool_missed_by_t0.append(detail)

    def finalize(b: dict[str, Any]) -> dict[str, Any]:
        n = b["n"]
        pct = lambda x, d: 0.0 if d == 0 else x * 100.0 / d
        b11_t1 = pct(b["b11_top1"], n)
        topn = pct(b["dectopn_hit"], n)
        t0_t1 = pct(b["t0_top1"], n)
        headroom = t0_t1 - b11_t1
        ceiling_gap = topn - b11_t1
        recovery = 0.0 if ceiling_gap <= 1e-9 else (t0_t1 - b11_t1) * 100.0 / ceiling_gap
        return {
            **b,
            "b11_top1_pct": b11_t1,
            "dectopn_pct": topn,
            "t0_top1_pct": t0_t1,
            "t0_inpool_pct": pct(b["t0_top1"], b["dectopn_hit"]),
            "b11_1_cer_pct": (1.0 - b["b11_ed"] / b["ref_chars"]) * 100.0 if b["ref_chars"] else 0.0,
            "t0_1_cer_pct": (1.0 - b["t0_ed"] / b["ref_chars"]) * 100.0 if b["ref_chars"] else 0.0,
            "headroom_pp": headroom,
            "ceiling_recovery_pct": recovery,
            "mcnemar": eval_diff.mcnemar_test(b["improved"], b["regressed"]),
        }

    return {
        "overall": finalize(overall),
        "groups": {cat: finalize(by_cat[cat]) for cat in sorted(by_cat.keys())},
        "regressed_cases": regressed_list,
        "improved_cases": improved_list,
        "inpool_missed_by_t0": inpool_missed_by_t0,
    }


def render_markdown(res: dict[str, Any]) -> str:
    ov = res["overall"]
    mc = ov["mcnemar"]
    chi2_str = f"{mc['chi2']:.4f}" if mc["chi2"] is not None else "N/A"
    lines = [
        "## G1-2 AI 离线判定上限 T0 报告",
        "",
        f"- 样本规模 `n` = {ov['n']}",
        f"- **B1.1 Top-1**：`{ov['b11_top1_pct']:.2f}%` ({ov['b11_top1']}/{ov['n']}) | `1-CER = {ov['b11_1_cer_pct']:.2f}%`",
        f"- **粗排 Top-N 内率上限**：`{ov['dectopn_pct']:.2f}%` ({ov['dectopn_hit']}/{ov['n']})",
        f"- **T0（AI 判定）Top-1**：`{ov['t0_top1_pct']:.2f}%` ({ov['t0_top1']}/{ov['n']}) | 候选内 Top-1 = `{ov['t0_inpool_pct']:.2f}%` | `1-CER = {ov['t0_1_cer_pct']:.2f}%`",
        f"- **排序提升空间 `T0 − B1.1`**：`{ov['headroom_pp']:+.2f}pp`（粗排天花板回收率 `{ov['ceiling_recovery_pct']:.1f}%`）",
        f"- **配对三分（T0 vs B1.1）**：改对 `b`={ov['improved']} | 改错 `c`={ov['regressed']} | 同对={ov['both_hit']} | 同错={ov['both_miss']} | 净增 `{ov['improved'] - ov['regressed']:+d}` | 精确双侧 $p={mc['p_exact']:.6g}$ | $\\chi^2$={chi2_str}",
        "",
        "| 分组 | N | B1.1 T1 | DecTop-N | T0 T1 | T0 候选内 T1 | B1.1 1-CER | T0 1-CER | 改对 b | 改错 c | 精确 p |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for cat, gm in res["groups"].items():
        gmc = gm["mcnemar"]
        lines.append(
            f"| {cat} | {gm['n']} | {gm['b11_top1_pct']:.1f}% | {gm['dectopn_pct']:.1f}% | "
            f"{gm['t0_top1_pct']:.1f}% | {gm['t0_inpool_pct']:.1f}% | {gm['b11_1_cer_pct']:.1f}% | "
            f"{gm['t0_1_cer_pct']:.1f}% | {gm['improved']} | {gm['regressed']} | {gmc['p_exact']:.4g} |"
        )
    lines.append(
        f"| **TOTAL** | **{ov['n']}** | **{ov['b11_top1_pct']:.1f}%** | **{ov['dectopn_pct']:.1f}%** | "
        f"**{ov['t0_top1_pct']:.1f}%** | **{ov['t0_inpool_pct']:.1f}%** | **{ov['b11_1_cer_pct']:.1f}%** | "
        f"**{ov['t0_1_cer_pct']:.1f}%** | **{ov['improved']}** | **{ov['regressed']}** | **{mc['p_exact']:.4g}** |"
    )

    lines.append("")
    lines.append(f"### T0 相对 B1.1 改错案例（{len(res['regressed_cases'])} 条）")
    if not res["regressed_cases"]:
        lines.append("（无）")
    else:
        lines.append("| case_id | 分组 | 输入 | 期望(B1.1 Top1) | T0 误选 (原粗排名次) |")
        lines.append("|---|---|---|---|---|")
        for r in res["regressed_cases"]:
            lines.append(
                f"| {r['case_id']} | {r['category']} | `{r['pinyin']}` | {r['expected']} | {r['t0_choice']} (#{r['t0_coarse_rank']}) |"
            )

    lines.append("")
    lines.append(f"### 期望在 Top-N 内但 T0 未选中（{len(res['inpool_missed_by_t0'])} 条）")
    if not res["inpool_missed_by_t0"]:
        lines.append("（无）")
    else:
        lines.append("| case_id | 分组 | 输入 | 期望 (原粗排名次) | B1.1 Top1 | T0 所选 (原粗排名次) |")
        lines.append("|---|---|---|---|---|---|")
        for r in res["inpool_missed_by_t0"]:
            lines.append(
                f"| {r['case_id']} | {r['category']} | `{r['pinyin']}` | {r['expected']} (#{r['dec_rank']}) | {r['b11_top1']} | {r['t0_choice']} (#{r['t0_coarse_rank']}) |"
            )

    return "\n".join(lines) + "\n"


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="G1-2 AI 离线判定 T0 计分脚本")
    parser.add_argument("--perm-map", type=Path, required=True, help="prepare_t0_sample.py 生成的 perm_map.json")
    parser.add_argument("--choices", nargs="+", type=Path, required=True, help="判定结果文件（TSV 或 JSONL）")
    parser.add_argument("--cases-tsv", type=Path, default=None, help="可选 blind_cases.tsv（对齐 B1.1 1-CER）")
    parser.add_argument("--md-out", type=Path, default=None, help="写入 Markdown 报告路径")
    parser.add_argument("--json-out", type=Path, default=None, help="写入 JSON 结果路径")
    args = parser.parse_args()

    res = score_t0_results(args.perm_map, args.choices, args.cases_tsv)
    md = render_markdown(res)
    print(md)
    if args.md_out is not None:
        args.md_out.parent.mkdir(parents=True, exist_ok=True)
        args.md_out.write_text(md, encoding="utf-8")
    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(res, ensure_ascii=False, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
