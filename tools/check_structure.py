#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""泰深输入法全平台架构边界自检（对应 ARCHITECTURE-OMNIPLATFORM.md §2.3 / §9 / S0-3）。
可独立运行于 Linux/macOS/Windows，也由 tools/check-structure.ps1 调用。
"""
import json
import math
import os
import re
import subprocess
import sys
import tomllib
from collections import deque
from pathlib import Path

# 中文 Windows 默认 GBK 控制台下统一 UTF-8 输出，防止打印中文/符号报错
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")

ROOT = Path(__file__).resolve().parent.parent

# §2.3 允许的 workspace 内部依赖白名单（外部 crate 另行校验）
ALLOWED_INTERNAL_DEPS = {
    "protocol": set(),
    "dict": {"protocol"},
    "rescore": {"protocol"},
    "core_engine": {"protocol", "dict", "rescore"},
    "interp": {"protocol"},
    "classify_dag": {"protocol", "core_engine"},
    "compiler": {"protocol", "core_engine", "interp", "dict", "rescore", "classify_dag"},
    "runtime": {"protocol", "core_engine", "dict", "interp", "rescore", "classify_dag"},
    "trace": {"protocol"},
    "objective": set(),
    "xtask": {"objective"},
    "eval": {"runtime"},
    "corpus_invert": {"runtime", "eval"},
}

# N2: protocol 源码禁用平台键码标识符
N2_BANNED = re.compile(r"\b(vk_[a-z0-9_]+|scan_code|keycode|win32|hwnd|hkl|cmd_key)\b", re.I)

# N12: core / dict / interp / protocol / rescore / classify_dag 禁止任何网络 crate（含传递依赖）与网络标准库调用
N12_NO_NET_CRATES = {"protocol", "dict", "rescore", "core_engine", "interp", "classify_dag"}
N12_NET_CRATES = {
    "reqwest",
    "hyper",
    "hyper-util",
    "h2",
    "ureq",
    "curl",
    "tungstenite",
    "tokio-tungstenite",
    "socket2",
    "mio",
    "quinn",
}
N12_NET_SOURCE_PATTERNS = [
    re.compile(r"\bstd::net\b"),
    re.compile(r"\buse\s+std::\{[^}]*\bnet\b"),
    re.compile(r"\b(TcpStream|TcpListener|UdpSocket|ToSocketAddrs)\b"),
]

# C1: 禁止出现在 C++ 适配层的历史全局业务符号（S0-3 红项登记表，S0.5/S2 逐条清零）
C1_BANNED_CPP_SYMBOLS = [
    ("g_lastCommitEndsWithDigit", "platform/windows/include/tsf_keyevent.h", "S2-3 清零"),
    ("g_lastCommitEndsWithDigit", "platform/windows/src/tsf_keyevent.cpp", "S2-3 清零"),
    ("g_lastCommitEndsWithDigit", "platform/windows/src/tsf_key_sink.cpp", "S2-3 清零"),
    ("g_lastCommitEndsWithDigit", "platform/windows/src/imm32/imm32_ime.cpp", "S2-3 清零"),
    ("g_lastCommitEndsWithDigit", "platform/windows/src/imm32/imm32_ipc.cpp", "S2-3 清零"),
    ("g_pairPunctEnabled", "platform/windows/src/tsf_keyevent.cpp", "S2-3 清零"),
    ("g_fullWidth", "platform/windows/src/tsf_keyevent.cpp", "S2-3 清零"),
]

# C1 已清零符号（S0.5-5 + F8 任务单 D1 补录）：严禁在 platform/windows/{src,include} 任意位置重新出现
C1_STRICT_BANNED_CPP_SYMBOLS = (
    "EvalEngineKeyEat",
    "EvalPreEngineEat",
    "ShouldEatKeyRemote",
    "RemoteEngineMirror",
    # F5 已清零的本地标点副本（F8 任务单 D1 要求纳入严禁回归名单）
    "tryHandleRemotePunct",
    "IsCharBeforeCaretAsciiDigit",
    # E1 已清零的本地前缀消费提交（任务单 E1 提交 2：大写字母/标点前缀统一走
    # ClassifyKey → KeyIntent → StepEvent，DLL 侧不得再本地拼前缀提交）
    "consumePrefixForPunct",
    "ConsumePrefixForPunctLocked",
)


def _collect_normal_transitive_deps(resolve_nodes, start_id, pkg_name_by_id):
    """沿 normal（非 dev/build）依赖边 BFS 收集全部传递依赖包名。"""
    node_by_id = {n["id"]: n for n in resolve_nodes}
    visited = set()
    queue = deque([start_id])
    result = set()
    while queue:
        cur = queue.popleft()
        node = node_by_id.get(cur)
        if not node:
            continue
        for dep in node.get("deps", []):
            dep_kinds = dep.get("dep_kinds") or []
            # 仅沿 normal 依赖边传播（kind 为 None）；忽略 dev/build 依赖
            is_normal = (not dep_kinds) or any(k.get("kind") is None for k in dep_kinds)
            if not is_normal:
                continue
            dep_id = dep["pkg"]
            if dep_id not in visited:
                visited.add(dep_id)
                name = pkg_name_by_id.get(dep_id)
                if name:
                    result.add(name)
                queue.append(dep_id)
    return result


def check_cargo_metadata():
    failed = 0
    env = dict(os.environ)
    cargo_bin = str(Path.home() / ".cargo" / "bin")
    env["PATH"] = f"{cargo_bin}{os.pathsep}{env.get('PATH', '')}" if env.get("PATH") else cargo_bin
    # 显式 UTF-8 解码，避免中文 Windows 默认 GBK 抛 UnicodeDecodeError（P0-1）
    proc = subprocess.run(
        ["cargo", "metadata", "--format-version", "1"],
        cwd=ROOT,
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        env=env,
    )
    if proc.returncode != 0:
        print(f"[FAIL] cargo metadata failed: {proc.stderr.strip()}")
        return 1

    meta = json.loads(proc.stdout)
    ws_member_ids = set(meta.get("workspace_members") or [])
    pkg_by_id = {p["id"]: p for p in meta["packages"]}
    pkg_name_by_id = {p["id"]: p["name"] for p in meta["packages"]}
    ws_pkgs = [pkg_by_id[pid] for pid in ws_member_ids if pid in pkg_by_id]
    ws_names = {p["name"] for p in ws_pkgs}
    resolve_nodes = (meta.get("resolve") or {}).get("nodes") or []

    for pkg in ws_pkgs:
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

        # N12: 禁止网络 crate（直接 + 全部传递依赖）
        if name in N12_NO_NET_CRATES:
            all_deps = set(normal_deps) | _collect_normal_transitive_deps(
                resolve_nodes, pkg["id"], pkg_name_by_id
            )
            bad_net = all_deps & N12_NET_CRATES
            if bad_net:
                print(f"[FAIL] N12 违规: {name} 禁止直接或传递依赖网络 crate {sorted(bad_net)}")
                failed += 1

    if failed == 0:
        print("[OK]   §2.3 workspace 依赖图与 N12 传递依赖检查通过")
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
            for lineno, line in enumerate(text.splitlines(), 1):
                for pat in N12_NET_SOURCE_PATTERNS:
                    m = pat.search(line)
                    if m:
                        print(
                            f"[FAIL] N12 违规: {p.relative_to(ROOT)}:{lineno} 命中网络标准库模式 `{m.group(0)}`"
                        )
                        failed += 1
    if failed == 0:
        print("[OK]   N12: core/dict/interp/protocol/rescore 零网络标准库引用")
    return failed


def check_protocol_ipc_sync():
    """校验 crates/schema/protocol.toml 与 C++ render_ipc.h 的 IPC 版本一致（P1-2 防双真源漂移）。"""
    proto_toml = ROOT / "crates/schema/protocol.toml"
    ipc_hdr = ROOT / "platform/windows/include/render_ipc.h"
    if not proto_toml.exists() or not ipc_hdr.exists():
        return 0
    toml_text = proto_toml.read_text(encoding="utf-8", errors="ignore")
    hdr_text = ipc_hdr.read_text(encoding="utf-8", errors="ignore")

    m_min_toml = re.search(r"^min_ipc_version\s*=\s*(\d+)", toml_text, re.M)
    m_cur_toml = re.search(r"^current_ipc_version\s*=\s*(\d+)", toml_text, re.M)
    m_min_cpp = re.search(r"kMinSupportedIpcVersion\s*=\s*(\d+)", hdr_text)
    m_cur_cpp = re.search(r"kRenderIpcVersion\s*=\s*(\d+)", hdr_text)
    if not all([m_min_toml, m_cur_toml, m_min_cpp, m_cur_cpp]):
        print("[FAIL] protocol.toml / render_ipc.h 缺少 IPC 版本常量，无法对账")
        return 1

    failed = 0
    if int(m_min_toml.group(1)) != int(m_min_cpp.group(1)):
        print(
            f"[FAIL] IPC 版本双真源漂移: protocol.toml min_ipc_version={m_min_toml.group(1)} "
            f"!= render_ipc.h kMinSupportedIpcVersion={m_min_cpp.group(1)}"
        )
        failed += 1
    if int(m_cur_toml.group(1)) != int(m_cur_cpp.group(1)):
        print(
            f"[FAIL] IPC 版本双真源漂移: protocol.toml current_ipc_version={m_cur_toml.group(1)} "
            f"!= render_ipc.h kRenderIpcVersion={m_cur_cpp.group(1)}"
        )
        failed += 1
    if failed == 0:
        print(
            f"[OK]   protocol.toml 与 render_ipc.h IPC 版本一致 "
            f"(min={m_min_cpp.group(1)}, current={m_cur_cpp.group(1)})"
        )
    return failed


def check_c1_registered_red_list():
    # S0-3: 允许已知红项，但必须逐条登记并透出剩余数量；
    # 使用词边界正则同时扫描 platform/windows/src 与 platform/windows/include，防迁移扩散与子串误报。
    cpp_texts = {}
    for sub in ("platform/windows/src", "platform/windows/include"):
        base = ROOT / sub
        if not base.exists():
            continue
        for p in base.rglob("*"):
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
        pat = re.compile(rf"\b{re.escape(sym)}\b")
        for rel, text in sorted(cpp_texts.items()):
            if pat.search(text):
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

    strict_hits = []
    for sym in C1_STRICT_BANNED_CPP_SYMBOLS:
        pat = re.compile(rf"\b{re.escape(sym)}\b")
        for rel, text in sorted(cpp_texts.items()):
            if pat.search(text):
                strict_hits.append((sym, rel))
    if strict_hits:
        for sym, rel in strict_hits:
            print(f"[FAIL] C1 严禁回归: 已清零的吞键符号 `{sym}` 出现在 {rel}")
        return len(strict_hits)
    print(
        "[OK]   C1: C++ 宿主侧零吞键规则符号 "
        f"({', '.join(C1_STRICT_BANNED_CPP_SYMBOLS)} 均已清零)"
    )
    return 0


# ── C1 结构规则（F8 任务单 D1）：防 C++ 控制面回潮 ──
# 语义命令 = 直接驱动引擎会话状态的 rt:: 调用（按键路由语义）。
# 排除会话前置与单入口（GetSnapshot / Reset / SetOption / StepEvent / ClassifySync /
# ReportConsumed / InitDict / Shutdown / 语音与词库管理通道等）——它们不构成路由语义。
C1_RT_SEMANTIC_COMMANDS = (
    "ProcessKey",
    "Backspace",
    "BackspaceSyllable",
    "MoveCursor",
    "Page",
    "SelectCandidate",
    "Confirm",
    "CommitRaw",
    "CommitWord",
    "ComposeUndo",
    "TakeChar",
    "Reconvert",
)

# 结构规则文件白名单：E1 已清零——测试模拟壳迁出至 platform/windows/test/
# legacy_keyevent_harness.{h,cpp}（仅 test_ascii_mode / test_punctuation 链接），
# src/ 下不再有任何测试模拟壳，白名单归零。严禁把 server_keyinput.cpp /
# tsf_key_sink.cpp / imm32_ime.cpp 等生产文件加入白名单。
C1_STRUCTURAL_WHITELIST = {}

_C1_RT_CALL_RE = re.compile(r"\btaishen::rt::(\w+)\s*\(")
_C1_SWITCH_EFFVK_RE = re.compile(r"\bswitch\s*\(\s*effVk\s*\)")
_C1_EFFVK_EQ_RE = re.compile(r"\beffVk\s*==")
_C1_CTRL_KEYWORDS = frozenset(("if", "for", "while", "switch", "catch"))


def _strip_cpp_comments(text: str) -> str:
    """移除 C++ // 行注释与 /* */ 块注释（含字符串/字符字面量保护），保留换行以维持偏移。"""
    out = []
    i = 0
    n = len(text)
    in_str = False
    in_char = False
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if in_str:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(nxt)
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if in_char:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(nxt)
                i += 2
                continue
            if ch == "'":
                in_char = False
            i += 1
            continue
        if ch == '"':
            in_str = True
            out.append(ch)
            i += 1
        elif ch == "'":
            in_char = True
            out.append(ch)
            i += 1
        elif ch == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                out.append(" ")
                i += 1
        elif ch == "/" and nxt == "*":
            i += 2
            while i < n:
                if text[i] == "*" and i + 1 < n and text[i + 1] == "/":
                    out.append("  ")
                    i += 2
                    break
                out.append("\n" if text[i] == "\n" else " ")
                i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _is_control_stmt_open(stripped: str, brace_pos: int) -> bool:
    """判断 brace_pos 处的 `{` 是否由控制语句（if/for/while/switch/catch）打开。

    取 `{` 前最近文本：以 `)` 结尾时回溯配对 `(`，看 `(` 前标识符是否控制关键字；
    `else` / `do` / `try` 等不以 `)` 结尾的形态单独识别。
    """
    prefix = stripped[:brace_pos].rstrip()
    if not prefix:
        return False
    if not prefix.endswith(")"):
        return bool(re.search(r"\b(?:else|do|try)\s*$", prefix))
    depth = 0
    i = len(prefix) - 1
    while i >= 0:
        c = prefix[i]
        if c == ")":
            depth += 1
        elif c == "(":
            depth -= 1
            if depth == 0:
                break
        i -= 1
    if i < 0:
        return False
    m = re.search(r"([A-Za-z_]\w*)\s*$", prefix[:i])
    return bool(m) and m.group(1) in _C1_CTRL_KEYWORDS


