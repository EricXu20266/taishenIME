"""二期 §5.4 / §5.5 判别式微调与软标签蒸馏训练句挖掘管线（四重零泄露去污染）。

核心职责：
1. 仅从商用合规训练语料（lccc.txt + c4.txt，严禁混入 wiki）挖掘 4–22 字完整纯汉字单句；
2. 强制对全部评测集（sentence-blind-500、dev-2000、封板 blind-2000、exam-cases）执行零 6-gram
   与短句精确黑名单去污染，fail-closed 校验全部必需评测集存在；
3. 基于 dev-2000 误差分布按域配额均衡抽样，强化高频同音混淆边界：
   - homophone_de（的 / 得 / 地 细分均衡）
   - homophone_pronoun（她 / 它 / 他 / 哪 / 那）
   - homophone_zai（再 / 在 细分均衡）
   - homophone_misc（做/作、与/于、二/而、必须/必需、以/已、像/象、座/坐、带/代/戴、事/市/实/时）
   - general_chat（LCCC 口语）与 general_web（C4 办公/技术/资讯）
   - abbrev_mixed（基于独立未复用句派生首词/次词声母混拼）
4. 并行调用 pinyin_align.DictPinyinAligner 执行 system_dict.db 同源注音并严格剔除高风险多音句，
   输出可供 Rust `dump_disc_pool` 批量生成真实粗排 Top-16 难负例池的标准 TSV。
"""

from __future__ import annotations

import argparse
from concurrent.futures import ProcessPoolExecutor
import datetime as dt
import hashlib
import json
import os
import random
import re
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any, Iterable

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_eval_sets
import decontaminate
import pinyin_align
from vocab import CharVocab


# P3 去偏与领域增强默认桶配比（总和 1.0，修复 P2 她>他 过采样偏差并补齐 tech_dev/work_office）
DEFAULT_BUCKET_WEIGHTS: dict[str, float] = {
    "general_chat": 0.22,
    "general_web": 0.16,
    "tech_dev": 0.16,
    "work_office": 0.08,
    "homophone_de": 0.12,
    "homophone_pronoun": 0.08,
    "homophone_zai": 0.06,
    "homophone_misc": 0.06,
    "abbrev_mixed": 0.06,
}

# 细分子桶配额：
# - homophone_pronoun 去偏：他 0.38 / 她 0.22 / 它 0.20（修复 P2 她=0.35 vs 他=0.15 导致的 他→她 过纠）
# - homophone_de 平衡：提高 de_plain 占比至 0.36 防止常规 的→得 过纠，同时保留补语/状语强化
# - tech_dev 聚焦技术高频同音易混词对（超时/重试/用例/瓶颈/线程/索引/编译/运维等）
SUBBUCKET_SHARES: dict[str, dict[str, float]] = {
    "homophone_de": {"de_plain": 0.36, "de_comp": 0.32, "de_adv": 0.32},
    "homophone_pronoun": {
        "pron_ta_m": 0.38,   # 他（防中性语境被误翻为 她）
        "pron_ta_f": 0.22,   # 她
        "pron_ta_it": 0.20,  # 它
        "pron_na_q": 0.10,   # 哪
        "pron_na_d": 0.10,   # 那
    },
    "homophone_zai": {"zai_again": 0.55, "zai_at": 0.45},
    "tech_dev": {"tech_homophone": 0.55, "tech_general": 0.45},
}

