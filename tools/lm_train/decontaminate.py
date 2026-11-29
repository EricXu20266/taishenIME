"""训练语料严格去污染工具（6-gram + 短句精确黑名单）。"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterable


HANZI_CHAR_RE = re.compile(r"[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]")
HANZI_BLOCK_RE = re.compile(r"[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]+")


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def default_eval_sources(root: Path | None = None) -> tuple[list[Path], Path | None]:
    base = root or repo_root()
    tsv_paths: list[Path] = []
    blind = base / "engine" / "tests" / "sentence-blind-500.tsv"
    if blind.exists():
        tsv_paths.append(blind)
    exam = base / "engine" / "tests" / "exam-cases.tsv"
    return tsv_paths, (exam if exam.exists() else None)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def extract_blind_texts(tsv_path: Path) -> list[str]:
    texts: list[str] = []
    with tsv_path.open("r", encoding="utf-8", errors="ignore") as f:
        for raw in f:
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) >= 4:
                expected = parts[3].strip()
                if expected:
                    texts.append(expected)
    return texts


def extract_exam_texts(exam_path: Path) -> list[str]:
    texts: list[str] = []
    with exam_path.open("r", encoding="utf-8", errors="ignore") as f:
        for raw in f:
            line = raw.strip()
            if not line or line.startswith("#") or line.startswith("["):
                continue
            parts = line.split("\t")
            if len(parts) < 2:
                continue
            assertion = parts[1].strip()
            if not assertion or assertion.startswith("@") or assertion.startswith("!"):
                continue
            if assertion.startswith(">"):
                for seg in assertion.split(">"):
                    seg = seg.strip()
                    if seg:
                        texts.append(seg)
            else:
                texts.append(assertion)
    return texts


@dataclass
class Decontaminator:
    sixgrams: set[str] = field(default_factory=set)
    short_exact: set[str] = field(default_factory=set)
    source_texts: int = 0
    source_files: list[str] = field(default_factory=list)

    def add_text(self, text: str) -> None:
        self.source_texts += 1
        for block in HANZI_BLOCK_RE.findall(text):
            n = len(block)
            if n >= 6:
                for i in range(n - 5):
                    self.sixgrams.add(block[i : i + 6])
            elif n >= 2:
                self.short_exact.add(block)

    @classmethod
    def from_eval_files(
        cls,
        eval_tsvs: Iterable[Path] = (),
        exam_tsv: Path | None = None,
        extra_texts: Iterable[str] = (),
    ) -> "Decontaminator":
        obj = cls()
        for p in eval_tsvs:
            p = Path(p)
            obj.source_files.append(str(p))
            for txt in extract_blind_texts(p):
                obj.add_text(txt)
        if exam_tsv is not None:
            exam_tsv = Path(exam_tsv)
            obj.source_files.append(str(exam_tsv))
            for txt in extract_exam_texts(exam_tsv):
                obj.add_text(txt)
        for txt in extra_texts:
            obj.add_text(txt)
        return obj

    @classmethod
    def default(cls) -> "Decontaminator":
        tsvs, exam = default_eval_sources()
        return cls.from_eval_files(eval_tsvs=tsvs, exam_tsv=exam)

    def is_contaminated_blocks(self, blocks: list[str]) -> str | None:
        if not blocks:
            return None
        short_exact = self.short_exact
        for b in blocks:
            if len(b) < 6 and b in short_exact:
                return "exact"
        joined = "".join(blocks) if len(blocks) > 1 else blocks[0]
        if len(joined) < 6 and joined in short_exact:
            return "exact"
        if len(joined) >= 6:
            sixgrams = self.sixgrams
            for i in range(len(joined) - 5):
                if joined[i : i + 6] in sixgrams:
                    return "6gram"
        return None

    def is_contaminated(self, line: str) -> str | None:
        return self.is_contaminated_blocks(HANZI_BLOCK_RE.findall(line))


def collect_corpus_files(inputs: list[Path]) -> list[Path]:
    files: list[Path] = []
    for p in inputs:
        if p.is_dir():
            files.extend(sorted(x for x in p.iterdir() if x.is_file() and x.suffix == ".txt"))
        elif p.is_file():
            files.append(p)
        else:
            raise FileNotFoundError(f"输入路径不存在: {p}")
    return files


def scan_or_filter_files(
    files: list[Path],
    decontam: Decontaminator,
    out_dir: Path | None = None,
    dry_run: bool = True,
) -> dict[str, object]:
    scanned_lines = 0
    removed_lines = 0
    sixgram_hits = 0
    exact_hits = 0
    file_stats: list[dict[str, object]] = []

    if out_dir is not None and not dry_run:
        out_dir.mkdir(parents=True, exist_ok=True)

    for fp in files:
        f_scanned = 0
        f_removed = 0
        f_six = 0
        f_exact = 0
        writer = None
        if out_dir is not None and not dry_run:
            writer = (out_dir / fp.name).open("w", encoding="utf-8", newline="\n")
        try:
            with fp.open("r", encoding="utf-8", errors="ignore") as f:
                for line in f:
                    f_scanned += 1
                    hit = decontam.is_contaminated(line)
                    if hit == "6gram":
                        f_removed += 1
                        f_six += 1
                        continue
                    if hit == "exact":
                        f_removed += 1
                        f_exact += 1
                        continue
                    if writer is not None:
                        writer.write(line)
        finally:
            if writer is not None:
                writer.close()

        scanned_lines += f_scanned
        removed_lines += f_removed
        sixgram_hits += f_six
        exact_hits += f_exact
        file_stats.append(
            {
                "name": fp.name,
                "sha256": sha256_file(fp),
                "scanned_lines": f_scanned,
                "removed_lines": f_removed,
                "sixgram_hits": f_six,
                "exact_hits": f_exact,
            }
        )

    return {
        "sixgram_vocab_size": len(decontam.sixgrams),
        "short_exact_size": len(decontam.short_exact),
        "scanned_lines": scanned_lines,
        "removed_lines": removed_lines,
        "sixgram_hits": sixgram_hits,
        "exact_hits": exact_hits,
        "files": file_stats,
    }


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description="训练语料去污染扫描/过滤工具")
    parser.add_argument("--inputs", nargs="+", type=Path, required=True, help="语料文件或目录")
    parser.add_argument("--eval-tsv", action="append", type=Path, default=[], help="追加评测 TSV（第 4 列为期望文本）")
    parser.add_argument("--no-default-eval", action="store_true", help="不自动加载默认 blind-500 与 exam-cases")
    parser.add_argument("--out-dir", type=Path, default=None, help="过滤后输出目录")
    parser.add_argument("--dry-run", action="store_true", help="只审计不写出文件")
    parser.add_argument("--report-json", type=Path, default=None, help="写入 JSON 报告路径")
    args = parser.parse_args()

    tsvs: list[Path] = []
    exam: Path | None = None
    if not args.no_default_eval:
        tsvs, exam = default_eval_sources()
    tsvs.extend(args.eval_tsv)

    decontam = Decontaminator.from_eval_files(eval_tsvs=tsvs, exam_tsv=exam)
    files = collect_corpus_files(args.inputs)
    dry_run = args.dry_run or args.out_dir is None
    report = scan_or_filter_files(files, decontam, out_dir=args.out_dir, dry_run=dry_run)
    print(json.dumps(report, ensure_ascii=False, indent=2))
    if args.report_json is not None:
        args.report_json.parent.mkdir(parents=True, exist_ok=True)
        args.report_json.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