def _extract_function_bodies(stripped: str):
    """提取顶层函数体块（含嵌套 lambda/控制语句，归入最外层函数）。

    返回 [(block_text, start_line)]。函数体 = 前面紧邻函数签名（非控制语句）的 `{` 块；
    namespace / struct / 全局初始化等非函数块不触发提取，其内部函数照常识别。
    """
    bodies = []
    depth = 0
    func_start = None  # 当前函数体 `{` 的偏移（None = 不在函数体内）
    line = 1
    i = 0
    n = len(stripped)
    while i < n:
        ch = stripped[i]
        if ch == "\n":
            line += 1
        elif ch == "{":
            if func_start is None and not _is_control_stmt_open(stripped, i):
                # 可能是函数签名；进一步要求 `{` 前是 `)` 或签名标识符（排除 = { 初始化等）
                prefix = stripped[:i].rstrip()
                if prefix.endswith(")") or re.search(
                    r"[A-Za-z_~\]]\s*$", prefix
                ):
                    func_start = i
            depth += 1
        elif ch == "}":
            depth -= 1
            if func_start is not None and depth == 0:
                start_line = stripped.count("\n", 0, func_start) + 1
                bodies.append((stripped[func_start : i + 1], start_line))
                func_start = None
        i += 1
    return bodies


