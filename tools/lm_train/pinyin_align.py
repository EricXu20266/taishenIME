"""引擎词库同源分词注音与多音字消歧检测器（手册 §3.5）。

核心职责：
1. 读取引擎系统词库（resources/system_dict.db）并校验音节集合严格对齐 engine/src/pinyin/mod.rs；
2. 以词库词频执行最大对数得分动态规划分词注音，并与 pypinyin（若可用）交叉校验；
3. 检测「未被多字词唯一消歧的多音单字」及「跨端读音分歧」，支持宁缺毋滥严格过滤；
4. 按 sentence-blind-500.tsv 同口径派生全拼、混拼（首词声母 + 余下全拼）与纯声母简拼。
"""

from __future__ import annotations

import argparse
import json
import math
import random
import re
import sqlite3
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterable

try:
    from pypinyin import Style as _PypinyinStyle
    from pypinyin import lazy_pinyin as _pypinyin_lazy
except ImportError:  # pragma: no cover
    _PypinyinStyle = None
    _pypinyin_lazy = None


# 严格对齐 engine/src/pinyin/mod.rs 中的 411 条 VALID_SYLLABLES（不含声调，ü 写作 v）
VALID_SYLLABLES: frozenset[str] = frozenset(
    {
        "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi",
        "bian", "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce",
        "cen", "ceng", "cha", "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong",
        "chou", "chu", "chua", "chuai", "chuan", "chuang", "chui", "chun", "chuo", "ci", "cong", "cou",
        "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan", "dang", "dao", "de", "dei", "den",
        "deng", "di", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "dui", "dun",
        "duo", "e", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fo", "fou",
        "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong", "gou", "gu",
        "gua", "guai", "guan", "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang", "hao", "he",
        "hei", "hen", "heng", "hong", "hou", "hu", "hua", "huai", "huan", "huang", "hui", "hun", "huo",
        "ji", "jia", "jian", "jiang", "jiao", "jie", "jin", "jing", "jiong", "jiu", "ju", "juan",
        "jue", "jun", "ka", "kai", "kan", "kang", "kao", "ke", "kei", "ken", "keng", "kong", "kou",
        "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo", "la", "lai", "lan", "lang", "lao",
        "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie", "lin", "ling", "liu", "long",
        "lou", "lu", "luan", "lun", "luo", "lv", "lve", "ma", "mai", "man", "mang", "mao", "me", "mei",
        "men", "meng", "mi", "mian", "miao", "mie", "min", "ming", "miu", "mo", "mou", "mu", "na",
        "nai", "nan", "nang", "nao", "ne", "nei", "nen", "neng", "ni", "nian", "niang", "niao", "nie",
        "nin", "ning", "niu", "nong", "nou", "nu", "nuan", "nuo", "nv", "nve", "o", "ou", "pa", "pai",
        "pan", "pang", "pao", "pei", "pen", "peng", "pi", "pian", "piao", "pie", "pin", "ping", "po",
        "pou", "pu", "qi", "qia", "qian", "qiang", "qiao", "qie", "qin", "qing", "qiong", "qiu", "qu",
        "quan", "que", "qun", "ran", "rang", "rao", "re", "ren", "reng", "ri", "rong", "rou", "ru",
        "rua", "ruan", "rui", "run", "ruo", "sa", "sai", "san", "sang", "sao", "se", "sen", "seng",
        "sha", "shai", "shan", "shang", "shao", "she", "shei", "shen", "sheng", "shi", "shou", "shu",
        "shua", "shuai", "shuan", "shuang", "shui", "shun", "shuo", "si", "song", "sou", "su", "suan",
        "sui", "sun", "suo", "ta", "tai", "tan", "tang", "tao", "te", "tei", "teng", "ti", "tian",
        "tiao", "tie", "ting", "tong", "tou", "tu", "tuan", "tui", "tun", "tuo", "wa", "wai", "wan",
        "wang", "wei", "wen", "weng", "wo", "wu", "xi", "xia", "xian", "xiang", "xiao", "xie", "xin",
        "xing", "xiong", "xiu", "xu", "xuan", "xue", "xun", "ya", "yan", "yang", "yao", "ye", "yi",
        "yin", "ying", "yo", "yong", "you", "yu", "yuan", "yue", "yun", "za", "zai", "zan", "zang",
        "zao", "ze", "zei", "zen", "zeng", "zha", "zhai", "zhan", "zhang", "zhao", "zhe", "zhei",
        "zhen", "zheng", "zhi", "zhong", "zhou", "zhu", "zhua", "zhuai", "zhuan", "zhuang", "zhui",
        "zhun", "zhuo", "zi", "zong", "zou", "zu", "zuan", "zui", "zun", "zuo",
    }
)

