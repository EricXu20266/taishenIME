"""字级神经语言模型封闭词表构建与校验工具。"""

from __future__ import annotations

import argparse
import hashlib
import json
import sqlite3
import sys
from collections import Counter
from pathlib import Path
from typing import Iterable


PAD_ID = 0
BOS_ID = 1
EOS_ID = 2
UNK_ID = 3
SPECIAL_TOKENS = ("<pad>", "<bos>", "<eos>", "<unk>")


def is_basic_cjk(ch: str) -> bool:
    return len(ch) == 1 and ("\u4e00" <= ch <= "\u9fff")


def compute_vocab_sha256(tokens: list[str]) -> str:
    payload = "\n".join(tokens).encode("utf-8")
    return hashlib.sha256(payload).hexdigest()


class CharVocab:
    """封闭汉字字级词表（含 <pad>=0, <bos>=1, <eos>=2, <unk>=3）。"""

    def __init__(self, tokens: list[str]) -> None:
        if len(tokens) < 4 or tuple(tokens[:4]) != SPECIAL_TOKENS:
            raise ValueError(f"词表前 4 位必须为 {SPECIAL_TOKENS}，实得 {tokens[:4]}")
        if len(set(tokens)) != len(tokens):
            raise ValueError("词表包含重复符号")
        self.id_to_char: list[str] = list(tokens)
        self.char_to_id: dict[str, int] = {ch: idx for idx, ch in enumerate(self.id_to_char)}
        self.vocab_size: int = len(self.id_to_char)
        self.vocab_sha256: str = compute_vocab_sha256(self.id_to_char)

    @classmethod
    def from_dict_db(cls, db_path: Path) -> "CharVocab":
        con = sqlite3.connect(str(db_path))
        try:
            rows = con.execute("SELECT word, frequency FROM system_dict").fetchall()
        finally:
            con.close()

        char_freq: Counter[str] = Counter()
        for word, freq in rows:
            if not isinstance(word, str):
                continue
            w = max(1, int(freq or 1))
            for ch in word:
                if is_basic_cjk(ch):
                    char_freq[ch] += w

        if not char_freq:
            raise ValueError(f"未能从 {db_path} 提取任何基础汉字 (\\u4e00-\\u9fff)")

        # 按累计词频降序、同频按 Unicode 码点升序确定性排序
        sorted_chars = [ch for ch, _ in sorted(char_freq.items(), key=lambda kv: (-kv[1], ord(kv[0])))]
        return cls(list(SPECIAL_TOKENS) + sorted_chars)

    def encode(self, text: str) -> list[int]:
        c2i = self.char_to_id
        return [c2i.get(ch, UNK_ID) for ch in text]

    def encode_with_unk_count(self, text: str) -> tuple[list[int], int]:
        c2i = self.char_to_id
        ids: list[int] = []
        unk_cnt = 0
        for ch in text:
            tid = c2i.get(ch, UNK_ID)
            if tid == UNK_ID:
                unk_cnt += 1
            ids.append(tid)
        return ids, unk_cnt

    def decode(self, ids: Iterable[int], skip_special: bool = False) -> str:
        out: list[str] = []
        for idx in ids:
            if skip_special and idx in (PAD_ID, BOS_ID, EOS_ID):
                continue
            if 0 <= idx < self.vocab_size:
                out.append(self.id_to_char[idx])
            else:
                out.append(SPECIAL_TOKENS[UNK_ID])
        return "".join(out)

    def save(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "schema_version": 1,
            "vocab_size": self.vocab_size,
            "vocab_sha256": self.vocab_sha256,
            "special_tokens": list(SPECIAL_TOKENS),
            "tokens": self.id_to_char,
        }
        path.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")

    @classmethod
    def load(cls, path: Path) -> "CharVocab":
        obj = json.loads(path.read_text(encoding="utf-8"))
        vocab = cls(obj["tokens"])
        expected_sha = obj.get("vocab_sha256")
        if expected_sha and expected_sha != vocab.vocab_sha256:
            raise ValueError(f"词表 SHA256 校验失败: header={expected_sha}, actual={vocab.vocab_sha256}")
        return vocab


def check_nbest_unk(vocab: CharVocab, nbest_paths: list[Path]) -> dict[str, int]:
    total_cands = 0
    total_chars = 0
    cjk_unk = 0
    non_cjk_unk = 0
    cjk_missing: Counter[str] = Counter()
    non_cjk_missing: Counter[str] = Counter()
    c2i = vocab.char_to_id
    for p in nbest_paths:
        with p.open("r", encoding="utf-8") as f:
            for line in f:
                if not line.strip():
                    continue
                row = json.loads(line)
                exp = row.get("expected", "")
                for ch in exp:
                    if is_basic_cjk(ch) and ch not in c2i:
                        cjk_unk += 1
                        cjk_missing[ch] += 1
                cands = row.get("candidates") or []
                for c in cands:
                    txt = c.get("text", "")
                    total_cands += 1
                    for ch in txt:
                        total_chars += 1
                        if ch not in c2i:
                            if is_basic_cjk(ch):
                                cjk_unk += 1
                                cjk_missing[ch] += 1
                            else:
                                non_cjk_unk += 1
                                non_cjk_missing[ch] += 1
    if cjk_missing:
        sample = ", ".join(f"{k}({v})" for k, v in cjk_missing.most_common(10))
        print(f"警告: nbest/expected 发现词表外基础汉字: {sample}", file=sys.stderr)
    if non_cjk_missing:
        sample = ", ".join(f"{k!r}({v})" for k, v in non_cjk_missing.most_common(10))
        print(f"信息: nbest 含非基础汉字字符（映射 <unk>）: {sample}")
    return {
        "total_candidates": total_cands,
        "total_chars": total_chars,
        "cjk_unk": cjk_unk,
        "non_cjk_unk": non_cjk_unk,
    }


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="从系统词库构建字级封闭词表")
    parser.add_argument("--dict-db", type=Path, required=True, help="system_dict.db 路径")
    parser.add_argument("--out", type=Path, required=True, help="输出 vocab.json 路径")
    parser.add_argument(
        "--check-nbest",
        nargs="*",
        type=Path,
        default=[],
        help="可选校验盲测/开发集 nbest.jsonl 的词表外字符数",
    )
    args = parser.parse_args()

    vocab = CharVocab.from_dict_db(args.dict_db)
    vocab.save(args.out)
    print(f"词表已写入 {args.out}: vocab_size={vocab.vocab_size}, sha256={vocab.vocab_sha256[:16]}...")

    if args.check_nbest:
        stats = check_nbest_unk(vocab, args.check_nbest)
        print(
            f"nbest 词表覆盖校验: 候选 {stats['total_candidates']:,} 条, "
            f"总字数 {stats['total_chars']:,}, cjk_unk={stats['cjk_unk']}, non_cjk_unk={stats['non_cjk_unk']}"
        )
        if stats["cjk_unk"] > 0:
            return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