def check_c1_structural_rules():
    """C1 结构规则（F8 任务单 D1）：扫描 C++ 生产代码，防控制面回潮。

    规则 1：同一函数内出现 >= 3 个 taishen::rt:: 语义命令调用 → FAIL。
    规则 2：同一函数内出现 switch (effVk) 或 effVk == 分支，且调用 >= 2 个语义命令 → FAIL。
    扫描范围：platform/windows/src/*.cpp 与 platform/windows/src/imm32/*.cpp。
    白名单：C1_STRUCTURAL_WHITELIST（历史测试模拟壳，原因已登记）。
    """
    files = []
    for sub in ("platform/windows/src", "platform/windows/src/imm32"):
        base = ROOT / sub
        if not base.exists():
            continue
        for p in sorted(base.glob("*.cpp")):
            rel = p.relative_to(ROOT).as_posix()
            if rel in C1_STRUCTURAL_WHITELIST:
                continue
            files.append((rel, p))

    failed = 0
    for rel, p in files:
        stripped = _strip_cpp_comments(p.read_text(encoding="utf-8", errors="ignore"))
        for block, start_line in _extract_function_bodies(stripped):
            calls = [
                m.group(1)
                for m in _C1_RT_CALL_RE.finditer(block)
                if m.group(1) in C1_RT_SEMANTIC_COMMANDS
            ]
            has_effvk_branch = bool(
                _C1_SWITCH_EFFVK_RE.search(block) or _C1_EFFVK_EQ_RE.search(block)
            )
            if len(calls) >= 3:
                print(
                    f"[FAIL] C1 结构规则 1: {rel}:{start_line} 函数内出现 "
                    f"{len(calls)} 个 rt:: 语义命令调用 {sorted(calls)}（>= 3 即 FAIL，"
                    "按键语义必须走 intentB64 → StepEvent 单入口）"
                )
                failed += 1
            elif has_effvk_branch and len(calls) >= 2:
                print(
                    f"[FAIL] C1 结构规则 2: {rel}:{start_line} 函数内 effVk 分支 + "
                    f"{len(calls)} 个 rt:: 语义命令调用 {sorted(calls)}（vk 路由回潮）"
                )
                failed += 1

    if failed == 0:
        print(
            f"[OK]   C1 结构规则: {len(files)} 个 C++ 生产文件零控制面回潮 "
            "(单函数 <3 语义命令，无 effVk 分支 + 语义命令组合)"
        )
    return failed


# ── E1 客户端轻量守卫：防 tsf_key_sink / imm32_ime 重新长出大段 effVk 路由链 ──
# 语义裁决唯一入口是 ClassifyKey → intentB64 → StepEvent。客户端函数内只允许
# 模式切换快捷键、Up/Down 候选窗渲染、超时兜底等纯宿主/渲染逻辑使用 effVk。
# 当前合法用量：tsf_key_sink.cpp 8 处 / imm32_ime.cpp 7 处；旧语义路由链为 20+ 处。
C1_CLIENT_EFFVK_GUARD = {
    "platform/windows/src/tsf_key_sink.cpp": "HandleRemoteKeyDown",
    "platform/windows/src/imm32/imm32_ime.cpp": "ImeToAsciiEx",
}
C1_CLIENT_EFFVK_LIMIT = 12


def check_c1_client_effvk_guard():
    """E1 客户端轻量守卫：HandleRemoteKeyDown / ImeToAsciiEx 内 effVk == 分支数超限即 FAIL。"""
    failed = 0
    for rel, func_sig in C1_CLIENT_EFFVK_GUARD.items():
        p = ROOT / rel
        if not p.exists():
            continue
        text = p.read_text(encoding="utf-8", errors="ignore")
        stripped = _strip_cpp_comments(text)
        sig_line = None
        for lineno, line in enumerate(text.splitlines(), 1):
            if func_sig in line:
                sig_line = lineno
                break
        if sig_line is None:
            print(f"[FAIL] C1 客户端守卫: {rel} 未找到 `{func_sig}` 函数签名")
            failed += 1
            continue
        body = None
        for block, start_line in _extract_function_bodies(stripped):
            if start_line >= sig_line:
                body = block
                break
        if body is None:
            print(f"[FAIL] C1 客户端守卫: {rel} 无法提取 `{func_sig}` 函数体")
            failed += 1
            continue
        n = len(re.findall(r"\beffVk\s*==", body))
        if n > C1_CLIENT_EFFVK_LIMIT:
            print(
                f"[FAIL] C1 客户端守卫: {rel} `{func_sig}` 出现 {n} 处 effVk == 分支"
                f"（超过 {C1_CLIENT_EFFVK_LIMIT}，疑似语义路由链回潮——"
                "按键语义必须走 ClassifyKey intentB64 → StepEvent 单入口）"
            )
            failed += 1
    if failed == 0:
        print(
            "[OK]   C1 客户端守卫: tsf_key_sink / imm32_ime 零 effVk 路由链回潮"
        )
    return failed


# ── macOS C1 守卫（E2 任务单）：防历史语义路由壳 / 影子状态回潮 ──
# E2 提交 1 已清零的符号；macOS 平台层代码（nsh/src/*.rs + BridgeInputMethod.swift）
# 再次出现即违规。语义裁决唯一入口 = 权威 EditState → classify_key → step_event。
C1_MACOS_BANNED_SYMBOLS = (
    "taishen_composition_key",
    "taishen_input_composition_character",
    "taishen_input_letter",
    "taishen_input_shortcut",
    "taishen_host_previous_digit",
    "voice_candidate",
    "update_punct_from_char",
    "PunctState",
    "CompositionAction",
    "notify_punctuation",
)
# 调用形态（字面调用式，非标识符词边界）：宿主侧不得再走 process_key / backspace 旁路。
C1_MACOS_BANNED_CALLS = (
    (re.compile(r"host\(\)\.process_key"), "host().process_key"),
    (re.compile(r"host\(\)\.backspace"), "host().backspace"),
)