PURE_CJK_RE = re.compile(r"^[\u4e00-\u9fff]+$")

# 常见单字助词（独用时在现代汉语口语/书面语中读音高度稳定，多字词形式如「目的/了解」由词库多字词覆盖）
SAFE_PARTICLE_READINGS: dict[str, str] = {
    "的": "de",
    "了": "le",
    "着": "zhe",
    "过": "guo",
    "吗": "ma",
    "呢": "ne",
    "吧": "ba",
    "啊": "a",
    "呀": "ya",
    "嘛": "ma",
    "么": "me",
    "们": "men",
    "个": "ge",
    "一": "yi",
    "不": "bu",
    "在": "zai",
    "是": "shi",
    "有": "you",
    "这": "zhe",
    "那": "na",
    "哪": "na",
    "谁": "shei",
    "给": "gei",
    "被": "bei",
    "把": "ba",
    "从": "cong",
    "向": "xiang",
    "对": "dui",
    "和": "he",
    "与": "yu",
    "也": "ye",
    "就": "jiu",
    "都": "dou",
    "很": "hen",
    "会": "hui",
    "要": "yao",
    "能": "neng",
    "去": "qu",
    "来": "lai",
    "到": "dao",
    "里": "li",
    "上": "shang",
    "下": "xia",
    "中": "zhong",
    "大": "da",
    "小": "xiao",
    "多": "duo",
    "少": "shao",
    "好": "hao",
    "看": "kan",
    "说": "shuo",
    "做": "zuo",
    "用": "yong",
    "让": "rang",
    "想": "xiang",
    "可": "ke",
    "为": "wei",
    "只": "zhi",
    "没": "mei",
    "别": "bie",
    "挺": "ting",
    "真": "zhen",
    "太": "tai",
    "最": "zui",
    "更": "geng",
    "再": "zai",
    "又": "you",
    "才": "cai",
    "先": "xian",
    "刚": "gang",
    "已": "yi",
    "将": "jiang",
    "应": "ying",
    "所": "suo",
    "以": "yi",
    "而": "er",
    "但": "dan",
    "却": "que",
    "若": "ruo",
    "如": "ru",
    "因": "yin",
    "于": "yu",
    "之": "zhi",
    "其": "qi",
    "此": "ci",
    "各": "ge",
    "每": "mei",
    "某": "mou",
    "几": "ji",
    "两": "liang",
    "三": "san",
    "四": "si",
    "五": "wu",
    "六": "liu",
    "七": "qi",
    "八": "ba",
    "九": "jiu",
    "十": "shi",
    "百": "bai",
    "千": "qian",
    "万": "wan",
    "亿": "yi",
    "年": "nian",
    "月": "yue",
    "日": "ri",
    "天": "tian",
    "时": "shi",
    "分": "fen",
    "秒": "miao",
    "点": "dian",
    "人": "ren",
    "我": "wo",
    "你": "ni",
    "他": "ta",
    "她": "ta",
    "它": "ta",
    "您": "nin",
}

# 高风险真多音字集合：当作为单字切分（未被多字词覆盖）时，读音极易随上下文变化，必须消歧或人工确认
HIGH_RISK_POLYPHONES: frozenset[str] = frozenset(
    "地得长行还重乐觉发数调差干省难降藏量参弹便切模落率假血粘系校"
    "背奔薄剥泊藏曾查禅颤朝称乘盛臭处传创攒答大待单当倒提调钉都"
    "度恶发坊缝服佛干杆扛告咯格给供勾估骨谷冠观广归龟哈还行号喝"
    "和荷核横哄红候呼划华晃会混豁奇缉几济纪夹假间将降教校角脚解"
    "结禁尽劲卷圈卡看扛壳空恐苦夸会计拉落勒累棱俩量撩了咧裂露陆"
    "绿率埋脉蔓闷蒙眯秘泌模摩抹没哪难宁扭弄疟迫排胖刨炮喷片漂撇"
    "屏泊朴瀑栖期蹊齐奇卡悄翘切亲曲圈雀任塞散丧扫色杀刹煞厦杉删"
    "折舍什甚盛省识石拾似熟数率说数宿遂缩踏台弹汤趟挑条帖通吐屯"
    "拓瓦为尾委蔚吓鲜纤相降巷削校肖邪血熏压哑咽燕要钥叶遗殷应佣"
    "与吁语雨育员约晕载攒脏择扎轧炸粘占颤长涨着爪朝折挣正症只枝"
    "知殖中种重轴属转传幢着综钻"
)


