#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""P1-2 门禁：config.ini 默认值三方对拍。

比三方：
1. Rust `--dump-defaults` 的 `[ini]` 组  vs  C++ `ImeConfig` 默认构造（解析
   `platform/windows/include/config_reader.h`）——铁律 3「默认值必须对拍」。
2. Rust `--dump-defaults` 的 `[schema]` 组  vs  `crates/schema/settings.toml`
   ——铁律 4「键集合以 schema 为唯一真源」。
3. Rust `[ini]` 组键集合  vs  `config_reader.cpp:SaveConfig` 实际写出的键
   ——铁律 4「禁止增删键」。

任一项不一致即非零退出。可独立运行：

    python tools/verify_config_defaults.py
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SETTINGS_CRATE = ROOT / "platform" / "windows" / "settings"
CPP_HEADER = ROOT / "platform" / "windows" / "include" / "config_reader.h"
CPP_SOURCE = ROOT / "platform" / "windows" / "src" / "config_reader.cpp"
SCHEMA_TOML = ROOT / "crates" / "schema" / "settings.toml"

# ImeConfig / VoiceConfig / KeyBindings 中与 config.ini 键同名的直映成员。
SIMPLE_MEMBERS = {
    "candidate_count": "candidate_count",
    "sort_mode": "sort_mode",
    "context_assoc": "context_assoc",
    "completion_enabled": "completion",
    "use_server_render": "use_server_render",
    "use_server_engine": "use_server_engine",
    "domain_dicts": "domain_dicts",
    "dict_path": "dict_path",
    "user_dict_path": "user_dict_path",
    "fuzzy_enabled": "fuzzy",
    "fuzzy_z_zh": "fuzzy_z_zh",
    "fuzzy_c_ch": "fuzzy_c_ch",
    "fuzzy_s_sh": "fuzzy_s_sh",
    "fuzzy_an_ang": "fuzzy_an_ang",
    "fuzzy_en_eng": "fuzzy_en_eng",
    "fuzzy_in_ing": "fuzzy_in_ing",
    "fuzzy_n_l": "fuzzy_n_l",
    "fuzzy_f_h": "fuzzy_f_h",
    "fuzzy_r_l": "fuzzy_r_l",
    "correction_enabled": "correction",
    "mix_mode_enabled": "mix_mode",
    "traditional_enabled": "traditional",
    "phrase_enabled": "phrase",
    "phrase_path": "phrase_path",
    "shuangpin_mode": "shuangpin",
    "shuangpin_scheme": "shuangpin_scheme",
    "shuangpin_full_preedit": "shuangpin_full_preedit",
    "font_face": "font_face",
    "inline_preedit": "inline_preedit",
    "vertical_candidates": "vertical_candidates",
    "ascii_punct": "ascii_punct",
    "pair_punct": "pair_punct",
    "debug_log": "debug_log",
    "toolbar_enabled": "toolbar",
    "emoji_enabled": "emoji",
    "label_format": "label_format",
    "theme_mode": "theme_mode",
    "padding": "padding",
    "candidate_spacing": "candidate_spacing",
}

# 浮点成员在 config.ini 中写整数的键。
FLOAT_AS_INT = ("font_size", "corner_radius", "hilite_corner_radius")

# CandidateTheme 成员 → config.ini 主题色键。
THEME_MEMBERS = {
    "bg": "theme_bg",
    "text": "theme_text",
    "label": "theme_label",
    "comment": "theme_comment",
    "border": "theme_border",
    "highlight_bg": "theme_highlight",
    "highlight_text": "theme_highlight_text",
    "highlight_label": "theme_highlight_label",
    "dim": "theme_dim",
    "mark": "theme_mark",
}

# VoiceConfig 成员 → config.ini 键。
VOICE_MEMBERS = {
    "enabled": "voice_enabled",
    "engine": "voice_engine",
    "model_size": "voice_model_size",
    "server_port": "voice_server_port",
    "language": "voice_language",
    "engine_flavor": "voice_engine_flavor",
}


def fail(message: str) -> None:
    print(message)
    sys.exit(1)


def float_to_str(value: float) -> str:
    """复刻 C++ SaveConfig 的 FloatToStr：3 位小数去尾零。"""
    text = f"{value:.3f}".rstrip("0")
    return text[:-1] if text.endswith(".") else text


# ---------------------------------------------------------------------------
# 1. 解析 crates/schema/settings.toml
# ---------------------------------------------------------------------------