def check_c1_macos_rules():
    """macOS C1 守卫（E2 任务单）：
    1. 严禁回归符号在 platform/macos/nsh/src/*.rs 与 BridgeInputMethod.swift 再现；
    2. preferences.rs 必须引用 SettingKey（防退回独立手写默认表）；
    3. input_session.rs / input_routing.rs 禁止 EditState::default() 伪造状态喂 classify_key。
    """
    failed = 0
    scan_files = []
    nsh_src = ROOT / "platform/macos/nsh/src"
    if nsh_src.exists():
        for p in sorted(nsh_src.glob("*.rs")):
            scan_files.append((p.relative_to(ROOT).as_posix(), p))
    swift = ROOT / "platform/macos/Sources/TaishenIME/BridgeInputMethod.swift"
    if swift.exists():
        scan_files.append((swift.relative_to(ROOT).as_posix(), swift))

    # 1. 严禁回归符号 + 调用形态
    for rel, p in scan_files:
        text = p.read_text(encoding="utf-8", errors="ignore")
        for sym in C1_MACOS_BANNED_SYMBOLS:
            if re.search(rf"\b{re.escape(sym)}\b", text):
                print(f"[FAIL] macOS C1 严禁回归: `{sym}` 出现在 {rel}")
                failed += 1
        for pat, desc in C1_MACOS_BANNED_CALLS:
            if pat.search(text):
                print(f"[FAIL] macOS C1 严禁回归: `{desc}` 出现在 {rel}")
                failed += 1

    # 2. preferences.rs 必须引用 SettingKey（单一设置真源）
    prefs = ROOT / "platform/macos/nsh/src/preferences.rs"
    if not prefs.exists():
        print("[FAIL] macOS C1: 缺少 platform/macos/nsh/src/preferences.rs")
        failed += 1
    elif "SettingKey" not in prefs.read_text(encoding="utf-8", errors="ignore"):
        print("[FAIL] macOS C1: preferences.rs 未引用 SettingKey（退回独立手写默认表？）")
        failed += 1

    # 3. 禁止 EditState::default() 伪造状态喂 classify_key
    for fname in ("input_session.rs", "input_routing.rs"):
        f = nsh_src / fname
        if f.exists() and "EditState::default()" in f.read_text(
            encoding="utf-8", errors="ignore"
        ):
            print(
                f"[FAIL] macOS C1: {fname} 出现 EditState::default() 伪造状态 "
                "（权威态必须取 host().session_edit_state）"
            )
            failed += 1

    if failed == 0:
        print(
            "[OK]   macOS C1: 历史路由壳/影子状态零回归，preferences 引用 SettingKey，"
            "无 EditState::default() 伪造状态"
        )
    return failed


def check_interp_standalone_gate():
    """P1-3：interp 的 std 桥接必须被 standalone-nostd 门控。

    真正链进 DLL 的是 standalone-nostd 产物（零 std）；默认模式的 `extern crate std as _`
    仅用于 workspace 内 rlib/staticlib 桥接，不得出现在 standalone 分支。
    二进制层面的纯度由 CI 的 `interp standalone lib purity gate` 扫描，此处做源码级防退化。
    """
    src = ROOT / "crates/interp/src/lib.rs"
    if not src.exists():
        return 0
    lines = src.read_text(encoding="utf-8", errors="ignore").splitlines()
    failed = 0
    for idx, line in enumerate(lines):
        s = line.strip()
        if s.startswith("//"):
            continue
        if "extern crate std" not in s:
            continue
        window = "\n".join(lines[max(0, idx - 3) : idx + 1])
        if 'cfg(not(feature = "standalone-nostd"))' not in window:
            print(
                f"[FAIL] P1-3: {src.relative_to(ROOT).as_posix()}:{idx + 1} "
                "的 `extern crate std` 未被 standalone-nostd 门控"
            )
            failed += 1
    if failed == 0:
        print("[OK]   P1-3: interp 的 std 桥接受 standalone-nostd 门控")
    return failed


H2_BANNED_WRITE_PATTERNS = [
    (re.compile(r"\bEditState\b"), "禁止在 crates/dict 中出现 EditState（H2）"),
    (re.compile(r"\bstd::fs::(write|rename|remove_file|remove_dir|remove_dir_all|create_dir|create_dir_all)\b"), "禁止文件系统写操作（H2）"),
    (re.compile(r"\b(?:std::fs::)?File::create(?:_new)?\b"), "禁止创建/覆写文件（H2）"),
    (re.compile(r"\.(write|create|create_new|truncate|append)\s*\(\s*true\s*\)"), "禁止以写模式打开文件（H2）"),
    (re.compile(r"\bwrite_bin_atomic\b"), "禁止原子写盘函数进入 crates/dict（H2）"),
    (re.compile(r"\bSQLITE_OPEN_(READ_WRITE|CREATE)\b"), "禁止 SQLite 写打开标志（H2）"),
    (re.compile(r"\bConnection::open\s*\("), "禁止默认读写模式 Connection::open，必须显式 open_with_flags(SQLITE_OPEN_READ_ONLY)（H2）"),
    (re.compile(r"\.execute(?:_batch)?\s*\("), "禁止 SQLite execute 写语句（H2）"),
    (re.compile(r"\b(INSERT\s+INTO|UPDATE\s+\w+\s+SET|DELETE\s+FROM|CREATE\s+TABLE|DROP\s+TABLE)\b", re.I), "禁止 SQL 写入/DDL 语句（H2）"),
    (re.compile(r"\b(write_back|user_io|learn_user_word|enqueue_user_word|record_domain_hit|save_pin|save_demote|save_context)\b"), "禁止用户记忆写回逻辑进入 crates/dict（H2）"),
]

H2_READONLY_BLOCK_HEADER = re.compile(
    r"\b(?:pub\s+trait\s+LexiconSnapshot|impl(?:<[^>]*>)?\s+(?:[A-Za-z0-9_:]+\s+for\s+)?(?:ReadOnlyLexicon|SystemLexicon|DomainLexicon|CommonLexicon|BigramLexicon|PolyphoneMisreadTable|EmptyLexicon|MappedIndex|MappedSuffixIndex|MappedU32Map|MappedU32ListMap))\b"
)


def _strip_rust_comments(text: str) -> str:
    """移除 // 行注释与 /* ... */ 块注释，保留换行符以便精准定位行号。"""
    out = []
    i = 0
    n = len(text)
    in_str = False
    block_depth = 0
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                out.append("  ")
                i += 2
            elif ch == "*" and nxt == "/":
                block_depth -= 1
                out.append("  ")
                i += 2
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue
        if in_str:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(nxt)
                i += 2
            else:
                if ch == '"':
                    in_str = False
                i += 1
            continue
        if ch == '"':
            in_str = True
            out.append(ch)
            i += 1
        elif ch == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                out.append(" ")
                i += 1
        elif ch == "/" and nxt == "*":
            block_depth = 1
            out.append("  ")
            i += 2
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _prod_portion(text: str) -> str:
    """截取 #[cfg(test)] 之前的生产代码段（测试代码允许构造临时文件夹测只读 mmap）。"""
    m = re.search(r"^\s*#\[cfg\(test\)\]", text, re.M)
    return text[: m.start()] if m else text