# 易产生跨边界误切或口语/书面异读的多字词（出现时标为需人工复核）
AMBIGUOUS_MULTI_WORDS: frozenset[str] = frozenset(
    {
        "了得", "长尾", "轻薄", "校对", "地道", "便宜", "大意", "干嘛",
        "穿着", "看着", "睡着", "听着", "得去", "得好", "得把", "不得",
        "还得", "长着", "行了", "好了", "成了", "为了", "罢了",
    }
)


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def normalize_syllable(raw: str) -> str:
    s = raw.strip().lower().replace("ü", "v").replace("u:", "v")
    # 兼容 pypinyin 偶发将 lü/nü 写作 lv/nv 或 ue/ve 的边界情况
    if s == "lue":
        s = "lve"
    elif s == "nue":
        s = "nve"
    return s


def _pypinyin_sentence(sentence: str) -> tuple[str, ...] | None:
    if _pypinyin_lazy is None or _PypinyinStyle is None:
        return None
    raw = _pypinyin_lazy(sentence, style=_PypinyinStyle.NORMAL, v_to_u=False)
    if len(raw) != len(sentence):
        return None
    syls = tuple(normalize_syllable(x) for x in raw)
    if not all(s in VALID_SYLLABLES for s in syls):
        return None
    return syls


@dataclass
class AlignResult:
    sentence: str
    ok: bool
    pinyin: str = ""
    syllables: tuple[str, ...] = ()
    segments: tuple[tuple[str, tuple[str, ...]], ...] = ()
    pypinyin_match: bool | None = None
    pypinyin_syllables: tuple[str, ...] | None = None
    ambiguous_positions: list[dict[str, object]] = field(default_factory=list)
    risk_level: str = "low"  # low | med | high
    reject_reason: str | None = None

    @property
    def has_ambiguity(self) -> bool:
        return bool(self.ambiguous_positions)

    def format_segments(self) -> str:
        sep = "'"
        return " | ".join(f"{w}({sep.join(syls)})" for w, syls in self.segments)


