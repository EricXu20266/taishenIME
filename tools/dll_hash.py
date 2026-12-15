#!/usr/bin/env python3
"""DLL 哈希留档工具（F8 任务单 D1）。

对 platform/windows/out 的核心发布产物记录 SHA256/字节数留档，
或比对既有留档验证一致性（支持 --dir 指向安装目录复核部署产物）。

用法：
    python tools/dll_hash.py --record <version> [--dir <产物目录>]
    python tools/dll_hash.py --verify <version> [--dir <待验目录>]

留档文件：tools/baseline/<version>/dll_hashes.json
注意：留档只写相对路径，不落本机绝对路径；不入库任何 .db/.log 临时件。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# 核心发布产物（任务单 D1 清单）：server + x64/x86 TSF DLL + x64/x86 IMM32 + 设置进程
CORE_ARTIFACTS = (
    "taishen_server.exe",
    "taishen_ime.dll",
    "taishen_ime_x86.dll",
    "taishen_ime_imm32.ime",
    "taishen_ime_imm32_x86.ime",
    "taishen_settings.exe",
)


def _sha256_of(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def _baseline_path(version: str) -> Path:
    return ROOT / "tools" / "baseline" / version / "dll_hashes.json"


def _relative(path: Path) -> str:
    """相对仓库根的路径（留档不落本机绝对路径）。"""
    try:
        return path.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        # --dir 指向仓库外（如安装目录）时只留文件名，不落绝对路径
        return path.name


def cmd_record(version: str, src_dir: Path) -> int:
    missing = [name for name in CORE_ARTIFACTS if not (src_dir / name).is_file()]
    if missing:
        print(f"[FAIL] 产物目录缺少核心文件: {', '.join(missing)}")
        print(f"       目录: {_relative(src_dir) if src_dir.is_relative_to(ROOT) else src_dir}")
        return 1

    artifacts = {}
    for name in CORE_ARTIFACTS:
        p = src_dir / name
        artifacts[name] = {"sha256": _sha256_of(p), "bytes": p.stat().st_size}

    out = {
        "version": version,
        "recorded_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "source_dir": _relative(src_dir),
        "artifacts": artifacts,
    }
    dest = _baseline_path(version)
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_text(json.dumps(out, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"[OK]   留档写入 {dest.relative_to(ROOT).as_posix()}（{len(artifacts)} 个产物）")
    for name in CORE_ARTIFACTS:
        a = artifacts[name]
        print(f"       {name}: {a['sha256'][:16]}… ({a['bytes']} bytes)")
    return 0


def cmd_verify(version: str, check_dir: Path) -> int:
    baseline_file = _baseline_path(version)
    if not baseline_file.is_file():
        print(f"[FAIL] 留档不存在: {baseline_file.relative_to(ROOT).as_posix()}")
        return 1
    baseline = json.loads(baseline_file.read_text(encoding="utf-8"))
    artifacts = baseline.get("artifacts") or {}

    failed = 0
    for name in CORE_ARTIFACTS:
        expect = artifacts.get(name)
        if expect is None:
            print(f"[FAIL] 留档缺少 {name} 记录")
            failed += 1
            continue
        p = check_dir / name
        if not p.is_file():
            print(f"[FAIL] {name}: 文件不存在于 {_relative(check_dir)}")
            failed += 1
            continue
        actual_sha = _sha256_of(p)
        actual_bytes = p.stat().st_size
        if actual_sha != expect["sha256"] or actual_bytes != expect["bytes"]:
            print(
                f"[FAIL] {name}: 哈希不一致 "
                f"expect={expect['sha256'][:16]}…/{expect['bytes']}B "
                f"actual={actual_sha[:16]}…/{actual_bytes}B"
            )
            failed += 1
        else:
            print(f"[OK]   {name}: 一致 ({actual_sha[:16]}…, {actual_bytes} bytes)")

    if failed:
        print(f"[FAIL] 共 {failed} 项与留档 {version} 不一致")
        return 1
    print(f"[PASS] 全部 {len(CORE_ARTIFACTS)} 个产物与留档 {version} 一致")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="DLL 哈希留档与验证（F8 任务单 D1）")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--record", metavar="VERSION", help="记录产物哈希到 tools/baseline/<VERSION>/dll_hashes.json")
    group.add_argument("--verify", metavar="VERSION", help="比对产物与留档一致性")
    parser.add_argument(
        "--dir",
        default=None,
        help="产物目录（--record 默认 platform/windows/out；--verify 可指向安装目录复核）",
    )
    args = parser.parse_args()

    if args.dir:
        target = Path(args.dir)
        if not target.is_dir():
            print(f"[FAIL] 目录不存在: {target}")
            return 1
    else:
        target = ROOT / "platform" / "windows" / "out"
        if not target.is_dir():
            print(f"[FAIL] 默认产物目录不存在: {target.relative_to(ROOT).as_posix()}")
            return 1

    if args.record:
        return cmd_record(args.record, target)
    return cmd_verify(args.verify, target)


if __name__ == "__main__":
    sys.exit(main())