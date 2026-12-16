#!/usr/bin/env python3
"""
S1-2 B-4 门禁：校验 `crates/rescore` release 产物零浮点推理指令与零 libm 浮点符号。

覆盖三层校验：
1. 源码守卫：确认 `crates/rescore/src/lib.rs` 启用了 `deny(clippy::float_arithmetic)`；
2. 汇编机器码校验：触发 `cargo rustc --release -p rescore [--target <t>] -- --emit=asm`，
   逐条扫描 `.text` 段中的全部指令，确认零 x87 / SSE / AVX / FMA / F16C / AArch64 NEON
   浮点算术、类型转换与比较指令，且零 `libm` / compiler-rt 浮点函数调用；
3. 目标归档校验：扫描 `target/[<t>/]release/deps/librescore-*.rlib` 确认无浮点 `libm` 外部符号引用。

用法：
    python tools/check_rescore_no_float.py
    python tools/check_rescore_no_float.py --target aarch64-unknown-linux-gnu
    python tools/check_rescore_no_float.py --target i686-pc-windows-msvc
"""

from __future__ import annotations

import argparse
import glob
import os
import re
import subprocess
import sys
from pathlib import Path

# Windows CI 默认 cp1252：中文输出会抛 UnicodeEncodeError（曾导致 S1-2 门禁在 CI 恒红）
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parent.parent

# x87 浮点算术/访存/比较/超越函数助记符
X87_FP_RE = re.compile(
    r"^(?:fadd|fsub|fsubr|fmul|fdiv|fdivr|fsqrt|fld|fst|fstp|fcom|fcomp|fcompp|"
    r"fucom|fucomp|fucompp|fcomi|fcomip|fucomi|fucomip|fild|fist|fistp|fisttp|"
    r"fchs|fabs|frndint|fscale|f2xm1|fyl2x|fyl2xp1|fpatan|fptan|fsin|fcos|fsincos|"
    r"fprem|fprem1|fxtract|fcmov\w+)(?:p|s|l|t|q)?$"
)

# x86 SSE / AVX / FMA / F16C 浮点算术、比较与类型转换助记符
# 注意：精确匹配以 ss/sd/ps/pd/ph 结尾（或 cvt*2s[sd]/s[sd]2*）的浮点操作，
# 放行编译器用于整数寄存器的纯位搬运/清零（vmovaps/movups/vmovss/xorps/vunpcklpd 等），
# 亦不误伤整数指令（如 vpabsd、vpaddd、vpsubd、vpmaddwd、vpmuludq）。
X86_SIMD_FP_RE = re.compile(
    r"^v?(?:"
    r"(?:add|sub|mul|div|sqrt|rsqrt|rcp|min|max|round|hadd|hsub|addsub|dp|"
    r"cmp\w*|comi|ucomi|fmadd\d*|fmsub\d*|fnmadd\d*|fnmsub\d*|"
    r"fmaddsub\d*|fmsubadd\d*|scale|reduce|range|getexp|getmant|fixupimm|rndscale)"
    r"(?:ss|sd|ps|pd|ph)"
    r"|(?:cvtt?(?:s[sd]|p[sd]|ph|si|dq|pd|ps|pi|u?qq)2(?:s[sd]|p[sd]|ph|si|dq|pi|u?qq))"
    r")$"
)

# AArch64 标量/NEON 浮点算术、比较与类型转换助记符（纯位搬运 fmov 允许）
AARCH64_FP_RE = re.compile(
    r"^(?:"
    r"f(?:add|addp|sub|mul|mulx|nmul|div|sqrt|madd|msub|nmadd|nmsub|mla|mls|"
    r"max|maxp|maxv|maxnm|maxnmp|maxnmv|min|minp|minv|minnm|minnmp|minnmv|"
    r"neg|abs|abd|cmp|cmpe|ccmp|ccmpe|cmge|cmgt|cmeq|cmle|cmlt|acge|acgt|csel|"
    r"cvt\w*|rint\w*|recpe|recps|recpx|rsqrte|rsqrts)"
    r"|[su]cvtf"
    r")$"
)