def check_h2_dict():
    """H2（S1-3 硬门禁）：crates/dict 严格只读——零 EditState、零写盘/写 SQLite/写用户记忆、只读 trait 与快照类型零 &mut self。"""
    dict_src = ROOT / "crates/dict/src"
    if not dict_src.exists():
        print("[FAIL] H2: 缺少 crates/dict/src 目录")
        return 1

    failed = 0
    found_trait = False
    for p in sorted(dict_src.rglob("*.rs")):
        raw = p.read_text(encoding="utf-8", errors="ignore")
        rel = p.relative_to(ROOT).as_posix()
        prod = _strip_rust_comments(_prod_portion(raw))

        for lineno, line in enumerate(prod.splitlines(), 1):
            for pat, reason in H2_BANNED_WRITE_PATTERNS:
                m = pat.search(line)
                if m:
                    print(f"[FAIL] H2 违规: {rel}:{lineno} 命中 `{m.group(0)}` — {reason}")
                    failed += 1

        # 检查 LexiconSnapshot trait 与只读词库/索引快照类型的 impl 块禁止出现 &mut self
        for hdr in H2_READONLY_BLOCK_HEADER.finditer(prod):
            if "LexiconSnapshot" in hdr.group(0) and "trait" in hdr.group(0):
                found_trait = True
            brace_open = prod.find("{", hdr.end())
            if brace_open == -1:
                continue
            depth = 0
            end_pos = brace_open
            for pos in range(brace_open, len(prod)):
                c = prod[pos]
                if c == "{":
                    depth += 1
                elif c == "}":
                    depth -= 1
                    if depth == 0:
                        end_pos = pos
                        break
            block = prod[brace_open : end_pos + 1]
            for m in re.finditer(r"&\s*mut\s+self\b", block):
                abs_pos = brace_open + m.start()
                lineno = prod.count("\n", 0, abs_pos) + 1
                print(
                    f"[FAIL] H2 违规: {rel}:{lineno} 只读 trait/快照类型块内禁止出现 `&mut self`"
                )
                failed += 1

    if not found_trait:
        print("[FAIL] H2: crates/dict/src 中未找到 `pub trait LexiconSnapshot` 定义")
        failed += 1

    if failed == 0:
        print("[OK]   H2: crates/dict 严格只读（零 EditState、零写操作、LexiconSnapshot 与快照类型零 &mut self）")
    return failed


def check_s1_4_user_memory():
    """S1-4 硬门禁：
    1. engine/src/dictionary/{write_back,user_io}.rs 必须已迁出并删除（K7 / 架构 §4.2）；
    2. crates/core/src/memory.rs 的 MemoryView 契约严格只读（零 &mut self）；
    3. crates/runtime/src/user_memory.rs 生产代码零墙钟调用（SystemTime::now / Instant::now，N9）。
    """
    failed = 0
    for stale in ("engine/src/dictionary/write_back.rs", "engine/src/dictionary/user_io.rs"):
        if (ROOT / stale).exists():
            print(f"[FAIL] S1-4 违规: 旧实现 `{stale}` 仍存在，必须迁入 crates/runtime 后删除")
            failed += 1

    mem_trait = ROOT / "crates/core/src/memory.rs"
    if not mem_trait.exists():
        print("[FAIL] S1-4 违规: 缺少 crates/core/src/memory.rs（MemoryView 契约）")
        failed += 1
    else:
        prod = _strip_rust_comments(_prod_portion(mem_trait.read_text(encoding="utf-8", errors="ignore")))
        if "pub trait MemoryView" not in prod:
            print("[FAIL] S1-4 违规: crates/core/src/memory.rs 未定义 `pub trait MemoryView`")
            failed += 1
        elif re.search(r"&\s*mut\s+self\b", prod):
            print("[FAIL] S1-4 违规: MemoryView 契约禁止出现 `&mut self`")
            failed += 1

    um_src = ROOT / "crates/runtime/src/user_memory.rs"
    if not um_src.exists():
        print("[FAIL] S1-4 违规: 缺少 crates/runtime/src/user_memory.rs")
        failed += 1
    else:
        prod = _strip_rust_comments(_prod_portion(um_src.read_text(encoding="utf-8", errors="ignore")))
        for pat, desc in (
            (re.compile(r"\bSystemTime::now\b"), "禁止在 UserMemory 生产路径读取 SystemTime::now（N9）"),
            (re.compile(r"\bInstant::now\b"), "禁止在 UserMemory 生产路径读取 Instant::now（N9）"),
        ):
            for lineno, line in enumerate(prod.splitlines(), 1):
                m = pat.search(line)
                if m:
                    print(f"[FAIL] S1-4 N9 违规: crates/runtime/src/user_memory.rs:{lineno} 命中 `{m.group(0)}` — {desc}")
                    failed += 1

    if failed == 0:
        print("[OK]   S1-4: write_back/user_io 已迁入 runtime、MemoryView 零 &mut self、UserMemory 生产路径零墙钟依赖（N9）")
    return failed


def check_s1_5_core_step():
    """S1-5 硬门禁：
    1. crates/core/src/lib.rs 保持 #![no_std] + #![forbid(unsafe_code)]，移除 unimplemented!(\"S1-5\") 占位；
    2. crates/core/src 生产代码零墙钟（SystemTime::now / Instant::now）与零 HashMap/HashSet；
    3. crates/core/src/kani_proofs.rs 落地 V4 #1（α 抽象）与 V4 #2（verdict 与词库无关）证明框架；
    4. crates/runtime/src/event_recorder.rs 落地 S0-4 ③ 事件流录制器；
    5. engine/src/lib.rs 移除非确定性 set_group_limits(..., Some(...)) 墙钟截止（N9）。
    """
    failed = 0
    core_lib = ROOT / "crates/core/src/lib.rs"
    if not core_lib.exists():
        print("[FAIL] S1-5 违规: 缺少 crates/core/src/lib.rs")
        return 1
    core_lib_text = core_lib.read_text(encoding="utf-8", errors="ignore")
    core_lib_prod = _strip_rust_comments(_prod_portion(core_lib_text))
    if "#![no_std]" not in core_lib_prod:
        print("[FAIL] S1-5 N3 违规: crates/core/src/lib.rs 缺少 `#![no_std]`")
        failed += 1
    if "#![forbid(unsafe_code)]" not in core_lib_prod:
        print("[FAIL] S1-5 违规: crates/core/src/lib.rs 缺少 `#![forbid(unsafe_code)]`")
        failed += 1
    if 'unimplemented!("S1-5' in core_lib_prod:
        print("[FAIL] S1-5 违规: crates/core/src/lib.rs 仍保留 S1-5 unimplemented! 占位")
        failed += 1

    banned_core_pats = (
        (re.compile(r"\bSystemTime::now\b"), "禁止 core 读取 SystemTime::now（N9）"),
        (re.compile(r"\bInstant::now\b"), "禁止 core 读取 Instant::now（N9）"),
        (re.compile(r"\bHashMap\b"), "禁止 core 使用 HashMap（N5）"),
        (re.compile(r"\bHashSet\b"), "禁止 core 使用 HashSet（N5）"),
    )
    for p in sorted((ROOT / "crates/core/src").rglob("*.rs")):
        raw = p.read_text(encoding="utf-8", errors="ignore")
        rel = p.relative_to(ROOT).as_posix()
        prod = _strip_rust_comments(_prod_portion(raw))
        for lineno, line in enumerate(prod.splitlines(), 1):
            for pat, reason in banned_core_pats:
                m = pat.search(line)
                if m:
                    print(f"[FAIL] S1-5 违规: {rel}:{lineno} 命中 `{m.group(0)}` — {reason}")
                    failed += 1

    kani_src = ROOT / "crates/core/src/kani_proofs.rs"
    if not kani_src.exists():
        print("[FAIL] S1-5 V4 违规: 缺少 crates/core/src/kani_proofs.rs")
        failed += 1
    else:
        kt = kani_src.read_text(encoding="utf-8", errors="ignore")
        for harness in (
            "prove_alpha_abstraction_soundness",
            "prove_step_verdict_independent_of_lexicon",
        ):
            if harness not in kt:
                print(f"[FAIL] S1-5 V4 违规: crates/core/src/kani_proofs.rs 缺少证明 `{harness}`")
                failed += 1

    if not (ROOT / "crates/runtime/src/event_recorder.rs").exists():
        print("[FAIL] S1-5 S0-4 违规: 缺少 crates/runtime/src/event_recorder.rs")
        failed += 1

    eng_lib = ROOT / "engine/src/lib.rs"
    if eng_lib.exists():
        eng_prod = _strip_rust_comments(_prod_portion(eng_lib.read_text(encoding="utf-8", errors="ignore")))
        for lineno, line in enumerate(eng_prod.splitlines(), 1):
            if re.search(r"\bset_group_limits\s*\([^)]*,\s*Some\(", line):
                print(
                    f"[FAIL] S1-5 N9 违规: engine/src/lib.rs:{lineno} 仍向 set_group_limits 传入非确定性墙钟截止 Some(...)"
                )
                failed += 1

    if failed == 0:
        print(
            "[OK]   S1-5: core::step 已落地且保持 no_std/零墙钟/零 HashMap、V4 #1/#2 Kani 证明与 S0-4 事件录制器就绪"
        )
    return failed