class DictPinyinAligner:
    """基于引擎 system_dict.db 的最大对数词频动态规划分词注音器。"""

    def __init__(
        self,
        word_readings: dict[str, list[tuple[tuple[str, ...], int]]],
        vocab_chars: frozenset[str] | None = None,
        max_word_len: int = 10,
    ) -> None:
        self.word_readings = word_readings
        self.vocab_chars = vocab_chars
        self.max_word_len = max_word_len
        self.char_readings: dict[str, list[tuple[str, int]]] = {}
        self.polyphone_chars: set[str] = set()

        for word, entries in word_readings.items():
            if len(word) == 1:
                dedup: dict[str, int] = {}
                for syls, freq in entries:
                    if len(syls) == 1:
                        s = syls[0]
                        if s not in dedup or freq > dedup[s]:
                            dedup[s] = freq
                ordered = sorted(dedup.items(), key=lambda kv: (-kv[1], kv[0]))
                self.char_readings[word] = ordered
                if len(ordered) >= 2:
                    top_freq = max(ordered[0][1], 1)
                    sec_freq = ordered[1][1]
                    if sec_freq >= 500 or (sec_freq >= 100 and sec_freq / top_freq >= 0.05):
                        self.polyphone_chars.add(word)

    @classmethod
    def from_system_dict(
        cls,
        db_path: Path | None = None,
        vocab_path: Path | None = None,
        max_word_len: int = 10,
    ) -> "DictPinyinAligner":
        root = repo_root()
        db = Path(db_path) if db_path is not None else (root / "resources" / "system_dict.db")
        if not db.is_file():
            raise FileNotFoundError(f"系统词库不存在: {db}")

        vocab_chars: frozenset[str] | None = None
        if vocab_path is not None:
            vp = Path(vocab_path)
            if not vp.is_file():
                raise FileNotFoundError(f"词表文件不存在: {vp}")
            obj = json.loads(vp.read_text(encoding="utf-8"))
            tokens = obj.get("tokens", [])
            vocab_chars = frozenset(t for t in tokens if isinstance(t, str) and len(t) == 1)

        word_readings: dict[str, dict[tuple[str, ...], int]] = {}
        con = sqlite3.connect(str(db))
        try:
            cur = con.execute("SELECT pinyin, word, frequency FROM system_dict")
            for raw_py, word, freq in cur:
                if not word or not raw_py:
                    continue
                n = len(word)
                if n > max_word_len or not PURE_CJK_RE.match(word):
                    continue
                parts = tuple(normalize_syllable(p) for p in raw_py.split("'") if p)
                if len(parts) != n:
                    continue
                if not all(p in VALID_SYLLABLES for p in parts):
                    continue
                f = int(freq or 0)
                bucket = word_readings.setdefault(word, {})
                if parts not in bucket or f > bucket[parts]:
                    bucket[parts] = f
        finally:
            con.close()

        sorted_readings: dict[str, list[tuple[tuple[str, ...], int]]] = {
            w: sorted(b.items(), key=lambda kv: (-kv[1], kv[0]))
            for w, b in word_readings.items()
        }
        return cls(sorted_readings, vocab_chars=vocab_chars, max_word_len=max_word_len)

    def _edge_score(self, word: str, freq: int) -> float:
        n = len(word)
        base = math.log(max(freq, 0) + 10.0)
        if n == 1:
            return base - 4.0
        # 倾向优先切分为词库真实多字词，保证多音字尽量由词条消歧
        return base + 2.2 * (n - 1)

    def align(
        self,
        sentence: str,
        *,
        use_pypinyin: bool = True,
        allow_particle_de_override: bool = False,
    ) -> AlignResult:
        s = sentence.strip()
        if not s or not PURE_CJK_RE.match(s):
            return AlignResult(sentence=s, ok=False, risk_level="high", reject_reason="non_hanzi")

        if self.vocab_chars is not None:
            oov = [ch for ch in s if ch not in self.vocab_chars]
            if oov:
                return AlignResult(
                    sentence=s,
                    ok=False,
                    risk_level="high",
                    reject_reason=f"oov_vocab:{''.join(sorted(set(oov)))}",
                )

        n = len(s)
        neg_inf = -1e18
        dp = [neg_inf] * (n + 1)
        back: list[tuple[int, str, tuple[str, ...], list[tuple[tuple[str, ...], int]]] | None] = [
            None
        ] * (n + 1)
        dp[0] = 0.0

        for i in range(n):
            if dp[i] <= neg_inf / 2:
                continue
            max_j = min(n, i + self.max_word_len)
            for j in range(i + 1, max_j + 1):
                w = s[i:j]
                entries = self.word_readings.get(w)
                if not entries:
                    continue
                top_syls, top_freq = entries[0]
                # 单字常用助词强制采用现代高频默认读音（避免词库里极少数异常频次颠倒）
                if len(w) == 1 and w in SAFE_PARTICLE_READINGS:
                    preferred = (SAFE_PARTICLE_READINGS[w],)
                    for syls, freq in entries:
                        if syls == preferred:
                            top_syls, top_freq = syls, freq
                            break
                sc = dp[i] + self._edge_score(w, top_freq)
                if sc > dp[j]:
                    dp[j] = sc
                    back[j] = (i, w, top_syls, entries)

        if dp[n] <= neg_inf / 2 or back[n] is None:
            missing = [ch for ch in s if ch not in self.char_readings]
            return AlignResult(
                sentence=s,
                ok=False,
                risk_level="high",
                reject_reason=f"oov_dict:{''.join(sorted(set(missing)))}",
            )

        raw_segs: list[tuple[int, str, tuple[str, ...], list[tuple[tuple[str, ...], int]]]] = []
        pos = n
        while pos > 0:
            node = back[pos]
            assert node is not None
            prev, w, syls, entries = node
            raw_segs.append((prev, w, syls, entries))
            pos = prev
        raw_segs.reverse()

        py_syls = _pypinyin_sentence(s) if use_pypinyin else None

        final_segs: list[tuple[str, tuple[str, ...]]] = []
        final_syls: list[str] = []
        ambiguous: list[dict[str, object]] = []

        for start, w, syls, entries in raw_segs:
            chosen = syls
            if len(w) >= 2:
                # 多字词本身有多读音或属于易跨界误切词时标出歧义
                if len(entries) >= 2:
                    f1 = max(entries[0][1], 1)
                    f2 = entries[1][1]
                    if f2 >= 100 and (f2 / f1) >= 0.05:
                        ambiguous.append(
                            {
                                "pos": start,
                                "token": w,
                                "kind": "polyphone_word",
                                "dict_reading": "'".join(chosen),
                                "alt_reading": "'".join(entries[1][0]),
                            }
                        )
                elif w in AMBIGUOUS_MULTI_WORDS:
                    ambiguous.append(
                        {
                            "pos": start,
                            "token": w,
                            "kind": "polyphone_word",
                            "dict_reading": "'".join(chosen),
                            "alt_reading": "review_context",
                        }
                    )
            else:
                ch = w
                if allow_particle_de_override and ch in ("地", "得"):
                    chosen = ("de",)
                    ambiguous.append(
                        {
                            "pos": start,
                            "token": ch,
                            "kind": "particle_de_review",
                            "dict_reading": "de",
                            "alt_reading": "di" if ch == "地" else "dei",
                        }
                    )
                elif ch not in SAFE_PARTICLE_READINGS and (
                    ch in self.polyphone_chars or ch in HIGH_RISK_POLYPHONES
                ):
                    alt = ""
                    c_entries = self.char_readings.get(ch, [])
                    if len(c_entries) >= 2:
                        alt = "/".join(r for r, _ in c_entries[:3])
                    ambiguous.append(
                        {
                            "pos": start,
                            "token": ch,
                            "kind": "uncovered_polyphone_char",
                            "dict_reading": chosen[0],
                            "alt_reading": alt,
                        }
                    )

            final_segs.append((w, chosen))
            final_syls.extend(chosen)

        syl_tuple = tuple(final_syls)
        py_match: bool | None = None
        if py_syls is not None:
            py_match = syl_tuple == py_syls
            if not py_match:
                for idx, (d_s, p_s) in enumerate(zip(syl_tuple, py_syls)):
                    if d_s != p_s:
                        # 忽略 pypinyin 在「谁/shei vs shui」「地/得」已做专项标记外的真实分歧
                        ch = s[idx]
                        if ch == "谁" and {d_s, p_s} == {"shei", "shui"}:
                            continue
                        if allow_particle_de_override and ch in ("地", "得") and d_s == "de":
                            continue
                        ambiguous.append(
                            {
                                "pos": idx,
                                "token": ch,
                                "kind": "pypinyin_mismatch",
                                "dict_reading": d_s,
                                "alt_reading": p_s,
                            }
                        )
                # 若仅剩无害差异，则重新判定 py_match
                mismatch_left = any(a["kind"] == "pypinyin_mismatch" for a in ambiguous)
                py_match = not mismatch_left

        # 风险分级：存在跨端分歧或未消歧多音字 → high；仅含 de 助词复核 → med；全净 → low
        kinds = {str(a["kind"]) for a in ambiguous}
        if not kinds:
            risk = "low"
        elif kinds <= {"particle_de_review"}:
            risk = "med"
        else:
            risk = "high"

        return AlignResult(
            sentence=s,
            ok=True,
            pinyin="".join(syl_tuple),
            syllables=syl_tuple,
            segments=tuple(final_segs),
            pypinyin_match=py_match,
            pypinyin_syllables=py_syls,
            ambiguous_positions=ambiguous,
            risk_level=risk,
            reject_reason=None,
        )

    def derive_abbrev(
        self,
        aligned: AlignResult,
        mode: str,
        rng: random.Random | None = None,
    ) -> str | None:
        """按 sentence-blind-500.tsv 的 abbrev_mixed 口径派生混拼或纯声母简拼。

        - mode == "pure_initial": 每字取首字母（如 wmmtdzxx）
        - mode == "mixed": 首词（2-3 字）取声母，其余保留全拼（如 jtwanshangyiqichifan）
        """
        if not aligned.ok or not aligned.syllables:
            return None
        syls = aligned.syllables
        if mode == "pure_initial":
            abbr = "".join(s[0] for s in syls)
            return abbr if len(abbr) >= 4 and abbr != aligned.pinyin else None
        if mode == "mixed":
            if len(syls) < 5:
                return None
            # 优先缩略首多字词（长度 2 或 3），否则缩略前 2 字
            first_len = 2
            if aligned.segments and 2 <= len(aligned.segments[0][0]) <= 3:
                first_len = len(aligned.segments[0][0])
            # 20% 概率缩略第二词（若存在）以增加混拼多样性，但仍以首词为主（对齐 blind-500）
            use_second = rng is not None and rng.random() < 0.2 and len(aligned.segments) >= 2
            if use_second and 2 <= len(aligned.segments[1][0]) <= 3:
                off = len(aligned.segments[0][0])
                seg_len = len(aligned.segments[1][0])
                parts = list(syls[:off]) + [s[0] for s in syls[off : off + seg_len]] + list(syls[off + seg_len :])
            else:
                parts = [s[0] for s in syls[:first_len]] + list(syls[first_len:])
            abbr = "".join(parts)
            return abbr if abbr != aligned.pinyin else None
        raise ValueError(f"未知简拼模式: {mode!r}（仅支持 mixed / pure_initial）")