# 禁止出现的浮点 libm / compiler-rt 调用目标
FORBIDDEN_FP_CALLS = frozenset(
    {
        "expf",
        "exp",
        "exp2f",
        "exp2",
        "expm1f",
        "expm1",
        "logf",
        "log",
        "log2f",
        "log2",
        "log10f",
        "log10",
        "log1pf",
        "log1p",
        "powf",
        "pow",
        "sqrtf",
        "sqrt",
        "erff",
        "erf",
        "erfcf",
        "erfc",
        "tanhf",
        "tanh",
        "sinf",
        "sin",
        "cosf",
        "cos",
        "tanf",
        "tan",
        "fmaf",
        "fma",
        "__addsf3",
        "__subsf3",
        "__mulsf3",
        "__divsf3",
        "__adddf3",
        "__subdf3",
        "__muldf3",
        "__divdf3",
        "__floatsisf",
        "__floatunsisf",
        "__fixsfsi",
        "__fixunssfsi",
        "__extendsfdf2",
        "__truncdfsf2",
    }
)

CALL_MNEMONICS = frozenset({"call", "callq", "jmp", "jmpq", "bl", "b"})


def _deps_dir(target: str | None) -> Path:
    if target:
        return REPO_ROOT / "target" / target / "release" / "deps"
    return REPO_ROOT / "target" / "release" / "deps"


def _check_source_guard() -> None:
    lib_rs = REPO_ROOT / "crates" / "rescore" / "src" / "lib.rs"
    text = lib_rs.read_text(encoding="utf-8")
    if "deny(clippy::float_arithmetic)" not in text and "forbid(clippy::float_arithmetic)" not in text:
        raise SystemExit(
            "[FAIL] crates/rescore/src/lib.rs 缺少 deny/forbid(clippy::float_arithmetic) 守卫"
        )


def _emit_release_asm(target: str | None) -> Path:
    deps = _deps_dir(target)
    if deps.exists():
        for old in glob.glob(str(deps / "rescore-*.s")):
            try:
                os.remove(old)
            except OSError:
                pass

    cmd = ["cargo", "rustc", "--release", "-p", "rescore"]
    if target:
        cmd.extend(["--target", target])
    cmd.extend(["--", "--emit=asm"])
    print(f"[RUN]  {' '.join(cmd)}")
    proc = subprocess.run(cmd, cwd=REPO_ROOT, check=False)
    if proc.returncode != 0:
        raise SystemExit(f"[FAIL] cargo rustc --emit=asm 失败 (exit={proc.returncode})")

    candidates = glob.glob(str(deps / "rescore-*.s"))
    if not candidates:
        raise SystemExit(f"[FAIL] 未在 {deps} 找到生成的 rescore-*.s")
    return Path(max(candidates, key=os.path.getmtime))


def _normalize_call_target(raw_operand: str) -> str:
    op = raw_operand.strip()
    # 剥离尾注、PLT/RIP/MSVC __imp_ 前缀与下划线
    op = op.split()[0].rstrip(",")
    op = re.sub(r"\(%rip\)$", "", op)
    op = re.sub(r"@PLT$", "", op, flags=re.IGNORECASE)
    if op.startswith("*"):
        op = op[1:]
    if op.startswith("__imp_"):
        op = op[len("__imp_") :]
    if op.startswith("_") and op[1:] in FORBIDDEN_FP_CALLS:
        op = op[1:]
    return op


def _scan_asm(asm_path: Path) -> tuple[int, int, list[str], list[str]]:
    in_text = False
    cur_fn = "<top>"
    functions: set[str] = set()
    instr_count = 0
    fp_violations: list[str] = []
    call_violations: list[str] = []

    for lineno, raw_line in enumerate(
        asm_path.read_text(encoding="utf-8", errors="replace").splitlines(), 1
    ):
        # 去掉行尾注释（支持 AT&T `#`、ARM `//`）
        line = raw_line.split("//", 1)[0].split("#", 1)[0].strip()
        if not line:
            continue

        if line.startswith(".section"):
            in_text = ".text" in line
            continue
        if line == ".text" or line.startswith(".text\t") or line.startswith(".text "):
            in_text = True
            continue
        if line.startswith((".rdata", ".rodata", ".data", ".bss", ".xdata", ".pdata", ".debug")):
            in_text = False
            continue
        if not in_text:
            continue

        # 函数/标签行
        if line.endswith(":"):
            lbl = line[:-1].strip()
            if lbl and not lbl.startswith("."):
                cur_fn = lbl
                functions.add(lbl)
            continue
        if line.startswith("."):
            continue

        parts = line.split(None, 1)
        mnemonic = parts[0].lower()
        operand = parts[1].strip() if len(parts) > 1 else ""
        instr_count += 1

        if X87_FP_RE.match(mnemonic) or X86_SIMD_FP_RE.match(mnemonic) or AARCH64_FP_RE.match(mnemonic):
            fp_violations.append(f"{asm_path.name}:{lineno} [{cur_fn}] {line}")

        if mnemonic in CALL_MNEMONICS and operand:
            callee = _normalize_call_target(operand)
            if callee in FORBIDDEN_FP_CALLS:
                call_violations.append(f"{asm_path.name}:{lineno} [{cur_fn}] {line}")

    return len(functions), instr_count, fp_violations, call_violations