def check_s1_6_c4_and_ffi_gates():
    """S1-6 / S1-7 硬门禁（C4 + 全仓 FFI=4 + engine/ 目录彻底退役 + workspace 版本真源与语料落位）：
    1. crates/core/Cargo.toml 不得残留 `engine-compat` 特性；
    2. crates/core/src/lib.rs 生产区零 `pub mod`，仅公开 `classify_ref` 与 `step` 两个 `pub fn`；
    3. crates/interp/src/lib.rs 生产区零 `pub mod`，仅公开 `load` / `key` / `spec_match` 三个 `pub fn`；
    4. 全仓 `crates/*/src/**/*.rs` 导出的 `extern "C" fn` 严格等于 4 个：
       `taishen_interp_load`, `taishen_interp_key`, `taishen_interp_spec_match`, `taishen_step`；
    5. 旧 `engine/` 目录必须整体不存在（不再空转检查旧子文件）；
    6. 根 `Cargo.toml` 必须定义 `[workspace.package]` `version`，且 4 份评测语料位于 `tools/eval/`。
    """
    failed = 0

    core_toml = ROOT / "crates/core/Cargo.toml"
    if core_toml.exists() and "engine-compat" in core_toml.read_text(encoding="utf-8", errors="ignore"):
        print("[FAIL] S1-6 C4 违规: crates/core/Cargo.toml 仍保留过渡特性 `engine-compat`")
        failed += 1

    # 检查 crates/core/src/lib.rs 公开函数与 pub mod
    core_lib = ROOT / "crates/core/src/lib.rs"
    core_prod = _strip_rust_comments(_prod_portion(core_lib.read_text(encoding="utf-8", errors="ignore")))
    if re.search(r"^\s*pub\s+mod\b", core_prod, re.M):
        print("[FAIL] S1-6 C4 违规: crates/core/src/lib.rs 禁止出现 `pub mod`")
        failed += 1
    core_pub_fns = set(re.findall(r"^\s*pub\s+(?:unsafe\s+)?(?:const\s+)?fn\s+([A-Za-z0-9_]+)\b", core_prod, re.M))
    expected_core_fns = {"classify_ref", "step"}
    if core_pub_fns != expected_core_fns:
        print(
            f"[FAIL] S1-6 C4 违规: crates/core 公开函数必须严格等于 {sorted(expected_core_fns)}，"
            f"实际为 {sorted(core_pub_fns)}"
        )
        failed += 1

    # 检查 crates/interp/src/lib.rs 公开函数与 pub mod
    interp_lib = ROOT / "crates/interp/src/lib.rs"
    interp_prod = _strip_rust_comments(_prod_portion(interp_lib.read_text(encoding="utf-8", errors="ignore")))
    if re.search(r"^\s*pub\s+mod\b", interp_prod, re.M):
        print("[FAIL] S1-6 C4 违规: crates/interp/src/lib.rs 禁止出现 `pub mod`")
        failed += 1
    interp_pub_fns = set(re.findall(r"^\s*pub\s+(?:unsafe\s+)?(?:const\s+)?fn\s+([A-Za-z0-9_]+)\b", interp_prod, re.M))
    expected_interp_fns = {"load", "key", "spec_match"}
    if interp_pub_fns != expected_interp_fns:
        print(
            f"[FAIL] S1-6 C4 违规: crates/interp 公开函数必须严格等于 {sorted(expected_interp_fns)}，"
            f"实际为 {sorted(interp_pub_fns)}"
        )
        failed += 1

    # 全仓 FFI = 4 门禁：扫描 crates/*/src/**/*.rs 的 no_mangle extern "C" fn
    ffi_pat = re.compile(
        r'#\[(?:unsafe\()?no_mangle\)?\]\s*(?:#\[[^\]]+\]\s*)*pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+([A-Za-z0-9_]+)\b',
        re.S,
    )
    exported_ffis = set()
    for p in sorted((ROOT / "crates").glob("*/src/**/*.rs")):
        prod = _strip_rust_comments(_prod_portion(p.read_text(encoding="utf-8", errors="ignore")))
        for m in ffi_pat.finditer(prod):
            exported_ffis.add(m.group(1))
    expected_ffis = {
        "taishen_interp_load",
        "taishen_interp_key",
        "taishen_interp_spec_match",
        "taishen_step",
    }
    if exported_ffis != expected_ffis:
        print(
            f"[FAIL] S1-6 FFI 违规: 全仓导出 C FFI 必须严格等于 4 个 {sorted(expected_ffis)}，"
            f"实际为 {sorted(exported_ffis)}"
        )
        failed += 1

    # 旧 Engine 与 engine/ 目录彻底退役（S1-7 整目录清零，防子文件检查在目录删除后空转）
    if (ROOT / "engine").exists():
        print("[FAIL] S1-7 违规: `engine/` 目录仍存在，必须彻底退役删除（版本号在根 Cargo.toml，语料在 tools/eval/）")
        failed += 1

    # 根 Cargo.toml 必须承载 [workspace.package] version 真源
    root_toml = (ROOT / "Cargo.toml").read_text(encoding="utf-8", errors="ignore")
    if not re.search(r"^\s*\[workspace\.package\]", root_toml, re.M) or not re.search(
        r'^version\s*=\s*"\d+\.\d+\.\d+"', root_toml, re.M
    ):
        print("[FAIL] S1-7 违规: 根 Cargo.toml 缺少 `[workspace.package]` 或 `version = \"x.y.z\"` 真源")
        failed += 1

    # 评测语料必须位于 tools/eval/
    for corpus in (
        "tools/eval/exam-cases.tsv",
        "tools/eval/sentence-blind-500.tsv",
        "tools/eval/article-real-2026-11-19.json",
        "tools/eval/article-sample.json",
    ):
        if not (ROOT / corpus).is_file():
            print(f"[FAIL] S1-7 违规: 缺少评测语料 `{corpus}`")
            failed += 1

    if failed == 0:
        print(
            "[OK]   S1-6/S1-7: C4 极简导出（core=2 fn, interp=3 fn）、全仓 FFI=4、engine/ 已整目录退役、workspace 版本真源与 tools/eval 语料就绪"
        )
    return failed