def verify_tsv_alignment(
    aligner: DictPinyinAligner,
    tsv_path: Path,
    skip_categories: Iterable[str] = ("abbrev_mixed",),
) -> dict[str, object]:
    """用现有 TSV（如 sentence-blind-500.tsv）回归验证注音器与人工拼音的一致性。"""
    skip_set = set(skip_categories)
    total = 0
    exact_match = 0
    high_risk = 0
    mismatches: list[dict[str, object]] = []

    with tsv_path.open("r", encoding="utf-8") as f:
        for raw in f:
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 4:
                continue
            cid, cat, gold_py, sentence = parts[0], parts[1], parts[2], parts[3]
            if cat in skip_set:
                continue
            total += 1
            res = aligner.align(sentence, allow_particle_de_override=(cat == "homophone_de"))
            if res.risk_level == "high":
                high_risk += 1
            if res.ok and res.pinyin == gold_py:
                exact_match += 1
            else:
                mismatches.append(
                    {
                        "case_id": cid,
                        "category": cat,
                        "sentence": sentence,
                        "gold_py": gold_py,
                        "pred_py": res.pinyin,
                        "risk": res.risk_level,
                        "ambiguous": res.ambiguous_positions,
                    }
                )
    clean_total = total - high_risk
    clean_mismatch = sum(1 for m in mismatches if m["risk"] != "high")
    return {
        "total": total,
        "exact_match": exact_match,
        "exact_match_pct": round(exact_match * 100.0 / total, 2) if total else 0.0,
        "high_risk_flagged": high_risk,
        "low_med_risk_total": clean_total,
        "low_med_risk_mismatches": clean_mismatch,
        "low_med_precision_pct": round((clean_total - clean_mismatch) * 100.0 / clean_total, 2)
        if clean_total
        else 0.0,
        "mismatches_sample": mismatches[:25],
    }


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description="引擎系统词库同源注音对齐与校验工具")
    parser.add_argument("--dict-db", type=Path, default=None, help="system_dict.db 路径")
    parser.add_argument("--vocab", type=Path, default=None, help="vocab.json 路径（可选）")
    parser.add_argument("--verify-tsv", type=Path, default=None, help="对照 TSV 校验注音精度")
    parser.add_argument("--text", type=str, default=None, help="单句调试注音")
    args = parser.parse_args()

    aligner = DictPinyinAligner.from_system_dict(db_path=args.dict_db, vocab_path=args.vocab)
    if args.text:
        res = aligner.align(args.text)
        print(
            json.dumps(
                {
                    "sentence": res.sentence,
                    "ok": res.ok,
                    "pinyin": res.pinyin,
                    "segments": res.format_segments(),
                    "pypinyin_match": res.pypinyin_match,
                    "risk_level": res.risk_level,
                    "ambiguous_positions": res.ambiguous_positions,
                    "reject_reason": res.reject_reason,
                },
                ensure_ascii=False,
                indent=2,
            )
        )
        return 0
    if args.verify_tsv:
        rep = verify_tsv_alignment(aligner, args.verify_tsv)
        print(json.dumps(rep, ensure_ascii=False, indent=2))
        return 0
    parser.print_help()
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
