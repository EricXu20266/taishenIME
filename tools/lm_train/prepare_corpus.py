"""同源语料流式去污染、字级编码与 memmap 二进制分片落盘工具。"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
import time
from array import array
from pathlib import Path
from typing import BinaryIO

sys.path.insert(0, str(Path(__file__).resolve().parent))

import decontaminate
from vocab import CharVocab, UNK_ID


FLUSH_TOKENS_THRESHOLD = 1_000_000
WIKI_JUNK_KEYWORDS = (
    "已删除",
    "侵犯版权",
    "已上载",
    "内容为",
    "空白之前",
    "此处插入非格式化文本",
    "重定向",
    "消歧义",
    "参考文献",
    "外部链接",
    "维基百科",
    "维基人",
)


def _detect_source_kind(path: Path) -> str:
    """区分盲测 TSV（4+ 列，第 4 列为期望文本）与 exam/简单词表（2 列，第 2 列为断言文本）。"""
    if "exam" in path.name.lower():
        return "exam"
    with path.open("r", encoding="utf-8", errors="ignore") as f:
        for raw in f:
            line = raw.strip()
            if not line or line.startswith("#") or line.startswith("["):
                continue
            parts = line.split("\t")
            return "blind" if len(parts) >= 4 else "exam"
    return "blind"


def load_decontaminator(blacklist_sources: list[Path] | None) -> decontaminate.Decontaminator:
    if not blacklist_sources:
        return decontaminate.Decontaminator.default()

    dec = decontaminate.Decontaminator()
    for p in blacklist_sources:
        p = Path(p)
        if not p.exists():
            raise FileNotFoundError(f"去污染黑名单文件不存在: {p}")
        dec.source_files.append(p.name)
        kind = _detect_source_kind(p)
        texts = (
            decontaminate.extract_exam_texts(p)
            if kind == "exam"
            else decontaminate.extract_blind_texts(p)
        )
        for txt in texts:
            dec.add_text(txt)
    return dec


def collect_named_files(inputs: list[Path]) -> list[tuple[Path, str]]:
    """收集语料文件并生成不含本机盘符/用户目录的相对展示名。"""
    named: list[tuple[Path, str]] = []
    for raw in inputs:
        p = Path(raw)
        if p.is_dir():
            for fp in sorted(x for x in p.iterdir() if x.is_file() and x.suffix == ".txt"):
                named.append((fp, f"{p.name}/{fp.name}"))
        elif p.is_file():
            named.append((p, p.name))
        else:
            raise FileNotFoundError(f"语料输入路径不存在: {p}")
    return named


class _BinarySplitWriter:
    """带分块刷盘的 tokens(u16)/offsets(u64)/line_ids(u32) 二进制写出器。"""

    def __init__(self, out_dir: Path, prefix: str) -> None:
        self.tok_path = out_dir / f"{prefix}_tokens.bin"
        self.off_path = out_dir / f"{prefix}_offsets.bin"
        self.lid_path = out_dir / f"{prefix}_line_ids.bin"
        self.f_tok: BinaryIO = self.tok_path.open("wb")
        self.f_off: BinaryIO = self.off_path.open("wb")
        self.f_lid: BinaryIO = self.lid_path.open("wb")

        self.tok_buf = array("H")
        self.off_buf = array("Q", [0])
        self.lid_buf = array("I")
        self.total_tokens = 0
        self.total_spans = 0
        self.unk_tokens = 0

    def append_span(self, ids: list[int], line_id: int, unk_cnt: int) -> None:
        self.tok_buf.extend(ids)
        self.total_tokens += len(ids)
        self.total_spans += 1
        self.unk_tokens += unk_cnt
        self.off_buf.append(self.total_tokens)
        self.lid_buf.append(line_id & 0xFFFFFFFF)
        if len(self.tok_buf) >= FLUSH_TOKENS_THRESHOLD:
            self.flush()

    def flush(self) -> None:
        for buf, fh in (
            (self.tok_buf, self.f_tok),
            (self.off_buf, self.f_off),
            (self.lid_buf, self.f_lid),
        ):
            if buf:
                if sys.byteorder != "little":
                    buf.byteswap()
                buf.tofile(fh)
                del buf[:]

    def close(self) -> None:
        self.flush()
        self.f_tok.close()
        self.f_off.close()
        self.f_lid.close()


def prepare_corpus(
    vocab: CharVocab,
    corpus_inputs: list[Path],
    out_dir: Path,
    blacklist_sources: list[Path] | None = None,
    val_ratio: float = 0.005,
    max_unk_ratio: float = 0.10,
    min_span_len: int = 2,
    use_decontam: bool = True,
    clean_wiki: bool = False,
) -> dict[str, object]:
    if not (0.0 <= val_ratio < 0.5):
        raise ValueError(f"val_ratio 必须在 [0.0, 0.5) 之间，实得 {val_ratio}")
    if min_span_len < 1:
        raise ValueError(f"min_span_len 必须 >= 1，实得 {min_span_len}")

    t0 = time.time()
    out_dir.mkdir(parents=True, exist_ok=True)

    dec = load_decontaminator(blacklist_sources) if use_decontam else None
    named_files = collect_named_files(corpus_inputs)
    if not named_files:
        raise ValueError("未找到任何语料文件")

    c2i_get = vocab.char_to_id.get
    hanzi_re = decontaminate.HANZI_BLOCK_RE
    val_thresh = int(val_ratio * (1 << 64))
    blake2b = hashlib.blake2b

    train_w = _BinarySplitWriter(out_dir, "train")
    val_w = _BinarySplitWriter(out_dir, "val")

    lines_scanned = 0
    lines_with_hanzi = 0
    lines_removed_ngram = 0
    lines_removed_exact = 0
    lines_skipped_wiki_junk = 0
    spans_skipped_short = 0
    spans_skipped_unk = 0
    global_line_id = 0
    source_records: list[dict[str, object]] = []

    try:
        for fi, (fp, rel_name) in enumerate(named_files, start=1):
            f_sha = decontaminate.sha256_file(fp)
            f_bytes = fp.stat().st_size
            f_scanned = 0
            f_removed = 0

            with fp.open("r", encoding="utf-8", errors="ignore") as f:
                for line in f:
                    f_scanned += 1
                    lines_scanned += 1
                    blocks = hanzi_re.findall(line)
                    if not blocks:
                        continue
                    lines_with_hanzi += 1

                    if dec is not None:
                        hit = dec.is_contaminated_blocks(blocks)
                        if hit is not None:
                            f_removed += 1
                            if hit == "6gram":
                                lines_removed_ngram += 1
                            else:
                                lines_removed_exact += 1
                            continue

                    if clean_wiki and any(kw in line for kw in WIKI_JUNK_KEYWORDS):
                        lines_skipped_wiki_junk += 1
                        continue

                    global_line_id += 1
                    is_val = False
                    if val_thresh > 0:
                        digest = blake2b(line.encode("utf-8", errors="ignore"), digest_size=8).digest()
                        is_val = int.from_bytes(digest, "little") < val_thresh
                    writer = val_w if is_val else train_w

                    for span in blocks:
                        slen = len(span)
                        if slen < min_span_len:
                            spans_skipped_short += 1
                            continue
                        ids: list[int] = []
                        unk_cnt = 0
                        for ch in span:
                            tid = c2i_get(ch, UNK_ID)
                            if tid == UNK_ID:
                                unk_cnt += 1
                            ids.append(tid)
                        if unk_cnt > max_unk_ratio * slen:
                            spans_skipped_unk += 1
                            continue
                        writer.append_span(ids, global_line_id, unk_cnt)

            elapsed = time.time() - t0
            print(
                f"[{elapsed:6.1f}s] [{fi}/{len(named_files)}] {rel_name} ({f_bytes / 1e6:.1f} MB): "
                f"行 {f_scanned:,}, 去污剔除 {f_removed:,}, "
                f"累计 train={train_w.total_tokens:,} / val={val_w.total_tokens:,} tok",
                flush=True,
            )
            source_records.append(
                {
                    "name": rel_name,
                    "bytes": f_bytes,
                    "sha256": f_sha,
                    "scanned_lines": f_scanned,
                    "removed_lines": f_removed,
                }
            )
    finally:
        train_w.close()
        val_w.close()

    manifest = {
        "schema_version": 1,
        "vocab_size": vocab.vocab_size,
        "vocab_sha256": vocab.vocab_sha256,
        "val_ratio": val_ratio,
        "max_unk_ratio": max_unk_ratio,
        "min_span_len": min_span_len,
        "use_decontam": use_decontam,
        "clean_wiki": clean_wiki,
        "decontamination": {
            "blacklist_sixgrams": len(dec.sixgrams) if dec else 0,
            "blacklist_short_exact": len(dec.short_exact) if dec else 0,
            "lines_scanned": lines_scanned,
            "lines_with_hanzi": lines_with_hanzi,
            "lines_removed_total": lines_removed_ngram + lines_removed_exact,
            "lines_removed_ngram": lines_removed_ngram,
            "lines_removed_exact": lines_removed_exact,
        },
        "filtering": {
            "lines_skipped_wiki_junk": lines_skipped_wiki_junk,
            "spans_skipped_short": spans_skipped_short,
            "spans_skipped_unk": spans_skipped_unk,
        },
        "train_spans": train_w.total_spans,
        "train_tokens": train_w.total_tokens,
        "train_unk_tokens": train_w.unk_tokens,
        "val_spans": val_w.total_spans,
        "val_tokens": val_w.total_tokens,
        "val_unk_tokens": val_w.unk_tokens,
        "sources": source_records,
    }
    manifest_path = out_dir / "corpus_manifest.json"
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    print(
        f"[{time.time() - t0:6.1f}s] 数据准备完成: train={train_w.total_spans:,} spans ({train_w.total_tokens:,} tok), "
        f"val={val_w.total_spans:,} spans ({val_w.total_tokens:,} tok), "
        f"去污剔除 {lines_removed_ngram + lines_removed_exact:,}/{lines_scanned:,} 行"
    )
    return manifest


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="同源语料流式去污染与 memmap 二进制数据集构建")
    parser.add_argument("--vocab", type=Path, required=True, help="vocab.json 路径")
    parser.add_argument("--corpus", nargs="+", type=Path, required=True, help="语料文件或目录列表")
    parser.add_argument("--blacklist-sources", nargs="*", type=Path, default=None, help="去污染黑名单 TSV 列表")
    parser.add_argument("--out-dir", type=Path, required=True, help="二进制数据输出目录")
    parser.add_argument("--val-ratio", type=float, default=0.005, help="验证集按行切分比例（默认 0.005）")
    parser.add_argument("--max-unk-ratio", type=float, default=0.10, help="片段最大 <unk> 占比阈值（默认 0.10）")
    parser.add_argument("--min-span-len", type=int, default=2, help="最小片段长度（默认 2）")
    parser.add_argument("--clean-wiki", action="store_true", help="过滤含维基管理/导航模板关键词的噪声行")
    parser.add_argument("--no-decontam", action="store_true", help="禁用去污染（仅测试用途）")
    args = parser.parse_args()

    vocab = CharVocab.load(args.vocab)
    prepare_corpus(
        vocab=vocab,
        corpus_inputs=args.corpus,
        out_dir=args.out_dir,
        blacklist_sources=args.blacklist_sources,
        val_ratio=args.val_ratio,
        max_unk_ratio=args.max_unk_ratio,
        min_span_len=args.min_span_len,
        use_decontam=not args.no_decontam,
        clean_wiki=args.clean_wiki,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