def parse_settings_toml(path: Path) -> dict[str, str]:
    text = path.read_text(encoding="utf-8")
    blocks = re.findall(r"\[\[setting\]\](.*?)(?=\[\[setting\]\]|\Z)", text, re.S)
    if not blocks:
        fail(f"[FAIL] 未能从 {path} 解析出 [[setting]] 块")
    result: dict[str, str] = {}
    for block in blocks:
        fields: dict[str, str] = {}
        for line in block.splitlines():
            match = re.match(r"\s*(\w+)\s*=\s*(.+?)\s*$", line)
            if match:
                fields[match.group(1)] = match.group(2)
        key = fields.get("key", "").strip('"')
        ty = fields.get("type", "").strip('"')
        default = fields.get("default", "")
        if not key:
            continue
        if ty == "bool":
            value = "1" if default.strip() == "true" else "0"
        elif ty == "int":
            value = str(int(default))
        elif ty == "list":
            value = ""
        else:
            value = default.strip()
            if value.startswith('"') and value.endswith('"'):
                value = value[1:-1]
        result[key] = value
    return result


# ---------------------------------------------------------------------------
# 2. 解析 C++ config_reader.h 的默认构造
# ---------------------------------------------------------------------------


def struct_body(text: str, name: str) -> str:
    match = re.search(r"struct\s+" + name + r"\s*\{", text)
    if not match:
        fail(f"[FAIL] 未在 config_reader.h 找到 struct {name}")
    depth = 1
    index = match.end()
    while index < len(text) and depth > 0:
        char = text[index]
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
        index += 1
    return text[match.end() : index - 1]


MEMBER_RE = re.compile(
    r"^\s*(bool|int|float|std::wstring|std::string)\s+(\w+)\s*(?:=\s*([^;]+))?;",
    re.M,
)


def struct_members(body: str) -> dict[str, str]:
    members: dict[str, str] = {}
    for ty, name, raw in MEMBER_RE.findall(body):
        value = (raw or "").strip()
        if ty == "bool":
            members[name] = "1" if value in ("true", "1") else "0"
        elif ty in ("int", "float"):
            if not value:
                members[name] = "0"
            elif re.fullmatch(r"'[A-Za-z]'", value):
                members[name] = str(ord(value[1]))
            else:
                members[name] = value.rstrip("f")
        else:
            if value.startswith("L"):
                value = value[1:]
            members[name] = value.strip('"')
    return members


def cpp_ini_defaults(path: Path) -> dict[str, str]:
    text = path.read_text(encoding="utf-8")
    ime = struct_members(struct_body(text, "ImeConfig"))
    keys = struct_members(struct_body(text, "KeyBindings"))
    voice = struct_members(struct_body(text, "VoiceConfig"))

    result: dict[str, str] = {}

    for member, ini_key in SIMPLE_MEMBERS.items():
        if member not in ime:
            fail(f"[FAIL] ImeConfig 缺少成员 {member}")
        result[ini_key] = ime[member]

    for member in FLOAT_AS_INT:
        if member not in ime:
            fail(f"[FAIL] ImeConfig 缺少成员 {member}")
        result[member] = str(int(float(ime[member])))

    result["voice_vad_threshold"] = float_to_str(float(voice["vad_threshold"]))
    result["voice_vad_silence_timeout_sec"] = float_to_str(
        float(voice["vad_silence_timeout_sec"])
    )
    result["voice_vad_min_speech_sec"] = float_to_str(
        float(voice["vad_min_speech_sec"])
    )
    for member, ini_key in VOICE_MEMBERS.items():
        result[ini_key] = voice[member]

    # CandidateTheme 构造函数里的 D2D1::ColorF(0xRRGGBB, 1.0f)
    for member, ini_key in THEME_MEMBERS.items():
        match = re.search(
            rf"\b{member}\(D2D1::ColorF\(0x([0-9A-Fa-f]{{6}})", text
        )
        if not match:
            fail(f"[FAIL] CandidateTheme 缺少默认色 {member}")
        result[ini_key] = match.group(1).upper()

    # 组合键：ctrl_space / shift
    ascii_parts = []
    if keys.get("toggle_ascii_ctrl_space") == "1":
        ascii_parts.append("ctrl_space")
    if keys.get("toggle_ascii_shift") == "1":
        ascii_parts.append("shift")
    result["key_toggle_ascii"] = ",".join(ascii_parts) or "ctrl_space"

    result["key_toggle_fullwidth"] = (
        "shift_space" if keys.get("toggle_fullwidth") == "1" else "none"
    )
    result["key_toggle_punct"] = (
        "ctrl_period" if keys.get("toggle_punct") == "1" else "none"
    )
    traditional = int(keys.get("toggle_traditional_key", "0"))
    result["key_toggle_traditional"] = (
        f"ctrl_shift_{chr(traditional)}" if 65 <= traditional <= 90 else "none"
    )

    page_parts = []
    for member, name in (
        ("page_comma_period", "comma_period"),
        ("page_minus_equal", "minus_equal"),
        ("page_brackets", "brackets"),
        ("page_numpad", "numpad"),
    ):
        if keys.get(member) == "1":
            page_parts.append(name)
    result["key_page_extra"] = ",".join(page_parts)

    # 7 个应用级列表默认空
    for ini_key in (
        "app_ascii",
        "app_cn",
        "app_inline",
        "app_no_inline",
        "app_vim",
        "app_self_draw",
        "app_no_self_draw",
    ):
        result[ini_key] = ""

    return result