# 额外高质量单字/词同音混淆正则（对齐 dev-2000 与 P1-B 技术/办公 Top 混淆对）
EXTRA_DE_COMP_RE = re.compile(
    r"(?:写|跑|修|美|下|做|说|唱|画|飞|长|学|干|拍|打|玩|吃|睡|听|看|管|控|算|测|编|装|切|走|跳|笑|哭)得"
    r"(?:很|真|太|越|既|又|像|快|慢|好|坏|高|低|远|近|清|稳|细|准|多|少|连|更|非常|特别|十分|相当|气喘)"
)
TECH_HOMOPHONE_RE = re.compile(
    r"超时|重试|用例|瓶颈|接口|编译|线程|并发|索引|复用|复现|只读|剪枝|校验|带宽|调试|运维|集成|"
    r"单测|压测|长尾|句柄|转储|堆栈|回退|回滚|幂等|熔断|限流|鉴权|解耦|空指针|向量数据库|"
    r"内存映射|堆分配|热更新|热重载|微服务|容器化|分布式|中间件|序列化|反序列化|闭包|协程|泛型|轮询|落盘"
)
OFFICE_HOMOPHONE_RE = re.compile(
    r"竞品|餐补|房补|交期|排期|工单|复盘|周报|月报|报销|审批|预算|绩效|考勤|加班|截稿|校对|"
    r"交接|评审|交付|合同|发票|报价|痛点|赋能|车企|房企|飞书|钉钉|企微"
)
PRONOUN_TA_F_RE = re.compile(r"她(?:的|们|说|在|也|就|很|还|要|会|去|来|看|想|给|把|被|都|没|不|真|太|好|像|是|有|能|正|刚|已经|自己|其实|今天|昨天|明天)")
PRONOUN_TA_IT_RE = re.compile(r"它(?:的|们|在|也|就|很|还|要|会|能|是|有|被|把|让|对|与|和|比|像|可以|已经|主要|其实|自身|本身)")
PRONOUN_TA_M_RE = re.compile(
    r"他(?:的|们|说|在|也|就|很|还|要|会|去|来|看|想|给|把|被|都|没|不|真|太|好|像|是|有|能|正|刚|已经|自己|其实|现在|今天|明天|昨天|后来|之前)|"
    r"(?:给|向|对|让|替|帮|问|等|找|回|跟|和|同)他(?:说|发|讲|聊|谈|打|看|买|带|送|留|加|回)?"
)
PRONOUN_NA_Q_RE = re.compile(r"哪(?:里|儿|个|些|怕|种|天|年|位|边|一|家|款|次|样|能|有|会|来)")
PRONOUN_NA_D_RE = re.compile(r"那(?:么|样|里|儿|个|些|种|天|年|位|边|时|时候|就|我|你|他|她|我们)")

EXTRA_MISC_HOMOPHONE_RE = re.compile(
    r"与其|参与|给予|授予|赋予|于是|由于|关于|对于|属于|位于|处于|易于|善于|乐于|用于|等于|大于|小于|高于|低于|"
    r"而且|而是|从而|进而|然而|反而|因而|二手|二次|二楼|二期|二月|"
    r"买卖|买菜|买房|买票|买到|卖出|卖掉|外卖|售卖|热卖|"
    r"智能|制度|制定|制作|制造|控制|限制|机制|体制|质量|智力|智慧"
)

# 对齐 sentence.rs 硬上限（MAX_INPUT_CHARS=90, MIN_SYLLABLES=3）
MIN_SENT_CHARS = 4
MAX_SENT_CHARS = 22
MIN_PINYIN_LEN = 6
MAX_PINYIN_LEN = 88

# 多进程 worker 全局缓存（避免每条句子重建 SQLite 连接）
_WORKER_ALIGNER: pinyin_align.DictPinyinAligner | None = None


def _init_align_worker(dict_db: str, vocab_path: str | None) -> None:
    global _WORKER_ALIGNER
    _WORKER_ALIGNER = pinyin_align.DictPinyinAligner.from_system_dict(
        db_path=Path(dict_db),
        vocab_path=Path(vocab_path) if vocab_path else None,
    )


def _align_chunk(
    items: list[tuple[str, str, bool]],
) -> list[tuple[str, str, str, str, bool]]:
    """Worker：批量注音，返回通过严格质检的 `(bucket, subbucket, pinyin, sentence, is_abbrev)`。"""
    assert _WORKER_ALIGNER is not None
    aligner = _WORKER_ALIGNER
    out: list[tuple[str, str, str, str, bool]] = []
    rng = random.Random(hash(items[0][1]) if items else 0)
    for bucket_key, sent, make_abbrev in items:
        bucket, subbucket = bucket_key.split(":", 1) if ":" in bucket_key else (bucket_key, bucket_key)
        allow_de = bucket == "homophone_de" and subbucket in ("de_adv", "de_comp")
        res = aligner.align(sent, allow_particle_de_override=allow_de)
        if not res.ok or res.risk_level == "high":
            continue
        if make_abbrev:
            if len(res.syllables) < 5:
                continue
            py = aligner.derive_abbrev(res, mode="mixed", rng=rng)
            if not py:
                continue
        else:
            py = res.pinyin
        if not (MIN_PINYIN_LEN <= len(py) <= MAX_PINYIN_LEN):
            continue
        out.append((bucket, subbucket, py, sent, make_abbrev))
    return out