def _parse_rust_enum_variants(text: str, enum_name: str):
    """解析 Rust 枚举的真实变体序：`[(index, name, note_n)]`。

    `index` 来自源码出现顺序（唯一真源），`note_n` 来自变体前 `// N:` 注释（仅作交叉校验）。
    使用大括号/圆括号/方括号深度计数，跳过变体字段体与注释/字符串字面量。
    返回 `None` 表示未找到该枚举。
    """
    head = re.search(rf"pub\s+enum\s+{re.escape(enum_name)}\s*\{{", text)
    if not head:
        return None
    i = head.end()
    n = len(text)
    brace_depth = 1
    paren_depth = 0
    bracket_depth = 0
    expect_variant = True
    pending_note = None
    variants = []

    while i < n and brace_depth > 0:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if ch == "/" and nxt == "/":
            end = text.find("\n", i + 2)
            if end == -1:
                end = n
            if brace_depth == 1 and paren_depth == 0 and bracket_depth == 0:
                comment_body = text[i + 2 : end]
                if not comment_body.startswith("/"):
                    note = re.match(r"\s*(\d+)\s*:", comment_body)
                    if note:
                        pending_note = int(note.group(1))
            i = end
            continue
        if ch == "/" and nxt == "*":
            depth_c = 1
            i += 2
            while i < n and depth_c > 0:
                if i + 1 < n and text[i] == "/" and text[i + 1] == "*":
                    depth_c += 1
                    i += 2
                elif i + 1 < n and text[i] == "*" and text[i + 1] == "/":
                    depth_c -= 1
                    i += 2
                else:
                    i += 1
            continue
        if ch == '"':
            i += 1
            while i < n and text[i] != '"':
                i += 2 if text[i] == "\\" else 1
            i += 1
            continue
        if ch.isspace():
            i += 1
            continue
        if ch == "{":
            brace_depth += 1
            i += 1
            continue
        if ch == "}":
            brace_depth -= 1
            i += 1
            continue
        if ch == "(":
            paren_depth += 1
            i += 1
            continue
        if ch == ")":
            paren_depth = max(0, paren_depth - 1)
            i += 1
            continue
        if ch == "[":
            bracket_depth += 1
            i += 1
            continue
        if ch == "]":
            bracket_depth = max(0, bracket_depth - 1)
            i += 1
            continue
        if ch == ",":
            if brace_depth == 1 and paren_depth == 0 and bracket_depth == 0:
                expect_variant = True
            i += 1
            continue
        if ch == "#" and brace_depth == 1 and paren_depth == 0 and bracket_depth == 0:
            i += 1
            if i < n and text[i] == "!":
                i += 1
            continue
        if brace_depth == 1 and paren_depth == 0 and bracket_depth == 0 and expect_variant:
            vm = re.match(r"([A-Z][A-Za-z0-9_]*)\b", text[i:])
            if vm:
                variants.append((len(variants), vm.group(1), pending_note))
                pending_note = None
                expect_variant = False
                i += vm.end()
                continue
        i += 1
    return variants if brace_depth == 0 else None


def check_s1_6_wire_abi_sync():
    """S1-6 / S6-1 wire 契约门禁：
    1. `crates/runtime/src/wire.rs` 的 `// N:` 注释必须与真实变体序一致；
    2. 两个生成头（`generated_wire_tags.h` / `generated_key_intent_tags.h`）必须存在且含 `@generated` 标记；
    3. `runtime_bridge.cpp` 与 `interp_host.h` 必须消费生成头且零手写判别值常量；
    4. `cargo run -q -p xtask -- codegen --check` 必须通过（唯一真源一致，防人工篡改与漂移）。
    """
    failed = 0
    wire_path = ROOT / "crates/runtime/src/wire.rs"
    bridge_path = ROOT / "platform/windows/src/runtime_bridge.cpp"
    interp_hdr = ROOT / "platform/windows/include/interp_host.h"
    gen_wire_hdr = ROOT / "platform/windows/include/generated_wire_tags.h"
    gen_ki_hdr = ROOT / "platform/windows/include/generated_key_intent_tags.h"

    for p in (wire_path, bridge_path, interp_hdr, gen_wire_hdr, gen_ki_hdr):
        if not p.exists():
            print(f"[FAIL] S1-6 wire 契约: 缺少 `{p.relative_to(ROOT).as_posix()}`")
            failed += 1
    if failed:
        return failed

    for gh in (gen_wire_hdr, gen_ki_hdr):
        head_line = gh.read_text(encoding="utf-8", errors="ignore").splitlines()[:1]
        if not head_line or "@generated" not in head_line[0]:
            print(f"[FAIL] S1-6 wire 契约: `{gh.relative_to(ROOT).as_posix()}` 缺少 `@generated` 标记")
            failed += 1

    # 1. 保留 wire.rs 的 // N: 注释编号与真实变体序交叉校验
    wire_text = wire_path.read_text(encoding="utf-8", errors="ignore")
    enum_names = {"Req": "RuntimeRequest", "Resp": "RuntimeResponse"}
    rust_enums = {k: _parse_rust_enum_variants(wire_text, v) for k, v in enum_names.items()}
    for kind, variants in rust_enums.items():
        if not variants:
            print(f"[FAIL] S1-6 wire 契约: 无法解析 `{enum_names[kind]}` 的变体序")
            failed += 1
            continue
        for idx, name, note in variants:
            if note is not None and note != idx:
                print(
                    f"[FAIL] S1-6 wire 契约: `{enum_names[kind]}::{name}` 注释标注 {note}，"
                    f"但真实变体序为 {idx}（注释会误导维护者）"
                )
                failed += 1

    # 2. C++ 消费端必须零手写判别值并 include 生成头
    bridge_text = _strip_rust_comments(bridge_path.read_text(encoding="utf-8", errors="ignore"))
    if '#include "generated_wire_tags.h"' not in bridge_text:
        print("[FAIL] S1-6 wire 契约: runtime_bridge.cpp 未包含 `generated_wire_tags.h`")
        failed += 1
    handwritten_wire = re.findall(
        r"constexpr\s+uint32_t\s+k(?:Req|Resp)[A-Za-z0-9_]*\s*=\s*\d+\s*;", bridge_text
    )
    if handwritten_wire:
        print(
            f"[FAIL] S1-6 wire 契约: runtime_bridge.cpp 仍残留 {len(handwritten_wire)} 处手写 kReq*/kResp* 常量"
        )
        failed += 1

    interp_text = _strip_rust_comments(interp_hdr.read_text(encoding="utf-8", errors="ignore"))
    if '#include "generated_key_intent_tags.h"' not in interp_text:
        print("[FAIL] S1-6 wire 契约: interp_host.h 未包含 `generated_key_intent_tags.h`")
        failed += 1
    handwritten_ki = re.findall(
        r"constexpr\s+uint32_t\s+kKeyIntentTag[A-Za-z0-9_]*\s*=\s*\d+\s*;", interp_text
    )
    if handwritten_ki:
        print(
            f"[FAIL] S1-6 wire 契约: interp_host.h 仍残留 {len(handwritten_ki)} 处手写 kKeyIntentTag* 常量"
        )
        failed += 1

    # 3. 委托单一真源 `xtask codegen --check` 校验生成头零漂移
    env = dict(os.environ)
    cargo_bin = str(Path.home() / ".cargo" / "bin")
    env["PATH"] = f"{cargo_bin}{os.pathsep}{env.get('PATH', '')}" if env.get("PATH") else cargo_bin
    proc = subprocess.run(
        ["cargo", "run", "-q", "-p", "xtask", "--", "codegen", "--check"],
        cwd=ROOT,
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        env=env,
    )
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or "").strip()
        print(f"[FAIL] S1-6 wire 契约: `xtask codegen --check` 失败:\n{detail}")
        failed += 1

    if failed == 0:
        print(
            f"[OK]   S1-6: wire 契约与生成头对齐（Req {len(rust_enums['Req'])} 项、"
            f"Resp {len(rust_enums['Resp'])} 项，xtask codegen --check 通过，C++ 零手写判别值）"
        )
    return failed


