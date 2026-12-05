"""Verify synchronized dictionary artifacts against resources/VERSION.json.

覆盖 system_dict / domains / common / bigram 四份产物：
- 文件存在性
- sha256 与 VERSION.json 登记一致（防传错、截断、旧版本覆盖）
- 关键表行数与登记一致

`bigram.db` 是可选资源（缺失时引擎按无表降级），因此它只在 VERSION.json
登记后才被校验；未登记视为旧版本兼容，跳过而不报错。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sqlite3
import sys
from pathlib import Path

# CI 的 Windows runner 控制台默认 cp1252，打印中文会抛 UnicodeEncodeError，
# 让本来通过的校验以非零码退出（表现为「VERSION 对账失败」）。与
# tools/build_common_db.py 保持同一处理。
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except Exception:  # 非常规流（已重定向且不支持 reconfigure）时忽略
        pass

# 可选资源：未在 VERSION.json 登记时跳过校验（旧版本兼容）
OPTIONAL = {"bigram.db"}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def table_count(path: Path, table: str) -> int:
    with sqlite3.connect(path) as connection:
        row = connection.execute(f"SELECT COUNT(*) FROM {table}").fetchone()
    return int(row[0])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("version_file", type=Path)
    args = parser.parse_args()
    version_file = args.version_file.resolve()
    root = version_file.parent
    manifest = json.loads(version_file.read_text(encoding="utf-8"))
    checks = {
        "system_dict.db": ["system_dict", "system_dict_trad"],
        "domains/domains.db": ["domain_words", "domain_words_trad"],
        "common.db": ["common_words"],
        # 搭配表：引擎在 ActivateEx 时按 DLL 同目录读取，传错或截断会导致
        # 上下文排序静默退化（不报错、只是不生效），必须在此拦住。
        "bigram.db": ["context_prior"],
    }
    failed = False
    # common.db 是 resources/common_dict.txt 的派生物（tools/build_common_db.py 重建）。
    # ① SQLite 文件布局每次重建可能不同，哈希不稳定（项目口径：内容一致性用全表
    #    逐行比对，不看哈希）；② 行数随 txt 增删变化，不能锁死在清单里。
    # 它的内容正确性由 tools/verify_common_dict.py 负责逐行对账，这里只校验
    # 文件存在与表结构，避免与「txt 是唯一真源」的构建链路冲突。
    SKIP_HASH = {"common.db"}
    SKIP_ROWS = {"common.db"}
    for relative, tables in checks.items():
        path = root / relative
        entry = manifest.get("dicts", {}).get(relative)
        if entry is None:
            if relative in OPTIONAL:
                print(f"[SKIP] {relative}: not in manifest (optional resource)")
                continue
            print(f"[ERROR] missing manifest entry: {relative}")
            failed = True
            continue
        if not path.is_file():
            print(f"[ERROR] missing file: {relative}")
            failed = True
            continue
        if relative not in SKIP_HASH:
            actual_hash = sha256(path)
            if actual_hash != entry.get("sha256"):
                print(f"[ERROR] {relative}: sha256 manifest={entry.get('sha256')} actual={actual_hash}")
                failed = True
        for table in tables:
            try:
                actual_rows = table_count(path, table)
            except sqlite3.Error as error:
                print(f"[ERROR] {relative}:{table}: {error}")
                failed = True
                continue
            if relative in SKIP_ROWS:
                print(f"[OK] {relative}:{table} {actual_rows} 行（行数以 common_dict.txt 为准）")
                continue
            expected_rows = int(entry.get("rows", {}).get(table, -1))
            if actual_rows != expected_rows:
                print(f"[ERROR] {relative}:{table}: manifest={expected_rows} actual={actual_rows}")
                failed = True
    # P2-1 多音字误读表：文本产物，不在 VERSION.json 的 dicts 清单内，
    # 但打包必须带上（缺失时引擎静默关闭纠错通道，用户侧表现为「功能没做」）。
    poly = root / "polyphone_misread.txt"
    if not poly.is_file():
        print("[ERROR] missing file: polyphone_misread.txt (P2-1 纠错通道将关闭)")
        failed = True
    else:
        entries = sum(
            1
            for line in poly.read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.startswith("#")
        )
        if entries == 0:
            print("[ERROR] polyphone_misread.txt has no entries")
            failed = True
        else:
            print(f"[OK] polyphone_misread.txt: {entries} entries")
    if failed:
        return 1
    print(f"[OK] dictionary manifest verified: {manifest.get('version', 'unknown')}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