def _scan_rlib_symbols(target: str | None) -> list[str]:
    deps = _deps_dir(target)
    rlibs = sorted(glob.glob(str(deps / "librescore-*.rlib")), key=os.path.getmtime)
    if not rlibs:
        return []
    rlib = Path(rlibs[-1])
    blob = rlib.read_bytes()
    hits: list[str] = []
    # 只检查明确的 C/libm 浮点外部符号（带 NUL 边界避免误伤注释/路径子串）
    for sym in (
        b"\x00expf\x00",
        b"\x00logf\x00",
        b"\x00sqrtf\x00",
        b"\x00erff\x00",
        b"\x00tanhf\x00",
        b"\x00powf\x00",
        b"\x00fmaf\x00",
        b"\x00_expf\x00",
        b"\x00_logf\x00",
        b"\x00_sqrtf\x00",
        b"\x00_erff\x00",
        b"\x00_tanhf\x00",
        b"\x00_powf\x00",
        b"\x00_fmaf\x00",
    ):
        if sym in blob:
            name = sym.strip(b"\x00").decode("ascii")
            hits.append(f"{rlib.name}: forbidden symbol {name}")
    return hits


def main() -> int:
    parser = argparse.ArgumentParser(description="校验 rescore release 产物零浮点指令与符号")
    parser.add_argument("--target", default=None, help="Cargo target triple（默认当前主机架构）")
    parser.add_argument("--no-build", action="store_true", help="跳过 cargo rustc，直接扫描最新 .s")
    args = parser.parse_args()

    _check_source_guard()

    if args.no_build:
        deps = _deps_dir(args.target)
        candidates = glob.glob(str(deps / "rescore-*.s"))
        if not candidates:
            raise SystemExit(f"[FAIL] --no-build 模式下未在 {deps} 找到 rescore-*.s")
        asm_path = Path(max(candidates, key=os.path.getmtime))
    else:
        asm_path = _emit_release_asm(args.target)

    fn_cnt, instr_cnt, fp_hits, call_hits = _scan_asm(asm_path)
    rlib_hits = _scan_rlib_symbols(args.target)

    target_label = args.target or "host"
    print(
        f"[INFO] target={target_label} asm={asm_path.name} "
        f"functions={fn_cnt} text_instructions={instr_cnt}"
    )

    if instr_cnt == 0:
        print("[FAIL] .text 指令计数为 0，汇编解析异常", file=sys.stderr)
        return 1

    if fp_hits or call_hits or rlib_hits:
        for msg in fp_hits[:30]:
            print(f"[FAIL][FP-INSTR] {msg}", file=sys.stderr)
        for msg in call_hits[:30]:
            print(f"[FAIL][FP-CALL]  {msg}", file=sys.stderr)
        for msg in rlib_hits[:30]:
            print(f"[FAIL][FP-RLIB]  {msg}", file=sys.stderr)
        print(
            f"[FAIL] 检测到浮点违规: fp_instr={len(fp_hits)}, "
            f"fp_calls={len(call_hits)}, rlib_syms={len(rlib_hits)}",
            file=sys.stderr,
        )
        return 1

    print(
        "[PASS] rescore release 产物零浮点推理校验通过 "
        "(fp_instr=0, fp_libm_calls=0, fp_rlib_syms=0, deny(clippy::float_arithmetic)=ok)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