def save_config_keys(path: Path) -> list[str]:
    text = path.read_text(encoding="utf-8")
    return re.findall(r'line\("([a-z0-9_]+)=', text)


# ---------------------------------------------------------------------------
# 3. 运行 Rust --dump-defaults
# ---------------------------------------------------------------------------


def run_rust_dump() -> dict[str, dict[str, str]]:
    manifest = SETTINGS_CRATE / "Cargo.toml"
    cmd = [
        "cargo",
        "run",
        "--quiet",
        "--release",
        "--manifest-path",
        str(manifest),
        "--",
        "--dump-defaults",
    ]
    proc = subprocess.run(
        cmd,
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0:
        fail(
            "[FAIL] cargo run --dump-defaults 失败（exit "
            f"{proc.returncode}）：\n{proc.stderr.strip()}"
        )
    groups: dict[str, dict[str, str]] = {}
    current = None
    for line in proc.stdout.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            current = stripped[1:-1]
            groups[current] = {}
        elif current is not None and "=" in line:
            key, value = line.split("=", 1)
            groups[current][key.strip()] = value
    if "ini" not in groups or "schema" not in groups:
        fail(f"[FAIL] --dump-defaults 输出缺少分组：{proc.stdout[:400]}")
    return groups


# ---------------------------------------------------------------------------
# 4. 对比与报告
# ---------------------------------------------------------------------------


def compare(label: str, actual: dict[str, str], expected: dict[str, str]) -> bool:
    missing = sorted(set(expected) - set(actual))
    extra = sorted(set(actual) - set(expected))
    diffs = [
        (key, actual[key], expected[key])
        for key in sorted(set(actual) & set(expected))
        if actual[key] != expected[key]
    ]
    if not missing and not extra and not diffs:
        print(f"[OK]   {label}：{len(expected)} 键，全部一致")
        return True

    print(f"[FAIL] {label}：")
    if missing:
        print(f"  Rust 缺失 {len(missing)} 键：{', '.join(missing)}")
    if extra:
        print(f"  Rust 多出 {len(extra)} 键：{', '.join(extra)}")
    for key, got, want in diffs:
        print(f"  {key}: Rust={got!r} C++/schema={want!r}")
    return False


def main() -> int:
    print("=== config.ini 默认值对拍（P1-2 门禁）===")
    for path in (CPP_HEADER, CPP_SOURCE, SCHEMA_TOML):
        if not path.is_file():
            fail(f"[FAIL] 缺少输入文件：{path}")

    schema = parse_settings_toml(SCHEMA_TOML)
    cpp = cpp_ini_defaults(CPP_HEADER)
    dump = run_rust_dump()

    print("")
    ok = True
    ok &= compare("config.ini 组（Rust vs C++ ImeConfig）", dump["ini"], cpp)
    ok &= compare("schema 组（Rust vs settings.toml）", dump["schema"], schema)

    written = save_config_keys(CPP_SOURCE)
    written_set = set(written)
    rust_ini_set = set(dump["ini"])
    if written_set == rust_ini_set and len(written) == len(written_set):
        print(f"[OK]   SaveConfig 写盘键集合 vs Rust ini 组：{len(written)} 键，一致")
    else:
        ok = False
        print("[FAIL] SaveConfig 写盘键集合与 Rust ini 组不一致：")
        if written_set - rust_ini_set:
            print(f"  SaveConfig 多：{', '.join(sorted(written_set - rust_ini_set))}")
        if rust_ini_set - written_set:
            print(f"  Rust 多：{', '.join(sorted(rust_ini_set - written_set))}")
        if len(written) != len(written_set):
            print("  SaveConfig 源内键重复")

    print("")
    if ok:
        print(
            f"[PASS] 默认值对拍通过：config.ini {len(cpp)} 键 / schema {len(schema)} 键"
        )
        return 0
    print("[FAIL] 默认值对拍未通过")
    return 1


if __name__ == "__main__":
    sys.exit(main())
