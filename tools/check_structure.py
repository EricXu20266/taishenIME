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
    "compiler": {"protocol", "core_engine", "interp", "dict", "rescore"},
    "runtime": {"protocol", "core_engine", "dict", "interp"},
    "trace": {"protocol"},
    "xtask": set(),
    "corpus_invert": {"taishen_engine"},
    # S0.5-5 / S1-2 / S1-3 / S1-6 过渡单真源：taishen_server.exe 复用 runtime，neural_lm 接入 rescore，词库只读层消费 dict，候选管线消费 core_engine（S1-6 拆除 taishen_engine）
    "taishen_engine": {"runtime", "rescore", "dict", "core_engine"},
}

# N2: protocol 源码禁用平台键码标识符
N2_BANNED = re.compile(r"\b(vk_[a-z0-9_]+|scan_code|keycode|win32|hwnd|hkl|cmd_key)\b", re.I)

# N12: core / dict / interp / protocol / rescore 禁止任何网络 crate（含传递依赖）与网络标准库调用
N12_NO_NET_CRATES = {"protocol", "dict", "rescore", "core_engine", "interp"}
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

# C1 已清零符号（S0.5-5）：严禁在 platform/windows/{src,include} 任意位置重新出现
C1_STRICT_BANNED_CPP_SYMBOLS = (
    "EvalEngineKeyEat",
    "EvalPreEngineEat",
    "ShouldEatKeyRemote",
    "RemoteEngineMirror",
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


def main():
    failed = 0
    failed += check_cargo_metadata()
    failed += check_n2_protocol()
    failed += check_n12_source_scan()
    failed += check_h2_dict()
    failed += check_s1_4_user_memory()
    failed += check_s1_5_core_step()
    failed += check_protocol_ipc_sync()
    failed += check_c1_registered_red_list()
    failed += check_interp_standalone_gate()
    if failed > 0:
        print(f"\n[FAIL] 全平台架构不变量检查共失败 {failed} 项")
        sys.exit(1)
    print("[PASS] 全平台架构不变量检查通过")


if __name__ == "__main__":
    main()
