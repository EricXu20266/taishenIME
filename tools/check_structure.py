#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""泰深输入法全平台架构边界自检（对应 ARCHITECTURE-OMNIPLATFORM.md §2.3 / §9 / S0-3）。
可独立运行于 Linux/macOS/Windows，也由 tools/check-structure.ps1 调用。
"""
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# §2.3 允许的 workspace 内部依赖白名单（外部 crate 另行校验）
ALLOWED_INTERNAL_DEPS = {
    "protocol": set(),
    "dict": {"protocol"},
    "rescore": {"protocol"},
    "core_engine": {"protocol", "dict", "rescore"},
    "interp": {"protocol"},
    "compiler": {"protocol", "core_engine", "interp", "dict", "rescore"},
    "runtime": {"protocol", "core_engine", "dict", "interp"},
    "trace": {"protocol"},
    "xtask": set(),
    "corpus_invert": {"taishen_engine"},
    "taishen_engine": set(),
}

# N2: protocol 源码禁用平台键码标识符
N2_BANNED = re.compile(r"\b(vk_[a-z0-9_]+|scan_code|keycode|win32|hwnd|hkl|cmd_key)\b", re.I)

# N12: core / dict / interp / protocol / rescore 禁止任何网络 crate 与 std::net
N12_NO_NET_CRATES = {"protocol", "dict", "rescore", "core_engine", "interp"}
N12_NET_CRATES = {"reqwest", "hyper", "h2", "ureq", "curl", "tungstenite", "tokio-tungstenite"}

# C1: 禁止出现在 C++ 适配层的历史全局业务符号（S0-3 红项登记表，S0.5/S2 逐条清零）
C1_BANNED_CPP_SYMBOLS = [
    ("g_lastCommitEndsWithDigit", "platform/windows/src/tsf_keyevent.cpp", "S2-3 清零"),
    ("g_lastCommitEndsWithDigit", "platform/windows/src/tsf_key_sink.cpp", "S2-3 清零"),
    ("g_lastCommitEndsWithDigit", "platform/windows/src/imm32/imm32_ime.cpp", "S2-3 清零"),
    ("g_lastCommitEndsWithDigit", "platform/windows/src/imm32/imm32_ipc.cpp", "S2-3 清零"),
    ("g_pairPunctEnabled", "platform/windows/src/tsf_keyevent.cpp", "S2-3 清零"),
    ("g_fullWidth", "platform/windows/src/tsf_keyevent.cpp", "S2-3 清零"),
    ("EvalEngineKeyEat", "platform/windows/src/tsf_keyevent.cpp", "S0.5-5 清零"),
    ("EvalPreEngineEat", "platform/windows/src/tsf_keyevent.cpp", "S0.5-5 清零"),
]


def check_cargo_metadata():
    failed = 0
    env = dict(os.environ)
    cargo_bin = str(Path.home() / ".cargo" / "bin")
    env["PATH"] = f"{cargo_bin}{os.pathsep}{env.get('PATH', '')}" if env.get("PATH") else cargo_bin
    proc = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        env=env,
    )
    if proc.returncode != 0:
        print(f"[FAIL] cargo metadata failed: {proc.stderr.strip()}")
        return 1

    meta = json.loads(proc.stdout)
    ws_names = {p["name"] for p in meta["packages"]}

    for pkg in meta["packages"]:
        name = pkg["name"]
        normal_deps = [d["name"] for d in pkg["dependencies"] if d.get("kind") is None]
        internal_deps = {d for d in normal_deps if d in ws_names}

        # §2.3 依赖矩阵
        if name in ALLOWED_INTERNAL_DEPS:
            illegal = internal_deps - ALLOWED_INTERNAL_DEPS[name]
            if illegal:
                print(f"[FAIL] §2.3 依赖违规: {name} 禁止依赖 {sorted(illegal)}")
                failed += 1

        # C2: protocol 仅依赖 serde + heapless；interp 仅依赖 protocol + postcard（§2.3）
        if name == "protocol":
            allowed_c2 = {"serde", "heapless"}
            extra = set(normal_deps) - allowed_c2
            if extra:
                print(f"[FAIL] C2 违规: protocol 只允许依赖 serde + heapless，实际多出 {sorted(extra)}")
                failed += 1
            else:
                print("[OK]   C2: protocol 仅依赖 serde + heapless")
        if name == "interp":
            allowed_interp = {"protocol", "postcard"}
            extra = set(normal_deps) - allowed_interp
            if extra:
                print(f"[FAIL] §2.3 违规: interp 只允许依赖 protocol + postcard，实际多出 {sorted(extra)}")
                failed += 1
            else:
                print("[OK]   §2.3: interp 仅依赖 protocol + postcard")

        # N12: 禁止网络 crate
        if name in N12_NO_NET_CRATES:
            bad_net = set(normal_deps) & N12_NET_CRATES
            if bad_net:
                print(f"[FAIL] N12 违规: {name} 禁止依赖网络 crate {sorted(bad_net)}")
                failed += 1

    if failed == 0:
        print("[OK]   §2.3 workspace 依赖图与 N12 依赖检查通过")
    return failed


def check_n2_protocol():
    failed = 0
    proto_src = ROOT / "crates/protocol/src"
    for p in proto_src.rglob("*.rs"):
        text = p.read_text(encoding="utf-8", errors="ignore")
        for lineno, line in enumerate(text.splitlines(), 1):
            m = N2_BANNED.search(line)
            if m:
                print(f"[FAIL] N2 违规: {p.relative_to(ROOT)}:{lineno} 出现禁用平台词 `{m.group(0)}`")
                failed += 1
    if failed == 0:
        print("[OK]   N2: crates/protocol/src 零平台键码词汇")
    return failed


def check_n12_source_scan():
    failed = 0
    for sub in ["crates/protocol/src", "crates/dict/src", "crates/rescore/src", "crates/core/src", "crates/interp/src"]:
        base = ROOT / sub
        if not base.exists():
            continue
        for p in base.rglob("*.rs"):
            text = p.read_text(encoding="utf-8", errors="ignore")
            if "std::net" in text:
                print(f"[FAIL] N12 违规: {p.relative_to(ROOT)} 引用了 std::net")
                failed += 1
    if failed == 0:
        print("[OK]   N12: core/dict/interp/protocol/rescore 零 std::net 引用")
    return failed


def check_c1_registered_red_list():
    # S0-3: 允许已知红项，但必须逐条登记并透出剩余数量；同时扫描整个 platform/windows/src 防迁移漏网
    win_src = ROOT / "platform/windows/src"
    cpp_texts = {}
    if win_src.exists():
        for p in win_src.rglob("*"):
            if p.suffix in {".cpp", ".h"}:
                cpp_texts[p.relative_to(ROOT).as_posix()] = p.read_text(
                    encoding="utf-8", errors="ignore"
                )

    registered_by_sym = {}
    for sym, expected_rel, target in C1_BANNED_CPP_SYMBOLS:
        registered_by_sym.setdefault(sym, {})[expected_rel] = target

    present = []
    unregistered = []
    for sym, allowed_map in registered_by_sym.items():
        for rel, text in sorted(cpp_texts.items()):
            if sym in text:
                if rel in allowed_map:
                    present.append((sym, rel, allowed_map[rel]))
                else:
                    unregistered.append((sym, rel, sorted(allowed_map)))

    if present:
        print(f"[INFO] C1 已知登记红项（剩余 {len(present)} 项，待 S0.5/S2 清零）：")
        for sym, rel, target in present:
            print(f"       - {sym} ({rel}) -> {target}")
    else:
        print("[OK]   C1: C++ 适配层业务符号红项已全部清零")
    if unregistered:
        for sym, rel, allowed in unregistered:
            print(f"[FAIL] C1 未登记扩散: {sym} 出现在 {rel}（登记位置仅允许 {', '.join(allowed)}）")
        return len(unregistered)
    return 0


def main():
    failed = 0
    failed += check_cargo_metadata()
    failed += check_n2_protocol()
    failed += check_n12_source_scan()
    failed += check_c1_registered_red_list()
    if failed > 0:
        print(f"\n[FAIL] 全平台架构不变量检查共失败 {failed} 项")
        sys.exit(1)
    print("[PASS] 全平台架构不变量检查通过")


if __name__ == "__main__":
    main()