def check_s3_5_objective_schema():
    """S3-5 硬门禁：校验 crates/schema/objective.toml 存在、合法、权重非负且和为 1（容差 1e-6）、
    exam_hard_constraint == true 且 [metrics] 分桶权重满足单调不变量。
    """
    obj_path = ROOT / "crates/schema/objective.toml"
    if not obj_path.is_file():
        print(f"[FAIL] S3-5 objective.toml 缺失（期望路径: {obj_path.relative_to(ROOT).as_posix()}）")
        return 1

    try:
        raw = obj_path.read_text(encoding="utf-8")
        data = tomllib.loads(raw)
    except Exception as exc:
        print(f"[FAIL] S3-5 objective.toml 解析失败: {exc}")
        return 1

    failed = 0
    allowed_top = {"objective", "metrics"}
    unknown_top = sorted(set(data.keys()) - allowed_top)
    if unknown_top:
        print(f"[FAIL] S3-5 objective.toml 出现未知顶层段: {unknown_top}")
        failed += 1

    obj = data.get("objective")
    if not isinstance(obj, dict):
        print("[FAIL] S3-5 objective.toml 缺少 `[objective]` 段")
        return failed + 1

    expected_obj_keys = {"kspc", "regret", "stability", "exam_hard_constraint"}
    unknown_obj = sorted(set(obj.keys()) - expected_obj_keys)
    missing_obj = sorted(expected_obj_keys - set(obj.keys()))
    if unknown_obj:
        print(f"[FAIL] S3-5 objective.toml [objective] 出现未知键: {unknown_obj}")
        failed += 1
    if missing_obj:
        print(f"[FAIL] S3-5 objective.toml [objective] 缺少必填键: {missing_obj}")
        failed += 1

    weights = {}
    for key in ("kspc", "regret", "stability"):
        if key not in obj:
            continue
        val = obj[key]
        if isinstance(val, bool) or not isinstance(val, (int, float)):
            print(f"[FAIL] S3-5 objective.toml [objective].{key} 必须为数值，实际类型={type(val).__name__}")
            failed += 1
            continue
        fval = float(val)
        if not math.isfinite(fval) or fval < 0.0:
            print(f"[FAIL] S3-5 objective.toml [objective].{key} 必须为有限非负数，实际={val!r}")
            failed += 1
            continue
        weights[key] = fval

    if len(weights) == 3:
        wsum = weights["kspc"] + weights["regret"] + weights["stability"]
        if abs(wsum - 1.0) > 1e-6:
            print(
                f"[FAIL] S3-5 objective.toml 权重之和必须为 1.0（容差 1e-6），实际={wsum:.6f} "
                f"(kspc={weights['kspc']}, regret={weights['regret']}, stability={weights['stability']})"
            )
            failed += 1

    if "exam_hard_constraint" in obj:
        ehc = obj["exam_hard_constraint"]
        if ehc is not True:
            print(f"[FAIL] S3-5 objective.toml exam_hard_constraint 必须严格为 true，实际={ehc!r}")
            failed += 1

    metrics = data.get("metrics")
    if not isinstance(metrics, dict):
        print("[FAIL] S3-5 objective.toml 缺少 `[metrics]` 段")
        failed += 1
    else:
        desc_keys = {
            "kspc_description",
            "regret_description",
            "stability_description",
            "exam_description",
        }
        bucket_keys = (
            "regret_rank2_weight",
            "regret_rank3_weight",
            "regret_rank4_9_weight",
            "regret_rank10_plus_weight",
            "regret_miss_weight",
        )
        expected_metric_keys = desc_keys | set(bucket_keys)
        unknown_m = sorted(set(metrics.keys()) - expected_metric_keys)
        missing_m = sorted(expected_metric_keys - set(metrics.keys()))
        if unknown_m:
            print(f"[FAIL] S3-5 objective.toml [metrics] 出现未知键: {unknown_m}")
            failed += 1
        if missing_m:
            print(f"[FAIL] S3-5 objective.toml [metrics] 缺少必填键: {missing_m}")
            failed += 1
        for dk in sorted(desc_keys):
            if dk in metrics and (not isinstance(metrics[dk], str) or not metrics[dk].strip()):
                print(f"[FAIL] S3-5 objective.toml [metrics].{dk} 必须为非空字符串")
                failed += 1
        bvals = {}
        for bk in bucket_keys:
            if bk not in metrics:
                continue
            v = metrics[bk]
            if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(float(v)) or float(v) < 0.0:
                print(f"[FAIL] S3-5 objective.toml [metrics].{bk} 必须为有限非负数，实际={v!r}")
                failed += 1
            else:
                bvals[bk] = float(v)
        if len(bvals) == len(bucket_keys):
            if not (
                0.0
                <= bvals["regret_rank2_weight"]
                <= bvals["regret_rank3_weight"]
                <= bvals["regret_rank4_9_weight"]
                <= bvals["regret_rank10_plus_weight"]
                < bvals["regret_miss_weight"]
            ):
                print(f"[FAIL] S3-5 objective.toml [metrics] 分桶权重破坏单调不变量: {bvals}")
                failed += 1

    if failed == 0:
        print(
            f"[OK]   S3-5: crates/schema/objective.toml 校验通过 "
            f"(kspc={weights['kspc']:.2f}, regret={weights['regret']:.2f}, "
            f"stability={weights['stability']:.2f}, exam_hard_constraint=true)"
        )
    return failed


def main():
    failed = 0
    failed += check_cargo_metadata()
    failed += check_n2_protocol()
    failed += check_n12_source_scan()
    failed += check_h2_dict()
    failed += check_s1_4_user_memory()
    failed += check_s1_5_core_step()
    failed += check_s1_6_c4_and_ffi_gates()
    failed += check_s1_6_wire_abi_sync()
    failed += check_s3_5_objective_schema()
    failed += check_protocol_ipc_sync()
    failed += check_c1_registered_red_list()
    failed += check_c1_structural_rules()
    failed += check_c1_client_effvk_guard()
    failed += check_c1_macos_rules()
    failed += check_interp_standalone_gate()
    if failed > 0:
        print(f"\n[FAIL] 全平台架构不变量检查共失败 {failed} 项")
        sys.exit(1)
    print("[PASS] 全平台架构不变量检查通过")


if __name__ == "__main__":
    main()
