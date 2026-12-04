"""由 resources/common_dict.txt 重建 resources/common.db。

为什么需要：引擎运行时**优先读 common.db**，文本表只在 db 缺失时兜底
（见 engine/src/dictionary/mod.rs 的 load_common_from_db / 加载顺序注释）。
而 common_dict.txt 已入库、文件头也写明「Eric 可直接增删行」，改 txt 却
不重建 db 等于没改。本脚本把「txt 是唯一真源」在 CI 与打包链路上落实：
rank = 有效行序号（从 0 开始），与 taishen-dict 的 build_common_db.py 同构。

用法：
    python tools/build_common_db.py [--txt path] [--db path] [--check]

    --check  只比对，不写盘；txt 与 db 不一致时退出码 1

退出码 0 = 通过（或已重建），1 = --check 发现不一致，2 = 输入异常。
"""

from __future__ import annotations

import argparse
import sqlite3
import sys
from pathlib import Path

# CI 的 Windows runner 控制台默认 cp1252，中文输出会抛 UnicodeEncodeError。
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except Exception:  # 非常规流（已重定向且不支持 reconfigure）时忽略
        pass

REPO = Path(__file__).resolve().parents[1]

CREATE_SQL = """CREATE TABLE common_words (
            rank    INTEGER NOT NULL PRIMARY KEY,
            pinyin  TEXT NOT NULL,
            word    TEXT NOT NULL
        )"""


def read_entries(txt: Path) -> list[tuple[str, str]]:
    raw = txt.read_bytes()
    if raw.startswith(b"\xef\xbb\xbf"):
        raise SystemExit(f"[FAIL] {txt.name} 不应带 BOM")
    entries: list[tuple[str, str]] = []
    # 行尾兼容 LF / CRLF：CI 的 Windows runner 在 checkout 时可能转成 CRLF，
    # 按 "\n" 硬切会让每行尾部的 \r 进入 word 字段（候选显示成「嗯\r」）。
    for no, line in enumerate(raw.decode("utf-8").splitlines(), start=1):
        line = line.rstrip("\r")
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 2 or not parts[0].strip() or not parts[1].strip():
            raise SystemExit(f"[FAIL] {txt.name}:{no} 格式不是 pinyin<TAB>word: {line!r}")
        entries.append((parts[0], parts[1]))
    if not entries:
        raise SystemExit(f"[FAIL] {txt.name} 未解析到任何词条")
    return entries


def read_db(db: Path) -> list[tuple[str, str]]:
    con = sqlite3.connect(db)
    try:
        rows = con.execute("SELECT pinyin, word FROM common_words ORDER BY rank").fetchall()
    finally:
        con.close()
    return [(p, w) for p, w in rows]


def write_db(db: Path, entries: list[tuple[str, str]]) -> None:
    con = sqlite3.connect(db)
    try:
        con.execute("DROP TABLE IF EXISTS common_words")
        con.execute(CREATE_SQL)
        con.executemany(
            "INSERT INTO common_words (rank, pinyin, word) VALUES (?, ?, ?)",
            [(i, p, w) for i, (p, w) in enumerate(entries)],
        )
        con.commit()
    finally:
        con.close()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--txt", default=str(REPO / "resources" / "common_dict.txt"))
    ap.add_argument("--db", default=str(REPO / "resources" / "common.db"))
    ap.add_argument("--check", action="store_true", help="只比对不写盘")
    args = ap.parse_args()

    txt, db = Path(args.txt), Path(args.db)
    if not txt.exists():
        print(f"[FAIL] txt 不存在: {txt}")
        return 2

    entries = read_entries(txt)

    if args.check:
        if not db.exists():
            print(f"[FAIL] db 不存在: {db}")
            return 1
        cur = read_db(db)
        if cur == entries:
            print(f"[OK] common.db 与 common_dict.txt 一致（{len(entries)} 条）")
            return 0
        # 打印首个差异，便于定位
        for i, (a, b) in enumerate(zip(cur, entries)):
            if a != b:
                print(f"[FAIL] 第 {i} 条不一致：db={a} txt={b}")
                break
        else:
            print(f"[FAIL] 条数不一致：db={len(cur)} txt={len(entries)}")
        return 1

    write_db(db, entries)
    print(f"[OK] 已由 {txt.name} 重建 {db.name}：{len(entries)} 条")
    return 0


if __name__ == "__main__":
    sys.exit(main())