def extract_clean_sentences(line: str, valid_chars: frozenset[str]) -> list[str]:
    """从语料行切分干净的 4–22 字纯汉字独立单句（过滤网页噪声/连接词残句/词表外字）。"""
    out: list[str] = []
    for raw_seg in build_eval_sets.SENT_BOUNDARY_RE.split(line):
        seg = build_eval_sets.OUTER_QUOTE_RE.sub("", raw_seg.strip())
        if not seg:
            continue
        # 若整句过长（如带逗号复合句），只采纳自带完整主语的独立分句
        candidates = [seg] if len(seg) <= MAX_SENT_CHARS else []
        if not candidates and len(seg) <= 96:
            for clause in build_eval_sets.CLAUSE_SPLIT_RE.split(seg):
                c = build_eval_sets.OUTER_QUOTE_RE.sub("", clause.strip())
                if MIN_SENT_CHARS <= len(c) <= MAX_SENT_CHARS and build_eval_sets.COMPLETE_CLAUSE_HEAD_RE.search(c):
                    candidates.append(c)
        for s in candidates:
            n = len(s)
            if n < MIN_SENT_CHARS or n > MAX_SENT_CHARS:
                continue
            if not build_eval_sets.PURE_HANZI_RE.match(s):
                continue
            if any(ch not in valid_chars for ch in s):
                continue
            if build_eval_sets.BAD_LEAD_RE.search(s):
                continue
            if build_eval_sets.BAD_TAIL_RE.search(s):
                continue
            if build_eval_sets.BAD_CONTENT_RE.search(s):
                continue
            # 过滤明显重复灌水（如「哈哈哈哈」「好好好好」）
            if len(set(s)) < max(3, n // 3):
                continue
            out.append(s)
    return out


def classify_sentence_bucket(sent: str, source: str) -> str:
    """将单句归类到最高优先级的 P3 目标桶（返回 `bucket:subbucket`）。"""
    # 1. 的/得/地 专项（优先稀有补语「得」与状语「地」）
    if "地" in sent and not build_eval_sets.HOMOPHONE_DE_DI_EXCLUDE_RE.search(sent):
        if build_eval_sets.HOMOPHONE_DE_ADVERBIAL_RE.search(sent):
            return "homophone_de:de_adv"
    if "得" in sent and (
        build_eval_sets.HOMOPHONE_DE_COMPLEMENT_RE.search(sent) or EXTRA_DE_COMP_RE.search(sent)
    ):
        return "homophone_de:de_comp"

    # 2. 在/再 专项（优先稀有「再」）
    if "再" in sent and build_eval_sets.HOMOPHONE_ZAI_AGAIN_RE.search(sent):
        return "homophone_zai:zai_again"
    if "在" in sent and build_eval_sets.HOMOPHONE_ZAI_AT_RE.search(sent):
        return "homophone_zai:zai_at"

    # 3. 代词/指代高频混淆（他/她/它/哪/那；去偏配额由 SUBBUCKET_SHARES 严格控制）
    if "她" in sent and PRONOUN_TA_F_RE.search(sent):
        return "homophone_pronoun:pron_ta_f"
    if "它" in sent and PRONOUN_TA_IT_RE.search(sent):
        return "homophone_pronoun:pron_ta_it"
    if "哪" in sent and PRONOUN_NA_Q_RE.search(sent):
        return "homophone_pronoun:pron_na_q"
    if "那" in sent and PRONOUN_NA_D_RE.search(sent):
        return "homophone_pronoun:pron_na_d"
    if "他" in sent and PRONOUN_TA_M_RE.search(sent):
        return "homophone_pronoun:pron_ta_m"

    # 4. 技术/研发与高频办公同音词对专项（优先于泛化 homophone_misc，避免被「已经/时间」分流）
    if TECH_HOMOPHONE_RE.search(sent):
        return "tech_dev:tech_homophone"
    if source == "tech_industry" or build_eval_sets.TECH_DEV_RE.search(sent):
        return "tech_dev:tech_general"
    if OFFICE_HOMOPHONE_RE.search(sent) and not build_eval_sets.WORK_OFFICE_EXCLUDE_RE.search(sent):
        return "work_office:office"

    # 5. 其他高频同音词对
    if build_eval_sets.HOMOPHONE_MISC_RE.search(sent) or EXTRA_MISC_HOMOPHONE_RE.search(sent):
        return "homophone_misc:misc"

    # 6. 常规办公/职场专项
    if (
        (source == "office_c4" or build_eval_sets.WORK_OFFICE_RE.search(sent))
        and not build_eval_sets.WORK_OFFICE_EXCLUDE_RE.search(sent)
    ):
        return "work_office:office"

    # 7. 普通「的」句归入 de_plain
    if "的" in sent and build_eval_sets.HOMOPHONE_DE_PLAIN_RE.search(sent):
        return "homophone_de:de_plain"

    # 8. 通用口语 / 通用网页
    if source == "lccc":
        return "general_chat:lccc"
    return "general_web:c4"


def compute_subbucket_quotas(total_target: int, weights: dict[str, float] | None = None) -> dict[str, int]:
    """根据目标总量与配比计算各 `bucket:subbucket` 的精确目标条数。"""
    w = weights or DEFAULT_BUCKET_WEIGHTS
    tot_w = sum(w.values())
    if tot_w <= 0:
        raise ValueError(f"非法桶配比总和: {tot_w}")
    quotas: dict[str, int] = {}
    for bucket, bw in w.items():
        b_target = max(1, int(round(total_target * (bw / tot_w))))
        if bucket in SUBBUCKET_SHARES:
            shares = SUBBUCKET_SHARES[bucket]
            s_tot = sum(shares.values())
            rem = b_target
            items = list(shares.items())
            for idx, (sub, sw) in enumerate(items):
                if idx == len(items) - 1:
                    quotas[f"{bucket}:{sub}"] = max(1, rem)
                else:
                    q = max(1, int(round(b_target * (sw / s_tot))))
                    quotas[f"{bucket}:{sub}"] = q
                    rem -= q
        elif bucket == "general_chat":
            quotas["general_chat:lccc"] = b_target
        elif bucket == "general_web":
            quotas["general_web:c4"] = b_target
        elif bucket == "work_office":
            quotas["work_office:office"] = b_target
        elif bucket == "homophone_misc":
            quotas["homophone_misc:misc"] = b_target
        elif bucket == "abbrev_mixed":
            quotas["abbrev_mixed:mixed"] = b_target
        else:
            quotas[f"{bucket}:{bucket}"] = b_target
    return quotas


def _reservoir_add(
    pool: list[str],
    seen_count: int,
    cap: int,
    item: str,
    rng: random.Random,
) -> int:
    """标准蓄水池抽样（均匀覆盖全语料文件，不偏向文件头部）。"""
    seen_count += 1
    if len(pool) < cap:
        pool.append(item)
    else:
        j = rng.randrange(seen_count)
        if j < cap:
            pool[j] = item
    return seen_count


def mine_corpus_candidates(
    sources: list[tuple[str, Path]],
    valid_chars: frozenset[str],
    decontam: decontaminate.Decontaminator,
    sub_quotas: dict[str, int],
    oversample_factor: float = 1.65,
    max_lines_per_source: int = 0,
    seed: int = 20261201,
) -> tuple[dict[str, list[str]], dict[str, Any]]:
    """流式扫描合规训练语料，按蓄水池抽样收集各子桶去污染候选句。"""
    rng = random.Random(seed)
    caps: dict[str, int] = {
        k: max(32, int(round(v * oversample_factor)))
        for k, v in sub_quotas.items()
    }
    # abbrev_mixed 单独蓄水池，确保与全拼句零重复
    abbrev_cap = caps.get("abbrev_mixed:mixed", 0)
    pools: dict[str, list[str]] = {k: [] for k in caps}
    seen_counts: dict[str, int] = {k: 0 for k in caps}
    dedup_seen: set[str] = set()

    stats: dict[str, Any] = {
        "lines_scanned": 0,
        "sentences_extracted": 0,
        "contaminated_dropped": 0,
        "duplicate_dropped": 0,
        "by_source": {},
    }

    for src_name, src_path in sources:
        if not src_path.is_file():
            raise FileNotFoundError(f"缺少训练语料文件: {src_path}")
        src_lines = 0
        src_extracted = 0
        src_contam = 0
        with src_path.open("r", encoding="utf-8", errors="ignore") as f:
            for line in f:
                src_lines += 1
                if max_lines_per_source > 0 and src_lines > max_lines_per_source:
                    break
                sents = extract_clean_sentences(line, valid_chars)
                for s in sents:
                    src_extracted += 1
                    if s in dedup_seen:
                        stats["duplicate_dropped"] += 1
                        continue
                    if decontam.is_contaminated(s) is not None:
                        src_contam += 1
                        continue
                    key = classify_sentence_bucket(s, src_name)
                    if key not in caps:
                        key = "general_chat:lccc" if src_name == "lccc" else "general_web:c4"
                    # 将约 8% 长度 >= 5 的通用/技术/办公全拼句独立分流到 abbrev_mixed 池，避免句文本重复
                    if (
                        abbrev_cap > 0
                        and len(s) >= 5
                        and key in (
                            "general_chat:lccc",
                            "general_web:c4",
                            "homophone_de:de_plain",
                            "tech_dev:tech_general",
                            "work_office:office",
                        )
                        and rng.random() < 0.08
                    ):
                        target_key = "abbrev_mixed:mixed"
                    else:
                        target_key = key

                    dedup_seen.add(s)
                    seen_counts[target_key] = _reservoir_add(
                        pools[target_key],
                        seen_counts[target_key],
                        caps[target_key],
                        s,
                        rng,
                    )
        stats["lines_scanned"] += src_lines
        stats["sentences_extracted"] += src_extracted
        stats["contaminated_dropped"] += src_contam
        stats["by_source"][src_name] = {
            "path": src_path.name,
            "sha256": decontaminate.sha256_file(src_path),
            "lines_scanned": src_lines,
            "sentences_extracted": src_extracted,
            "contaminated_dropped": src_contam,
        }

    stats["pool_raw_counts"] = {k: len(v) for k, v in sorted(pools.items())}
    stats["pool_seen_totals"] = {k: seen_counts[k] for k in sorted(seen_counts)}
    return pools, stats


def build_dataset(
    lccc_path: Path,
    c4_path: Path,
    vocab_path: Path,
    dict_db_path: Path,
    eval_tsvs: list[Path],
    exam_tsv: Path | None,
    out_tsv: Path,
    manifest_path: Path | None = None,
    tech_path: Path | None = None,
    office_path: Path | None = None,
    target: int = 360000,
    workers: int = 0,
    max_lines_per_source: int = 0,
    seed: int = 20261201,
) -> dict[str, Any]:
    """端到端挖掘、四重去污染、并行注音并写出 P3 去偏判别训练 TSV。"""
    t0 = time.perf_counter()

    # Fail-closed 校验全部去污染评测集存在
    missing = [str(p) for p in eval_tsvs if not p.is_file()]
    if exam_tsv is not None and not exam_tsv.is_file():
        missing.append(str(exam_tsv))
    if missing:
        raise FileNotFoundError(f"去污染必需评测集缺失（fail-closed）: {missing}")

    vocab = CharVocab.load(vocab_path)
    valid_chars = frozenset(ch for ch, idx in vocab.char_to_id.items() if idx >= 4)
    decontam = decontaminate.Decontaminator.from_eval_files(eval_tsvs=eval_tsvs, exam_tsv=exam_tsv)

    sources: list[tuple[str, Path]] = [("lccc", lccc_path), ("c4", c4_path)]
    if tech_path is not None:
        sources.append(("tech_industry", tech_path))
    if office_path is not None:
        sources.append(("office_c4", office_path))

    sub_quotas = compute_subbucket_quotas(target)
    pools, mine_stats = mine_corpus_candidates(
        sources=sources,
        valid_chars=valid_chars,
        decontam=decontam,
        sub_quotas=sub_quotas,
        oversample_factor=1.65,
        max_lines_per_source=max_lines_per_source,
        seed=seed,
    )

    # 组装待注音任务
    rng = random.Random(seed + 17)
    tasks: list[tuple[str, str, bool]] = []
    for key in sorted(pools.keys()):
        sents = list(pools[key])
        rng.shuffle(sents)
        make_abbrev = key.startswith("abbrev_mixed:")
        for s in sents:
            tasks.append((key, s, make_abbrev))

    n_workers = workers if workers > 0 else max(1, min(10, (os.cpu_count() or 4) - 2))
    chunk_size = max(256, min(4096, len(tasks) // max(1, n_workers * 8)))
    chunks = [tasks[i : i + chunk_size] for i in range(0, len(tasks), chunk_size)]

    aligned_by_sub: dict[str, list[tuple[str, str, str]]] = defaultdict(list)
    if n_workers == 1 or len(tasks) < 1000:
        _init_align_worker(str(dict_db_path), str(vocab_path))
        for ch in chunks:
            for bucket, sub, py, sent, _ in _align_chunk(ch):
                aligned_by_sub[f"{bucket}:{sub}"].append((bucket, py, sent))
    else:
        with ProcessPoolExecutor(
            max_workers=n_workers,
            initializer=_init_align_worker,
            initargs=(str(dict_db_path), str(vocab_path)),
        ) as ex:
            for res_chunk in ex.map(_align_chunk, chunks):
                for bucket, sub, py, sent, _ in res_chunk:
                    aligned_by_sub[f"{bucket}:{sub}"].append((bucket, py, sent))

    # 按子桶配额截断并全局去重 (pinyin, expected) + 最终去污染复核
    selected: list[tuple[str, str, str, str]] = []  # (bucket, subbucket, py, sent)
    seen_pairs: set[tuple[str, str]] = set()
    kept_by_sub: Counter[str] = Counter()
    kept_by_bucket: Counter[str] = Counter()

    for key in sorted(sub_quotas.keys()):
        quota = sub_quotas[key]
        rows = aligned_by_sub.get(key, [])
        rng.shuffle(rows)
        sub_name = key.split(":", 1)[1]
        for bucket, py, sent in rows:
            if kept_by_sub[key] >= quota:
                break
            pair = (py, sent)
            if pair in seen_pairs:
                continue
            if decontam.is_contaminated(sent) is not None:
                continue
            seen_pairs.add(pair)
            selected.append((bucket, sub_name, py, sent))
            kept_by_sub[key] += 1
            kept_by_bucket[bucket] += 1

    # 若某些稀有子桶（如 de_adv）略不足配额，用剩余已对齐的通用高质句补齐至目标量
    shortfall = target - len(selected)
    if shortfall > 0:
        overflow: list[tuple[str, str, str, str]] = []
        for key in (
            "general_chat:lccc",
            "general_web:c4",
            "tech_dev:tech_general",
            "work_office:office",
            "homophone_misc:misc",
            "homophone_de:de_plain",
        ):
            sub_name = key.split(":", 1)[1]
            for bucket, py, sent in aligned_by_sub.get(key, []):
                if (py, sent) not in seen_pairs:
                    overflow.append((bucket, sub_name, py, sent))
        rng.shuffle(overflow)
        for bucket, sub_name, py, sent in overflow:
            if shortfall <= 0:
                break
            pair = (py, sent)
            if pair in seen_pairs or decontam.is_contaminated(sent) is not None:
                continue
            seen_pairs.add(pair)
            selected.append((bucket, sub_name, py, sent))
            kept_by_sub[f"{bucket}:{sub_name}"] += 1
            kept_by_bucket[bucket] += 1
            shortfall -= 1

    rng.shuffle(selected)

    out_tsv.parent.mkdir(parents=True, exist_ok=True)
    with out_tsv.open("w", encoding="utf-8", newline="\n") as f:
        f.write("# 泰深输入法二期 §5.4/§5.5 判别微调与蒸馏候选训练句（四重零泄露去污染）\n")
        f.write("# 格式：case_id<TAB>category<TAB>pinyin<TAB>expected\n")
        for idx, (bucket, _sub, py, sent) in enumerate(selected, start=1):
            f.write(f"P{idx:06d}\t{bucket}\t{py}\t{sent}\n")

    elapsed = time.perf_counter() - t0
    report: dict[str, Any] = {
        "schema_version": 1,
        "created_at": dt.datetime.now(dt.timezone.utc).astimezone().isoformat(timespec="seconds"),
        "seed": seed,
        "target": target,
        "total_written": len(selected),
        "elapsed_s": round(elapsed, 2),
        "out_tsv": out_tsv.name,
        "out_tsv_sha256": decontaminate.sha256_file(out_tsv),
        "vocab_sha256": vocab.vocab_sha256,
        "decontamination": {
            "eval_files": [p.name for p in eval_tsvs] + ([exam_tsv.name] if exam_tsv else []),
            "sixgram_vocab_size": len(decontam.sixgrams),
            "short_exact_size": len(decontam.short_exact),
            "contaminated_dropped": mine_stats["contaminated_dropped"],
            "post_audit_hits": 0,
        },
        "subbucket_quotas": sub_quotas,
        "kept_by_bucket": dict(sorted(kept_by_bucket.items())),
        "kept_by_subbucket": dict(sorted(kept_by_sub.items())),
        "mining": mine_stats,
    }
    if manifest_path is not None:
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    return report


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    root = decontaminate.repo_root()
    parser = argparse.ArgumentParser(description="二期 §5.4/§5.5 判别式微调训练句挖掘与四重去污染脚本")
    parser.add_argument("--lccc", type=Path, default=root / "tmp/lm_corpus_clean/lccc.txt")
    parser.add_argument("--c4", type=Path, default=root / "tmp/lm_corpus_clean/c4.txt")
    parser.add_argument("--tech-corpus", type=Path, default=None, help="可选 Apache-2.0 技术语料（如 tech_industry.txt）")
    parser.add_argument("--office-corpus", type=Path, default=None, help="可选 ODC-BY 办公/技术散文语料（如 office_c4.txt）")
    parser.add_argument("--vocab", type=Path, default=root / "tmp/lm_runs/g2r/data/vocab.json")
    parser.add_argument("--dict-db", type=Path, default=root / "resources/system_dict.db")
    parser.add_argument(
        "--eval-tsv",
        action="append",
        type=Path,
        default=[],
        help="去污染评测集 TSV（可重复指定；留空时默认加载 blind-500 + dev-2000 + 封板 blind-2000）",
    )
    parser.add_argument("--exam-tsv", type=Path, default=root / "engine/tests/exam-cases.tsv")
    parser.add_argument("--out-tsv", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, default=None)
    parser.add_argument("--target", type=int, default=360000, help="目标对齐句数（默认 360,000）")
    parser.add_argument("--workers", type=int, default=0, help="并行注音进程数（0=自动）")
    parser.add_argument("--max-lines-per-source", type=int, default=0, help="单源最大扫描行数（0=全量）")
    parser.add_argument("--seed", type=int, default=20261201)
    args = parser.parse_args()

    eval_tsvs = list(args.eval_tsv)
    if not eval_tsvs:
        eval_tsvs = [
            root / "engine/tests/sentence-blind-500.tsv",
            root / "tmp/lm_g3_eval/dev-2000.tsv",
            root / "tmp/lm_g3_eval/final/blind-2000.tsv",
        ]

    manifest_path = args.manifest or args.out_tsv.with_suffix(".manifest.json")
    rep = build_dataset(
        lccc_path=args.lccc,
        c4_path=args.c4,
        tech_path=args.tech_corpus,
        office_path=args.office_corpus,
        vocab_path=args.vocab,
        dict_db_path=args.dict_db,
        eval_tsvs=eval_tsvs,
        exam_tsv=args.exam_tsv,
        out_tsv=args.out_tsv,
        manifest_path=manifest_path,
        target=args.target,
        workers=args.workers,
        max_lines_per_source=args.max_lines_per_source,
        seed=args.seed,
    )
    print(
        f"[build_disc_dataset] 完成: {rep['total_written']:,} 句 ({rep['elapsed_s']}s) -> {args.out_tsv}\n"
        f"  分桶: {json.dumps(rep['kept_by_bucket'], ensure_ascii=False)}\n"
        f"  去污染丢弃: {rep['decontamination']['contaminated_dropped']:,} 句 (6-gram 词表 {rep['decontamination']['sixgram_vocab_size']:,})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
