#!/usr/bin/env python3
"""α 完备性门禁（FIX-PLAN-OMNIPLATFORM §零）。

真源关系：
  - `crates/schema/classify.toml` 的 `alpha_fields` 是「平台可见状态」权威清单；
  - `crates/protocol/src/lib.rs::EditState` 是状态字段的定义真源；
  - `docs/modules/classify/ALPHA.md` 是清单的人类可读说明与 state-only 允许清单出处。

双向门禁：
  A. 正向：`alpha_fields` 每一项必须在 `EditState` 有定义（直接字段或派生投影）。
  B. 反向：规则 `when` 中引用的状态标识符必须列入 `alpha_fields`（非 α 词汇除外）。
  C. 覆盖：`alpha_fields` 每一项必须被至少一条规则 `when` 引用，或列入 STATE_ONLY_ALLOWLIST。

用法：python tools/check_alpha.py   （退出码 0 = PASS，非 0 = FAIL）
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

# Windows 控制台默认 GBK，强制 UTF-8 输出避免中文判据明细乱码
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")

try:
    import tomllib  # Python 3.11+
except ModuleNotFoundError:  # pragma: no cover
    print("需要 Python 3.11+（tomllib）", file=sys.stderr)
    sys.exit(2)

REPO = Path(__file__).resolve().parent.parent
CLASSIFY_TOML = REPO / "crates" / "schema" / "classify.toml"
PROTOCOL_LIB = REPO / "crates" / "protocol" / "src" / "lib.rs"

# ── 派生投影：α 字段名 → EditState 定义字段 ──
# buffer_empty / cursor_at_end 不是 EditState 的直接字段，而是 buffer / cursor 的派生投影。
DERIVED_PROJECTIONS = {
    "buffer_empty": "buffer",
    "cursor_at_end": "cursor",
}

# ── state-only 允许清单：未被任何 classify 规则 `when` 消费、但属权威 α 状态的字段 ──
# 每项必须带理由；新增 state-only 字段须同步登记到 docs/modules/classify/ALPHA.md。
STATE_ONLY_ALLOWLIST = {
    "mode.full_width": "模式位，平台呈现/决策输入，当前规则未消费",
    "mode.traditional": "模式位，平台呈现/决策输入，当前规则未消费",
    "cursor_at_end": "光标投影，当前规则未消费",
    "punct.double_quote_open": "引号开闭奇偶，由 punct_fst Mealy 机（eval_chinese_punct）消费，非 classify `when` 输入",
    "punct.single_quote_open": "引号开闭奇偶，由 punct_fst Mealy 机（eval_chinese_punct）消费，非 classify `when` 输入",
    "punct.after_digit": "数字后小数点态，由 punct_fst Mealy 机（eval_chinese_punct）消费，非 classify `when` 输入",
    # state-only：由 core::step 维护（PageNext 累加 / 非 PageNext 清零），非 classify 规则输入。
    # **不进** edit_state_hash：serde(skip) 字段进哈希会令哈希非序列化稳定（SpecFrame.next_state
    # 序列化丢字段后 next_hash ≠ hash(解码态)，帧自洽破裂）。F2 已废除「翻页计数进组词」触发，
    # 本字段为跟踪态，组词新入口待产品决策。
    "page_advances": "§零 新增；F2 core::step 跟踪态（不进 hash、非 classify 规则输入；进组词触发已废除）",
}

# ── 非 α 词汇：`when` 中合法出现但不属 α 状态的标识符 ──
NON_ALPHA_KEYWORDS = {
    "key", "keypad", "digit_index", "true", "false", "in",
}
# 枚举值与裸键名/修饰键名（出现在 `special == X` / `key == Ctrl+X` 等括号外语境）
NON_ALPHA_VALUES = {
    "None", "Calculator", "NumberUpper", "Unicode",  # SpecialMode
    "PunctSet",  # 标点集名
    "Ctrl", "Alt", "Super", "Shift",  # 修饰键名（key == Ctrl+Space 等组合键拆分产物）
    "Period", "Semicolon", "Apostrophe", "Delete", "Space", "Escape",
}


def parse_edit_state_fields(text: str) -> set[str]:
    """从 protocol lib.rs 提取 `pub struct EditState { ... }` 的直接字段名。"""
    m = re.search(r"pub struct EditState\s*\{(.*?)\n\}", text, re.DOTALL)
    if not m:
        raise RuntimeError("无法定位 pub struct EditState")
    body = m.group(1)
    fields: set[str] = set()
    for line in body.splitlines():
        line = line.strip()
        if line.startswith("#["):  # 属性（如 #[serde(skip)]）
            continue
        fm = re.match(r"pub\s+([A-Za-z_][A-Za-z0-9_]*)\s*:", line)
        if fm:
            fields.add(fm.group(1))
    return fields


def resolve_alpha_to_field(alpha_field: str) -> str:
    """把 α 字段名解析为 EditState 定义字段名。"""
    if alpha_field in DERIVED_PROJECTIONS:
        return DERIVED_PROJECTIONS[alpha_field]
    if "." in alpha_field:
        return alpha_field.split(".", 1)[0]
    return alpha_field


def extract_when_refs(when: str) -> list[str]:
    """从 `when` 表达式提取候选 α 状态引用标识符（已剔除方括号列表/区间/setting/mods/关键字）。

    注：不删圆括号——括号非标识符字符，`re.findall` 天然以之为分隔；删括号会误删
    括号内的 α 引用（如规则 20 的 `(special != None || symbol_prefix)`）。
    """
    s = re.sub(r"\[[^\]]*\]", " ", when)          # 去 [...] 列表
    s = re.sub(r"\b\w+\.\.\w+\b", " ", s)          # 去 X..Y 区间
    s = re.sub(r"\b(?:setting|mods)\.\w+", " ", s)  # 去 setting.* / mods.*
    ids = re.findall(
        r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*", s
    )
    return [i for i in ids if i not in NON_ALPHA_KEYWORDS]


def main() -> int:
    classify = tomllib.loads(CLASSIFY_TOML.read_text(encoding="utf-8"))
    alpha_fields: list[str] = classify["meta"]["alpha_fields"]
    rules: list[dict] = classify.get("rule", [])
    alpha_set = set(alpha_fields)

    protocol_text = PROTOCOL_LIB.read_text(encoding="utf-8")
    edit_state_fields = parse_edit_state_fields(protocol_text)

    failures: list[str] = []

    # ── A. 正向：alpha_fields → EditState 定义 ──
    for af in alpha_fields:
        target = resolve_alpha_to_field(af)
        if target not in edit_state_fields:
            failures.append(
                f"[A 正向] alpha_fields 项 `{af}` 解析到 EditState 字段 `{target}`，"
                f"但 EditState 无此定义（现有字段：{sorted(edit_state_fields)}）"
            )

    # ── 收集规则 when 引用 ──
    referenced: set[str] = set()
    for rule in rules:
        rid = rule.get("id", "?")
        when = rule.get("when", "")
        for ref in extract_when_refs(when):
            if ref in NON_ALPHA_VALUES:
                continue  # 枚举值/裸键名，非 α 状态
            if ref in alpha_set:
                referenced.add(ref)
            else:
                # 反向：规则引用了未列入 alpha_fields 的标识符（疑似隐藏状态）
                # 排除明显非状态词汇（如未来扩展的关键字）
                failures.append(
                    f"[B 反向] 规则 `{rid}` 的 when 引用 `{ref}`，"
                    f"但 `{ref}` 未列入 alpha_fields"
                )

    # ── C. 覆盖：每个 alpha 字段被引用或在允许清单 ──
    for af in alpha_fields:
        if af in referenced:
            continue
        if af in STATE_ONLY_ALLOWLIST:
            continue
        failures.append(
            f"[C 覆盖] alpha_fields 项 `{af}` 未被任何规则 when 引用，"
            f"且不在 STATE_ONLY_ALLOWLIST（见 docs/modules/classify/ALPHA.md）"
        )

    # ── 允许清单一致性：清单里的项必须仍在 alpha_fields（防僵尸条目）──
    for af in STATE_ONLY_ALLOWLIST:
        if af not in alpha_set:
            failures.append(
                f"[允许清单] STATE_ONLY_ALLOWLIST 项 `{af}` 已不在 alpha_fields，请清理"
            )

    if failures:
        print("=== check_alpha FAIL ===")
        for f in failures:
            print("  " + f)
        return 1

    print(
        f"=== check_alpha PASS === "
        f"alpha_fields={len(alpha_fields)} rules={len(rules)} "
        f"referenced={len(referenced)} state_only={len(STATE_ONLY_ALLOWLIST)}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())