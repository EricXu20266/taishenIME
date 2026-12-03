"""GPU 训练机就绪包打包与完整性校验工具（只收集非涉密语料二进制与脚本）。"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
import tarfile
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

import decontaminate


SCRIPT_FILES = (
    "build_disc_dataset.py",
    "build_eval_sets.py",
    "build_ngram.py",
    "clean_corpus.py",
    "decontaminate.py",
    "eval_diff.py",
    "export_tsnl.py",
    "models.py",
    "pack_train_kit.py",
    "pinyin_align.py",
    "prepare_corpus.py",
    "prepare_t0_sample.py",
    "rerank_eval.py",
    "run_eval.py",
    "run_g2r_gpu.sh",
    "run_p2_gpu.sh",
    "run_p3_gpu.sh",
    "score_t0.py",
    "score_teacher_local.py",
    "test_tools.py",
    "train.py",
    "train_disc.py",
    "vocab.py",
)

DOMAIN_BIN_FILES = (
    "corpus_manifest.json",
    "train_tokens.bin",
    "train_offsets.bin",
    "train_line_ids.bin",
    "val_tokens.bin",
    "val_offsets.bin",
    "val_line_ids.bin",
)


def _copy_with_record(src: Path, dst_root: Path, rel_path: str, records: list[dict[str, Any]]) -> None:
    if not src.is_file():
        raise FileNotFoundError(f"打包缺少文件: {src}")
    dst = dst_root / rel_path
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)
    records.append(
        {
            "rel_path": rel_path.replace("\\", "/"),
            "bytes": dst.stat().st_size,
            "sha256": decontaminate.sha256_file(dst),
        }
    )


def pack_kit(
    out_dir: Path,
    vocab_path: Path,
    domain_dirs: dict[str, Path],
    nbest_files: dict[str, Path],
    t0_perm_map: Path | None = None,
    t0_report: Path | None = None,
    scripts_dir: Path | None = None,
    archive_path: Path | None = None,
    init_ckpt: Path | None = None,
    disc_pool: Path | None = None,
    teacher_scores: Path | None = None,
    arcname: str = "g2r_train_kit",
) -> dict[str, Any]:
    """构建自包含训练机就绪目录，并生成 kit_manifest.json 供训练机端校验。"""
    s_dir = scripts_dir or Path(__file__).resolve().parent
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    records: list[dict[str, Any]] = []

    for fname in SCRIPT_FILES:
        fpath = s_dir / fname
        if fpath.is_file():
            _copy_with_record(fpath, out_dir, f"tools/lm_train/{fname}", records)

    _copy_with_record(vocab_path, out_dir, "data/vocab.json", records)

    for dom_name, dom_dir in sorted(domain_dirs.items()):
        for fname in DOMAIN_BIN_FILES:
            _copy_with_record(dom_dir / fname, out_dir, f"data/{dom_name}/{fname}", records)

    for eval_name, nb_path in sorted(nbest_files.items()):
        _copy_with_record(nb_path, out_dir, f"eval/{eval_name}/blind_nbest.jsonl", records)

    if t0_perm_map is not None and t0_perm_map.is_file():
        _copy_with_record(t0_perm_map, out_dir, "eval/t0_probe/perm_map.json", records)
    if t0_report is not None and t0_report.is_file():
        _copy_with_record(t0_report, out_dir, "eval/t0_probe/t0_report_150.json", records)
    if init_ckpt is not None:
        _copy_with_record(init_ckpt, out_dir, "init/best.pt", records)
    if disc_pool is not None:
        _copy_with_record(disc_pool, out_dir, "data/disc/disc_train_pool.jsonl", records)
    if teacher_scores is not None:
        _copy_with_record(teacher_scores, out_dir, "data/disc/teacher_scores.jsonl", records)

    total_bytes = sum(int(r["bytes"]) for r in records)
    manifest = {
        "schema_version": 2 if (init_ckpt or disc_pool or teacher_scores) else 1,
        "file_count": len(records),
        "total_bytes": total_bytes,
        "domains": sorted(domain_dirs.keys()),
        "eval_pools": sorted(nbest_files.keys()),
        "has_init_ckpt": init_ckpt is not None,
        "has_disc_pool": disc_pool is not None,
        "has_teacher_scores": teacher_scores is not None,
        "files": records,
    }
    manifest_path = out_dir / "kit_manifest.json"
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")

    if archive_path is not None:
        archive_path.parent.mkdir(parents=True, exist_ok=True)
        mode = "w:gz" if archive_path.name.endswith((".tar.gz", ".tgz")) else "w"
        with tarfile.open(archive_path, mode) as tf:
            tf.add(out_dir, arcname=arcname)

    return manifest


def verify_kit(kit_dir: Path) -> dict[str, Any]:
    """核对 kit_manifest.json 中每个文件的大小与 SHA256。"""
    manifest_path = kit_dir / "kit_manifest.json"
    if not manifest_path.is_file():
        raise FileNotFoundError(f"缺少 kit_manifest.json: {manifest_path}")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    checked = 0
    for rec in manifest["files"]:
        rel = rec["rel_path"]
        fp = kit_dir / rel
        if not fp.is_file():
            raise FileNotFoundError(f"套件缺少文件: {rel}")
        actual_size = fp.stat().st_size
        if actual_size != int(rec["bytes"]):
            raise ValueError(f"文件大小不一致 {rel}: expected={rec['bytes']}, actual={actual_size}")
        actual_sha = decontaminate.sha256_file(fp)
        if actual_sha != rec["sha256"]:
            raise ValueError(f"文件 SHA256 不一致 {rel}: expected={rec['sha256']}, actual={actual_sha}")
        checked += 1
    return {"ok": True, "checked_files": checked, "total_bytes": manifest["total_bytes"]}


def _parse_kv(items: list[str]) -> dict[str, Path]:
    out: dict[str, Path] = {}
    for item in items:
        if "=" not in item:
            raise ValueError(f"参数格式必须为 NAME=PATH，实得 {item!r}")
        k, v = item.split("=", 1)
        out[k.strip()] = Path(v.strip())
    return out


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="打包与校验 G2-R GPU 训练机就绪套件")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_pack = sub.add_parser("pack", help="打包就绪套件")
    p_pack.add_argument("--out-dir", type=Path, required=True)
    p_pack.add_argument("--vocab", type=Path, required=True)
    p_pack.add_argument("--domains", nargs="+", required=True, help="NAME=PATH 列表")
    p_pack.add_argument("--nbests", nargs="+", required=True, help="NAME=PATH 列表")
    p_pack.add_argument("--t0-perm-map", type=Path, default=None)
    p_pack.add_argument("--t0-report", type=Path, default=None)
    p_pack.add_argument("--init-ckpt", type=Path, default=None, help="二期热启动预训练 checkpoint（如 E5 best.pt）")
    p_pack.add_argument("--disc-pool", type=Path, default=None, help="二期 Rust dump_disc_pool 难负例 JSONL")
    p_pack.add_argument("--teacher-scores", type=Path, default=None, help="可选二期 §5.5 老师软标签 JSONL")
    p_pack.add_argument("--arcname", type=str, default="g2r_train_kit", help="归档顶层目录名")
    p_pack.add_argument("--archive", type=Path, default=None, help="可选输出 .tar 或 .tar.gz 路径")

    p_ver = sub.add_parser("verify", help="校验套件完整性")
    p_ver.add_argument("--kit-dir", type=Path, required=True)

    args = parser.parse_args()
    if args.cmd == "pack":
        manifest = pack_kit(
            out_dir=args.out_dir,
            vocab_path=args.vocab,
            domain_dirs=_parse_kv(args.domains),
            nbest_files=_parse_kv(args.nbests),
            t0_perm_map=args.t0_perm_map,
            t0_report=args.t0_report,
            archive_path=args.archive,
            init_ckpt=args.init_ckpt,
            disc_pool=args.disc_pool,
            teacher_scores=args.teacher_scores,
            arcname=args.arcname,
        )
        print(
            f"[pack] 完成: {manifest['file_count']} 个文件, "
            f"总计 {manifest['total_bytes'] / (1024 * 1024):.1f} MB -> {args.out_dir}"
        )
        return 0

    res = verify_kit(args.kit_dir)
    print(f"[verify] PASS: {res['checked_files']} 个文件全部一致 ({res['total_bytes'] / (1024 * 1024):.1f} MB)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
