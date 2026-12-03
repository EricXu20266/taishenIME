"""多域语料流式清洗、PII 脱敏、反 SEO 过滤、布隆去重与零泄露去污染工具。"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import html
import json
import re
import sys
import time
import unicodedata
from pathlib import Path
from typing import Any, Callable

sys.path.insert(0, str(Path(__file__).resolve().parent))

import decontaminate


HANZI_ONLY_RE = re.compile(r"[\u4e00-\u9fff]")
HANZI_RUN_RE = re.compile(r"[\u4e00-\u9fff]+")

# 高频基础简体字（正常现代汉语占比通常显著高于垃圾/乱码页）
FREQ20 = frozenset("的一是在不了有和人这中大为上个国我以要他")
# 高频繁体特征字（用于识别繁体页并过滤，避免词表 <unk> 与简繁混杂）
TRAD_CHARS = frozenset(
    "們這個來時說會對沒麼為與學實發現當過經樣點動開關問題東車長門聽話認識應該無論"
)

# 手册 §3.3 隐私脱敏（命中即丢弃该行/轮次）
PII_PATTERNS = (
    re.compile(r"(?<!\d)1[3-9]\d{9}(?!\d)"),
    re.compile(r"(?<!\d)\d{17}[\dXx](?!\d)"),
    re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"),
    re.compile(r"https?://|www\.", re.I),
    re.compile(r"(?<!\d)(?:400|800)-?\d{3,4}-?\d{4}|0\d{2,3}-\d{7,8}"),
)

# C4-zh 黑帽 SEO / 赌博彩票 / 色情 / 黑产关键词
SPAM_KW_RE = re.compile(
    r"时时彩|快三|快3|六合彩|特码|特马|必中|心水论坛|开奖结果|走势图|选五|选5|福彩|体彩|双色球|大乐透|排列三|排列五|"
    r"北京赛车|pk10|pc蛋蛋|幸运飞艇|分分彩|彩票|私彩|黑彩|菠菜|"
    r"赌博|赌船|赌场|博彩|澳门威尼斯|威尼斯人|新葡京|葡京|太阳城|永利|金沙|大三巴|皇冠|bet365|棋牌|捕鱼|老虎机|"
    r"百家乐|牛牛|炸金花|德州扑克|竞猜|买球|滚球|外围|下注|押注|彩金|提现|注册送|首存|开户|代理加盟|娱乐城|国际娱乐|"
    r"线上娱乐|在线娱乐|真人娱乐|现金网|博弈|足彩|篮彩|波胆|赔率|盘口|网投|真钱|返水|出款|入款|充值送|"
    r"大财运|千赢|尊龙|凯时|亚博|亚搏|乐鱼|开云|星空体育|江南体育|爱游戏|华体会|泛亚|雷竞技|万博|必威|利来|ag真人|"
    r"沙巴体育|皇冠体育|公海|赌球|平特|一肖|一码|玄机|挂牌|正版资料|白小姐|曾道人|黄大仙|马会|香港赛马|澳门娱乐|"
    r"一分快三|极速赛车|极速时时彩|幸运28|加拿大28|北京28|云顶国际|必赢|电子游戏|娱乐官网|备用网址|登录官网|"
    r"移动端app|电竞官网|新华都娱乐|永乐国际|金佰利|太阳集团|威斯尼斯|美高梅|银河娱乐|新濠|澳博|凯发|伟德|明升|"
    r"立博|博狗|优德|浩博|盛大国际|大发888|乐天堂|吉祥坊|申博|环亚|九卅|九州娱乐|百利宫|鸿利|天博|半岛体育|"
    r"米乐体育|博鱼|欧宝体育|贝博|站群|外链|金光佛|免费材料|免费资料|网评怎么样|官网入口|登录入口|平台注册|"
    r"娱乐平台|铁算盘|开奖成果|开奖直播|开奖网|开奖记录|开奖查询|开奖号|app下载|亚洲城|bbin|体育投注|体育官网|"
    r"客户端下载|打鱼游戏|手机打鱼|鸿运国际|手机登录|手机版登录|电子游艺|登录地址|最新网址|备用地址|官方入口|"
    r"betway|188bet|bt365|365体育|ag平台|金宝博|真人视讯|试玩网站|威廉希尔|必发365|乐虎pt|吉吉影音|破解版|变态版|"
    r"娱乐(?:客服|客户端|注册|登录|官网|平台|网站|大厅|下载|国际|在线|线路|地址|入口|网址|app)|"
    r"集团娱|唯一官方|唯一官网|大奖唯一|必发|新宝|vwin|新葡\d*|澳门[^\s，。]{0,6}\d{3,}|"
    r"最新网站|官方网址|招彩|六合票|11选5|十一选五|[a-z]{2,}\d{2,}com|平台免费下载|手机版|官网首页|在线投注|官网登录|"
    r"娱乐[a-z0-9]{2,}|"
    r"毛片|色情|成人视频|黄片|av在线|无码|有码|人妻|熟女|少妇|嫩模|援交|约炮|一夜情|小姐上门|全套服务|包夜|楼凤|"
    r"萝莉|伦理片|情色|裸聊|做爱|性爱|床戏|自慰|高潮|喷水|撸管|久久热|一本道|东京热|草榴|成人电影|激情视频|"
    r"国产精品|在线观看免费|免费视频在线|中文字幕无码|偷拍自拍|丝袜美腿|福利视频|啪啪啪|"
    r"代孕|办证|刻章|发票代开|代开发票|窃听器|迷药|春药|枪支|黑客接单|私家侦探|刷单|兼职日结|套现|花呗套现|高炮|网贷口子|下款",
    re.I,
)

URL_HOST_BAD_RE = re.compile(
    r"\.(xyz|top|club|vip|cc|pw|bid|loan|win|bet|casino|icu|buzz|cyou|cfd)\b",
    re.I,
)

BOILERPLATE_LINE_RE = re.compile(
    r"当前位置|首页\s*[>»›\-]|上一篇|下一篇|发布时间|发布日期|发表于|浏览次数|点击量|点击查看|阅读模式|"
    r"显示全部楼层|版权声明|版权所有|Copyright|All rights reserved|责任编辑|文章来源|正文已结束|按alt\+4|"
    r"免责声明|未经允许|禁止转载|扫码关注|微信公众号|联系我们|关于我们|网站地图|备案号|ICP备|"
    r"标签[:：]|TAG[:：]|关键词[:：]|热销系列|厂家直销|相关阅读|推荐阅读|延伸阅读|猜你喜欢",
    re.I,
)

SENTENCE_END_RE = re.compile(r"[。！？]")
TECH_OFFICE_CODE_NOISE_RE = re.compile(
    r"#include\b|public\s+class\b|private\s+static\b|std::|console\.log|System\.out|SELECT\s+\*\s+FROM|"
    r"CREATE\s+TABLE|function\s*\(|def\s+[a-zA-Z_]\w*\s*\(|import\s+[a-zA-Z_][\w.]+|</?(?:div|span|script|style|table|tr|td)\b",
    re.I,
)
TECH_OFFICE_DOMAIN_RE = re.compile(
    r"代码|接口|服务端|客户端|算法|模型|软件|硬件|程序|内存|缓存|磁盘|线程|进程|端口|协议|加密|部署|运维|"
    r"调试|编译|框架|脚本|容器|集群|节点|延迟|吞吐|并发|异步|配置|日志|告警|监控|鉴权|终端|前端|后端|全栈|"
    r"架构|模块|组件|驱动|内核|芯片|算力|显卡|浏览器|数据库|服务器|云计算|人工智能|开源|漏洞|补丁|兼容|插件|"
    r"单测|压测|联调|幂等|熔断|限流|降级|回滚|解耦|复现|复用|转储|堆栈|指针|句柄|索引|校验|剪枝|序列化|闭包|"
    r"微服务|中间件|分布式|负载均衡|消息队列|向量数据库|单元测试|自动化测试|版本控制|安装包|应用程序|"
    r"会议室|开会|例会|同事|领导|老板|客户|项目|方案|合同|报销|发票|预算|绩效|考勤|加班|请假|出差|入职|离职|"
    r"招聘|面试|培训|周报|月报|汇报|评审|排期|需求|交付|上线|售后|客服|采购|财务|法务|人事|行政|部门|团队|"
    r"办公|工位|打印|邮件|邮箱|表格|审批|流程|进度|目标|业绩|调研|签约|沟通|对接|反馈|复盘|通知|确认|"
    r"提交|审核|截止|职场|员工|经理|主管|总监|岗位|薪资|工资|奖金|年终奖|考核|述职|谈判|报价|订单|竞品|餐补|交期|工单"
)
OFFICE_POLITICS_EXCLUDE_RE = re.compile(
    r"党委书记|自治区|省委|市委|县委|政协|人大|中央委员|纪检|公安局|检察院|法院"
)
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
DATE_STRIP_RE = re.compile(r"[\u4e00-\u9fff]")


class BloomDedup:
    """固定字节布隆过滤器（默认 64 MB / 4 哈希），实现低内存近重复行过滤。"""

    def __init__(self, num_bytes: int = 64 * 1024 * 1024, num_hashes: int = 4) -> None:
        if num_bytes < 1024:
            raise ValueError(f"num_bytes 过小: {num_bytes}")
        if not (1 <= num_hashes <= 8):
            raise ValueError(f"num_hashes 必须在 [1, 8]: {num_hashes}")
        self.num_bytes = int(num_bytes)
        self.num_bits = self.num_bytes * 8
        self.num_hashes = int(num_hashes)
        self.bits = bytearray(self.num_bytes)
        self.items_added = 0
        self.duplicates_found = 0

    def _indices(self, text: str) -> list[int]:
        digest = hashlib.blake2b(text.encode("utf-8", errors="ignore"), digest_size=32).digest()
        n_bits = self.num_bits
        idxs: list[int] = []
        for k in range(self.num_hashes):
            off = k * 4
            val = int.from_bytes(digest[off : off + 4], "little")
            # 简单双哈希扩展覆盖任意位数
            if k >= 4:
                val ^= int.from_bytes(digest[(k - 4) * 4 : (k - 4) * 4 + 4], "little") * 0x9E3779B1
            idxs.append(val % n_bits)
        return idxs

    def check_and_add(self, text: str) -> bool:
        """若大概率已存在返回 True，否则置位并返回 False。"""
        bits = self.bits
        idxs = self._indices(text)
        seen = True
        for bit_idx in idxs:
            byte_i = bit_idx >> 3
            mask = 1 << (bit_idx & 7)
            if not (bits[byte_i] & mask):
                seen = False
                bits[byte_i] |= mask
        if seen:
            self.duplicates_found += 1
        else:
            self.items_added += 1
        return seen


def normalize_text(s: str) -> str:
    """解码 HTML 实体，去除 BOM、字面 \\n 转义与不可见控制符，对全角英数执行 NFKC 归一，压缩多余空白。"""
    if not s:
        return ""
    s = html.unescape(s)
    s = s.replace("\ufeff", "").replace("\u200b", "").replace("\u200c", "").replace("\u200d", "").replace("\\n", " ")
    # NFKC 会将全角中文标点（，。！？：；（））转换为半角，因此仅对 ASCII 区间或数字字母做 NFKC，或保留常见中文标点
    out: list[str] = []
    for ch in s:
        code = ord(ch)
        if ch in "\r\n\t":
            out.append(" ")
        elif code < 32 or code == 0x7F:
            continue
        elif (0xFF10 <= code <= 0xFF19) or (0xFF21 <= code <= 0xFF3A) or (0xFF41 <= code <= 0xFF5A) or code == 0x3000:
            out.append(unicodedata.normalize("NFKC", ch))
        else:
            out.append(ch)
    return re.sub(r"[ \t]+", " ", "".join(out)).strip()


def has_pii(s: str) -> bool:
    for pat in PII_PATTERNS:
        if pat.search(s):
            return True
    return False


def count_hanzi(s: str) -> int:
    return sum(1 for ch in s if "\u4e00" <= ch <= "\u9fff")


def trad_share(s: str) -> float:
    if not s:
        return 0.0
    return sum(1 for ch in s if ch in TRAD_CHARS) / len(s)


def freq20_share(s: str) -> float:
    if not s:
        return 0.0
    return sum(1 for ch in s if ch in FREQ20) / len(s)


def _is_c4_prose_doc(text: str) -> bool:
    sample = text[:4000]
    dense = [c for c in sample if not c.isspace()]
    if len(dense) < 64:
        return False
    hanzi = sum(1 for c in dense if "\u4e00" <= c <= "\u9fff")
    if hanzi < 0.55 * len(dense):
        return False
    return any(len(m.group()) >= 10 for m in HANZI_RUN_RE.finditer(sample))


def _is_c4_title_spam(text: str) -> bool:
    for raw in text.splitlines():
        ln = raw.strip()
        if not ln:
            continue
        if "_主页" in ln or "-主页" in ln or ln.count("|") > 3:
            return True
        return False
    return False


def _clean_lccc(
    lccc_gz: Path,
    out_path: Path,
    dec: decontaminate.Decontaminator | None,
    dedup: BloomDedup,
    t0: float,
) -> dict[str, Any]:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    f_sha = decontaminate.sha256_file(lccc_gz)
    f_bytes = lccc_gz.stat().st_size

    stats: dict[str, int] = {
        "dialogs_scanned": 0,
        "dialogs_json_err": 0,
        "turns_scanned": 0,
        "turns_skipped_bad_char": 0,
        "turns_skipped_trad": 0,
        "turns_skipped_spam": 0,
        "turns_skipped_pii": 0,
        "turns_skipped_short": 0,
        "dialogs_skipped_short": 0,
        "lines_removed_6gram": 0,
        "lines_removed_exact": 0,
        "lines_deduped": 0,
        "lines_kept": 0,
        "chars_kept": 0,
    }

    with gzip.open(lccc_gz, "rt", encoding="utf-8", errors="replace") as fin, out_path.open(
        "w", encoding="utf-8", newline="\n"
    ) as fout:
        for line in fin:
            stats["dialogs_scanned"] += 1
            if stats["dialogs_scanned"] % 2_000_000 == 0:
                print(
                    f"[{time.time() - t0:6.1f}s] [lccc] 已扫描 {stats['dialogs_scanned']:,} 对话, "
                    f"保留 {stats['lines_kept']:,} 行 ({stats['chars_kept']:,} 汉字)",
                    flush=True,
                )
            try:
                turns = json.loads(line)
            except json.JSONDecodeError:
                stats["dialogs_json_err"] += 1
                continue
            if not isinstance(turns, list):
                stats["dialogs_json_err"] += 1
                continue

            kept_turns: list[str] = []
            for t in turns:
                stats["turns_scanned"] += 1
                raw_no_space = "".join(str(t).split())
                if "\ufffd" in raw_no_space:
                    stats["turns_skipped_bad_char"] += 1
                    continue
                norm = normalize_text(raw_no_space)
                if not norm:
                    stats["turns_skipped_short"] += 1
                    continue
                if any(ch in TRAD_CHARS for ch in norm):
                    stats["turns_skipped_trad"] += 1
                    continue
                if SPAM_KW_RE.search(norm):
                    stats["turns_skipped_spam"] += 1
                    continue
                if has_pii(norm):
                    stats["turns_skipped_pii"] += 1
                    continue
                if count_hanzi(norm) < 2:
                    stats["turns_skipped_short"] += 1
                    continue
                kept_turns.append(norm)

            if not kept_turns:
                stats["dialogs_skipped_short"] += 1
                continue

            joined = "。".join(kept_turns)
            if count_hanzi(joined) < 4:
                stats["dialogs_skipped_short"] += 1
                continue

            if dec is not None:
                hit = dec.is_contaminated(joined)
                if hit == "6gram":
                    stats["lines_removed_6gram"] += 1
                    continue
                if hit == "exact":
                    stats["lines_removed_exact"] += 1
                    continue

            if dedup.check_and_add(joined):
                stats["lines_deduped"] += 1
                continue

            fout.write(joined + "\n")
            stats["lines_kept"] += 1
            stats["chars_kept"] += count_hanzi(joined)

    out_sha = decontaminate.sha256_file(out_path)
    out_bytes = out_path.stat().st_size
    print(
        f"[{time.time() - t0:6.1f}s] [lccc] 完成: 保留 {stats['lines_kept']:,} 行, "
        f"{stats['chars_kept']:,} 汉字, 去污 {stats['lines_removed_6gram'] + stats['lines_removed_exact']:,}, "
        f"去重 {stats['lines_deduped']:,}",
        flush=True,
    )
    return {
        "domain": "lccc",
        "license": "MIT",
        "share_alike": False,
        "output_file": out_path.name,
        "output_bytes": out_bytes,
        "output_sha256": out_sha,
        "sources": [{"name": lccc_gz.name, "bytes": f_bytes, "sha256": f_sha}],
        "stats": stats,
    }


def collect_c4_shards(c4_inputs: list[Path]) -> list[Path]:
    shards: list[Path] = []
    for p in c4_inputs:
        if p.is_dir():
            shards.extend(sorted(x for x in p.iterdir() if x.is_file() and x.name.startswith("c4-zh") and x.name.endswith(".gz")))
        elif p.is_file():
            shards.append(p)
        else:
            raise FileNotFoundError(f"C4 语料路径不存在: {p}")
    return shards


def _clean_c4(
    c4_inputs: list[Path],
    out_path: Path,
    dec: decontaminate.Decontaminator | None,
    dedup: BloomDedup,
    t0: float,
) -> dict[str, Any]:
    shards = collect_c4_shards(c4_inputs)
    if not shards:
        raise ValueError("未找到任何 C4 分片文件")

    out_path.parent.mkdir(parents=True, exist_ok=True)
    source_records: list[dict[str, Any]] = []
    stats: dict[str, int] = {
        "docs_scanned": 0,
        "docs_json_err": 0,
        "docs_skipped_bad_char_or_url": 0,
        "docs_skipped_not_prose": 0,
        "docs_skipped_trad": 0,
        "docs_skipped_low_freq20": 0,
        "docs_skipped_spam_or_title": 0,
        "docs_skipped_punct_sparse": 0,
        "docs_skipped_too_short_after_clean": 0,
        "lines_removed_6gram": 0,
        "lines_removed_exact": 0,
        "lines_deduped": 0,
        "lines_kept": 0,
        "chars_kept": 0,
    }

    with out_path.open("w", encoding="utf-8", newline="\n") as fout:
        for si, fp in enumerate(shards, start=1):
            f_sha = decontaminate.sha256_file(fp)
            f_bytes = fp.stat().st_size
            source_records.append({"name": fp.name, "bytes": f_bytes, "sha256": f_sha})

            with gzip.open(fp, "rt", encoding="utf-8", errors="replace") as fin:
                for raw_rec in fin:
                    stats["docs_scanned"] += 1
                    try:
                        obj = json.loads(raw_rec)
                    except json.JSONDecodeError:
                        stats["docs_json_err"] += 1
                        continue
                    if not isinstance(obj, dict):
                        stats["docs_json_err"] += 1
                        continue
                    text = obj.get("text", "")
                    url = obj.get("url", "")
                    if not text or "\ufffd" in text or URL_HOST_BAD_RE.search(url):
                        stats["docs_skipped_bad_char_or_url"] += 1
                        continue
                    if not _is_c4_prose_doc(text):
                        stats["docs_skipped_not_prose"] += 1
                        continue
                    sample = text[:4000]
                    if trad_share(sample) > 0.03:
                        stats["docs_skipped_trad"] += 1
                        continue
                    if freq20_share(sample) < 0.08:
                        stats["docs_skipped_low_freq20"] += 1
                        continue
                    if SPAM_KW_RE.search(text) or _is_c4_title_spam(text):
                        stats["docs_skipped_spam_or_title"] += 1
                        continue
                    doc_hanzi = count_hanzi(text)
                    punct_cnt = len(SENTENCE_END_RE.findall(text))
                    if punct_cnt < 1 or punct_cnt * 400 < doc_hanzi:
                        stats["docs_skipped_punct_sparse"] += 1
                        continue

                    raw_lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
                    if len(raw_lines) > 1:
                        # C4 首行几乎总是网页 <title>，丢弃以消除站群标题 SEO 注入；并顺带跳过紧跟的重复标题
                        first_ln = raw_lines[0]
                        raw_lines = raw_lines[1:]
                        if raw_lines and raw_lines[0] == first_ln:
                            raw_lines = raw_lines[1:]

                    clean_lines: list[str] = []
                    doc_clean_chars = 0
                    for raw_ln in raw_lines:
                        ln = normalize_text(raw_ln)
                        if len(ln) < 15 or "_" in ln:
                            continue
                        if not SENTENCE_END_RE.search(ln):
                            continue
                        if BOILERPLATE_LINE_RE.search(ln):
                            continue
                        if ln.count("|") >= 3 or ln.count(">") >= 3:
                            continue
                        if has_pii(ln) or SPAM_KW_RE.search(ln):
                            continue
                        ln_dense = [c for c in ln if not c.isspace()]
                        if not ln_dense:
                            continue
                        ln_ch = sum(1 for c in ln_dense if "\u4e00" <= c <= "\u9fff")
                        if ln_ch < 10 or ln_ch < 0.55 * len(ln_dense):
                            continue
                        if trad_share(ln) > 0.02:
                            continue
                        if ln_ch >= 40 and freq20_share(ln) < 0.06:
                            continue
                        if dec is not None:
                            hit = dec.is_contaminated(ln)
                            if hit == "6gram":
                                stats["lines_removed_6gram"] += 1
                                continue
                            if hit == "exact":
                                stats["lines_removed_exact"] += 1
                                continue
                        if dedup.check_and_add(ln):
                            stats["lines_deduped"] += 1
                            continue
                        clean_lines.append(ln)
                        doc_clean_chars += ln_ch

                    if doc_clean_chars < 40 or not clean_lines:
                        stats["docs_skipped_too_short_after_clean"] += 1
                        continue

                    for ln in clean_lines:
                        fout.write(ln + "\n")
                        stats["lines_kept"] += 1
                    stats["chars_kept"] += doc_clean_chars

            if si % 5 == 0 or si == len(shards):
                print(
                    f"[{time.time() - t0:6.1f}s] [c4] [{si}/{len(shards)}] "
                    f"扫描 {stats['docs_scanned']:,} 文档 → 保留 {stats['lines_kept']:,} 行 ({stats['chars_kept']:,} 汉字)",
                    flush=True,
                )

    out_sha = decontaminate.sha256_file(out_path)
    out_bytes = out_path.stat().st_size
    print(
        f"[{time.time() - t0:6.1f}s] [c4] 完成: 保留 {stats['lines_kept']:,} 行, "
        f"{stats['chars_kept']:,} 汉字, 去污 {stats['lines_removed_6gram'] + stats['lines_removed_exact']:,}, "
        f"去重 {stats['lines_deduped']:,}",
        flush=True,
    )
    return {
        "domain": "c4",
        "license": "ODC-BY",
        "share_alike": False,
        "output_file": out_path.name,
        "output_bytes": out_bytes,
        "output_sha256": out_sha,
        "sources": source_records,
        "stats": stats,
    }


def _collect_wiki_named(inputs: list[Path]) -> list[tuple[Path, str]]:
    """收集 wiki/社区文件并剥离上层绝对目录，只保留目录名/文件名。"""
    named: list[tuple[Path, str]] = []
    for p in inputs:
        if p.is_dir():
            for fp in sorted(x for x in p.iterdir() if x.is_file() and x.suffix == ".txt"):
                named.append((fp, f"{p.name}/{fp.name}"))
        elif p.is_file():
            named.append((p, p.name))
        else:
            raise FileNotFoundError(f"Wiki 语料路径不存在: {p}")
    return named


def _clean_wiki(
    wiki_inputs: list[Path],
    out_path: Path,
    dec: decontaminate.Decontaminator | None,
    dedup: BloomDedup,
    t0: float,
) -> dict[str, Any]:
    named_files = _collect_wiki_named(wiki_inputs)
    if not named_files:
        raise ValueError("未找到任何 Wiki 语料文件")

    out_path.parent.mkdir(parents=True, exist_ok=True)
    source_records: list[dict[str, Any]] = []
    stats: dict[str, int] = {
        "lines_scanned": 0,
        "lines_skipped_junk": 0,
        "lines_skipped_date_stub": 0,
        "lines_skipped_trad": 0,
        "lines_skipped_pii": 0,
        "lines_skipped_short": 0,
        "lines_removed_6gram": 0,
        "lines_removed_exact": 0,
        "lines_deduped": 0,
        "lines_kept": 0,
        "chars_kept": 0,
    }

    with out_path.open("w", encoding="utf-8", newline="\n") as fout:
        for fi, (fp, rel_name) in enumerate(named_files, start=1):
            f_sha = decontaminate.sha256_file(fp)
            f_bytes = fp.stat().st_size
            source_records.append({"name": rel_name, "bytes": f_bytes, "sha256": f_sha})

            with fp.open("r", encoding="utf-8", errors="ignore") as fin:
                for raw_ln in fin:
                    stats["lines_scanned"] += 1
                    ln = normalize_text(raw_ln)
                    if not ln:
                        stats["lines_skipped_short"] += 1
                        continue
                    if any(kw in ln for kw in WIKI_JUNK_KEYWORDS):
                        stats["lines_skipped_junk"] += 1
                        continue
                    # 去除 年/月/日 残片后有效汉字 < 6 则视为剥离数字后留下的孤立日期噪声行
                    hanzi_chars = DATE_STRIP_RE.findall(ln)
                    non_date_cnt = sum(1 for ch in hanzi_chars if ch not in ("年", "月", "日"))
                    if non_date_cnt < 6:
                        stats["lines_skipped_date_stub"] += 1
                        continue
                    if trad_share(ln) > 0.03:
                        stats["lines_skipped_trad"] += 1
                        continue
                    if has_pii(ln):
                        stats["lines_skipped_pii"] += 1
                        continue

                    if dec is not None:
                        hit = dec.is_contaminated(ln)
                        if hit == "6gram":
                            stats["lines_removed_6gram"] += 1
                            continue
                        if hit == "exact":
                            stats["lines_removed_exact"] += 1
                            continue

                    if dedup.check_and_add(ln):
                        stats["lines_deduped"] += 1
                        continue

                    fout.write(ln + "\n")
                    stats["lines_kept"] += 1
                    stats["chars_kept"] += len(hanzi_chars)

            print(
                f"[{time.time() - t0:6.1f}s] [wiki] [{fi}/{len(named_files)}] {rel_name}: "
                f"保留 {stats['lines_kept']:,} 行 ({stats['chars_kept']:,} 汉字)",
                flush=True,
            )

    out_sha = decontaminate.sha256_file(out_path)
    out_bytes = out_path.stat().st_size
    return {
        "domain": "wiki",
        "license": "CC-BY-SA-4.0",
        "share_alike": True,
        "output_file": out_path.name,
        "output_bytes": out_bytes,
        "output_sha256": out_sha,
        "sources": source_records,
        "stats": stats,
    }


def _iter_clean_prose_chunks(text: str, max_chunk_chars: int = 320) -> list[str]:
    """将技术/办公长文拆分为适合语言模型统计的自然中文段落块。"""
    chunks: list[str] = []
    for raw_ln in text.splitlines():
        ln = normalize_text(raw_ln)
        if not ln:
            continue
        if len(ln) <= max_chunk_chars:
            chunks.append(ln)
            continue
        # 按句末标点切分超长单行，保留句子完整性
        buf = ""
        for part in re.split(r"(?<=[。！？；])", ln):
            p = part.strip()
            if not p:
                continue
            if len(buf) + len(p) <= max_chunk_chars:
                buf += p
            else:
                if buf:
                    chunks.append(buf)
                buf = p
        if buf:
            chunks.append(buf)
    return chunks


def _clean_industry_tech(
    tech_inputs: list[Path],
    out_path: Path,
    dec: decontaminate.Decontaminator | None,
    dedup: BloomDedup,
    t0: float,
    max_chars: int = 0,
) -> dict[str, Any]:
    """清洗 Apache-2.0 技术/编程行业语料（如 BAAI/IndustryCorpus_programming & computer .jsonl.gz）。"""
    files: list[Path] = []
    for p in tech_inputs:
        if p.is_dir():
            files.extend(sorted(x for x in p.iterdir() if x.is_file() and x.name.endswith((".jsonl.gz", ".jsonl"))))
        elif p.is_file():
            files.append(p)
        else:
            raise FileNotFoundError(f"技术语料路径不存在: {p}")
    if not files:
        raise ValueError("未找到任何技术语料 .jsonl(.gz) 文件")

    out_path.parent.mkdir(parents=True, exist_ok=True)
    source_records: list[dict[str, Any]] = []
    stats: dict[str, int] = {
        "docs_scanned": 0,
        "docs_json_err": 0,
        "docs_skipped_meta": 0,
        "docs_skipped_trad_or_spam": 0,
        "docs_skipped_not_prose": 0,
        "docs_skipped_too_short_after_clean": 0,
        "lines_removed_6gram": 0,
        "lines_removed_exact": 0,
        "lines_deduped": 0,
        "lines_kept": 0,
        "chars_kept": 0,
    }

    stop_early = False
    with out_path.open("w", encoding="utf-8", newline="\n") as fout:
        for fi, fp in enumerate(files, start=1):
            if stop_early:
                break
            f_sha = decontaminate.sha256_file(fp)
            f_bytes = fp.stat().st_size
            source_records.append({"name": fp.name, "bytes": f_bytes, "sha256": f_sha})

            opener = gzip.open if fp.name.endswith(".gz") else open
            with opener(fp, "rt", encoding="utf-8", errors="replace") as fin:
                for raw_rec in fin:
                    if max_chars > 0 and stats["chars_kept"] >= max_chars:
                        stop_early = True
                        break
                    stats["docs_scanned"] += 1
                    try:
                        obj = json.loads(raw_rec)
                    except json.JSONDecodeError:
                        stats["docs_json_err"] += 1
                        continue
                    if not isinstance(obj, dict):
                        stats["docs_json_err"] += 1
                        continue
                    # 利用 IndustryCorpus 内置质量标签过滤低质/代码堆砌/非中文页
                    lang = obj.get("lang")
                    if lang is not None and str(lang).lower() != "zh":
                        stats["docs_skipped_meta"] += 1
                        continue
                    if float(obj.get("lang_score", 1.0) or 1.0) < 0.75:
                        stats["docs_skipped_meta"] += 1
                        continue
                    if float(obj.get("flagged_words_ratio", 0.0) or 0.0) > 0.01:
                        stats["docs_skipped_meta"] += 1
                        continue
                    if float(obj.get("char_rep_ratio", 0.0) or 0.0) > 0.35:
                        stats["docs_skipped_meta"] += 1
                        continue
                    if float(obj.get("word_rep_ratio", 0.0) or 0.0) > 0.35:
                        stats["docs_skipped_meta"] += 1
                        continue
                    # 注意：Python/IndustryCorpus 的 alnum_ratio 将汉字计入 isalnum()，过低(<0.50)才是符号/乱码堆砌
                    if obj.get("alnum_ratio") is not None and float(obj.get("alnum_ratio")) < 0.50:
                        stats["docs_skipped_meta"] += 1
                        continue
                    if obj.get("perplexity") is not None and float(obj.get("perplexity")) > 2500.0:
                        stats["docs_skipped_meta"] += 1
                        continue

                    text = str(obj.get("text") or obj.get("content") or "")
                    if not text or "\ufffd" in text:
                        stats["docs_skipped_trad_or_spam"] += 1
                        continue
                    sample = text[:4000]
                    if trad_share(sample) > 0.03 or SPAM_KW_RE.search(sample) or any(kw in sample for kw in WIKI_JUNK_KEYWORDS):
                        stats["docs_skipped_trad_or_spam"] += 1
                        continue
                    if freq20_share(sample) < 0.055:
                        stats["docs_skipped_not_prose"] += 1
                        continue
                    if not any(len(m.group()) >= 8 for m in HANZI_RUN_RE.finditer(sample)):
                        stats["docs_skipped_not_prose"] += 1
                        continue

                    clean_lines: list[str] = []
                    doc_clean_chars = 0
                    for ln in _iter_clean_prose_chunks(text):
                        if len(ln) < 12:
                            continue
                        if BOILERPLATE_LINE_RE.search(ln) or TECH_OFFICE_CODE_NOISE_RE.search(ln):
                            continue
                        if any(kw in ln for kw in WIKI_JUNK_KEYWORDS):
                            continue
                        if ln.count("{") + ln.count("}") + ln.count(";") >= 4 or ln.count("|") >= 3:
                            continue
                        if has_pii(ln) or SPAM_KW_RE.search(ln):
                            continue
                        ln_dense = [c for c in ln if not c.isspace()]
                        if not ln_dense:
                            continue
                        ln_ch = sum(1 for c in ln_dense if "\u4e00" <= c <= "\u9fff")
                        if ln_ch < 10 or ln_ch < 0.50 * len(ln_dense):
                            continue
                        if trad_share(ln) > 0.02:
                            continue
                        if ln_ch >= 40 and freq20_share(ln) < 0.055:
                            continue
                        if dec is not None:
                            hit = dec.is_contaminated(ln)
                            if hit == "6gram":
                                stats["lines_removed_6gram"] += 1
                                continue
                            if hit == "exact":
                                stats["lines_removed_exact"] += 1
                                continue
                        if dedup.check_and_add(ln):
                            stats["lines_deduped"] += 1
                            continue
                        clean_lines.append(ln)
                        doc_clean_chars += ln_ch

                    if doc_clean_chars < 30 or not clean_lines:
                        stats["docs_skipped_too_short_after_clean"] += 1
                        continue

                    for ln in clean_lines:
                        fout.write(ln + "\n")
                        stats["lines_kept"] += 1
                    stats["chars_kept"] += doc_clean_chars

                    if stats["docs_scanned"] % 50_000 == 0:
                        print(
                            f"[{time.time() - t0:6.1f}s] [tech_industry] [{fi}/{len(files)}] "
                            f"扫描 {stats['docs_scanned']:,} 文档 → 保留 {stats['lines_kept']:,} 行 ({stats['chars_kept']:,} 汉字)",
                            flush=True,
                        )

            print(
                f"[{time.time() - t0:6.1f}s] [tech_industry] 完成文件 [{fi}/{len(files)}] {fp.name}: "
                f"累计 {stats['lines_kept']:,} 行 ({stats['chars_kept']:,} 汉字)",
                flush=True,
            )

    out_sha = decontaminate.sha256_file(out_path)
    out_bytes = out_path.stat().st_size
    return {
        "domain": "tech_industry",
        "license": "Apache-2.0",
        "share_alike": False,
        "output_file": out_path.name,
        "output_bytes": out_bytes,
        "output_sha256": out_sha,
        "sources": source_records,
        "stats": stats,
    }


def _clean_c4_office(
    c4_inputs: list[Path],
    out_path: Path,
    dec: decontaminate.Decontaminator | None,
    dedup: BloomDedup,
    t0: float,
    min_domain_hits: int = 2,
) -> dict[str, Any]:
    """从未训练 C4-zh 分片中定向提取干净的技术/办公散文（ODC-BY）。"""
    shards = collect_c4_shards(c4_inputs)
    if not shards:
        raise ValueError("未找到任何 C4-office 分片文件")

    out_path.parent.mkdir(parents=True, exist_ok=True)
    source_records: list[dict[str, Any]] = []
    stats: dict[str, int] = {
        "docs_scanned": 0,
        "docs_json_err": 0,
        "docs_skipped_not_domain": 0,
        "docs_skipped_bad_char_or_url": 0,
        "docs_skipped_not_prose": 0,
        "docs_skipped_trad": 0,
        "docs_skipped_low_freq20": 0,
        "docs_skipped_spam_or_title": 0,
        "docs_skipped_punct_sparse": 0,
        "docs_skipped_too_short_after_clean": 0,
        "lines_removed_6gram": 0,
        "lines_removed_exact": 0,
        "lines_deduped": 0,
        "lines_kept": 0,
        "chars_kept": 0,
    }

    with out_path.open("w", encoding="utf-8", newline="\n") as fout:
        for si, fp in enumerate(shards, start=1):
            f_sha = decontaminate.sha256_file(fp)
            f_bytes = fp.stat().st_size
            source_records.append({"name": fp.name, "bytes": f_bytes, "sha256": f_sha})

            with gzip.open(fp, "rt", encoding="utf-8", errors="replace") as fin:
                for raw_rec in fin:
                    stats["docs_scanned"] += 1
                    try:
                        obj = json.loads(raw_rec)
                    except json.JSONDecodeError:
                        stats["docs_json_err"] += 1
                        continue
                    if not isinstance(obj, dict):
                        stats["docs_json_err"] += 1
                        continue
                    text = obj.get("text", "")
                    url = obj.get("url", "")
                    if not text or "\ufffd" in text or URL_HOST_BAD_RE.search(url):
                        stats["docs_skipped_bad_char_or_url"] += 1
                        continue
                    if OFFICE_POLITICS_EXCLUDE_RE.search(text[:2000]):
                        stats["docs_skipped_not_domain"] += 1
                        continue
                    domain_hits = len(set(TECH_OFFICE_DOMAIN_RE.findall(text[:4000])))
                    if domain_hits < min_domain_hits:
                        stats["docs_skipped_not_domain"] += 1
                        continue
                    if not _is_c4_prose_doc(text):
                        stats["docs_skipped_not_prose"] += 1
                        continue
                    sample = text[:4000]
                    if trad_share(sample) > 0.03:
                        stats["docs_skipped_trad"] += 1
                        continue
                    if freq20_share(sample) < 0.08:
                        stats["docs_skipped_low_freq20"] += 1
                        continue
                    if SPAM_KW_RE.search(text) or _is_c4_title_spam(text):
                        stats["docs_skipped_spam_or_title"] += 1
                        continue
                    doc_hanzi = count_hanzi(text)
                    punct_cnt = len(SENTENCE_END_RE.findall(text))
                    if punct_cnt < 1 or punct_cnt * 400 < doc_hanzi:
                        stats["docs_skipped_punct_sparse"] += 1
                        continue

                    raw_lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
                    if len(raw_lines) > 1:
                        first_ln = raw_lines[0]
                        raw_lines = raw_lines[1:]
                        if raw_lines and raw_lines[0] == first_ln:
                            raw_lines = raw_lines[1:]

                    clean_lines: list[str] = []
                    doc_clean_chars = 0
                    for raw_ln in raw_lines:
                        ln = normalize_text(raw_ln)
                        if len(ln) < 15 or "_" in ln:
                            continue
                        if not SENTENCE_END_RE.search(ln):
                            continue
                        if BOILERPLATE_LINE_RE.search(ln) or TECH_OFFICE_CODE_NOISE_RE.search(ln):
                            continue
                        if ln.count("|") >= 3 or ln.count(">") >= 3:
                            continue
                        if has_pii(ln) or SPAM_KW_RE.search(ln):
                            continue
                        ln_dense = [c for c in ln if not c.isspace()]
                        if not ln_dense:
                            continue
                        ln_ch = sum(1 for c in ln_dense if "\u4e00" <= c <= "\u9fff")
                        if ln_ch < 10 or ln_ch < 0.55 * len(ln_dense):
                            continue
                        if trad_share(ln) > 0.02:
                            continue
                        if ln_ch >= 40 and freq20_share(ln) < 0.06:
                            continue
                        if dec is not None:
                            hit = dec.is_contaminated(ln)
                            if hit == "6gram":
                                stats["lines_removed_6gram"] += 1
                                continue
                            if hit == "exact":
                                stats["lines_removed_exact"] += 1
                                continue
                        if dedup.check_and_add(ln):
                            stats["lines_deduped"] += 1
                            continue
                        clean_lines.append(ln)
                        doc_clean_chars += ln_ch

                    if doc_clean_chars < 40 or not clean_lines:
                        stats["docs_skipped_too_short_after_clean"] += 1
                        continue

                    for ln in clean_lines:
                        fout.write(ln + "\n")
                        stats["lines_kept"] += 1
                    stats["chars_kept"] += doc_clean_chars

            print(
                f"[{time.time() - t0:6.1f}s] [office_c4] [{si}/{len(shards)}] {fp.name}: "
                f"保留 {stats['lines_kept']:,} 行 ({stats['chars_kept']:,} 汉字)",
                flush=True,
            )

    out_sha = decontaminate.sha256_file(out_path)
    out_bytes = out_path.stat().st_size
    return {
        "domain": "office_c4",
        "license": "ODC-BY",
        "share_alike": False,
        "output_file": out_path.name,
        "output_bytes": out_bytes,
        "output_sha256": out_sha,
        "sources": source_records,
        "stats": stats,
    }


def run_clean(
    out_dir: Path,
    lccc_path: Path | None = None,
    c4_inputs: list[Path] | None = None,
    wiki_inputs: list[Path] | None = None,
    industry_tech_inputs: list[Path] | None = None,
    c4_office_inputs: list[Path] | None = None,
    industry_max_chars: int = 0,
    blacklist_sources: list[Path] | None = None,
    use_decontam: bool = True,
    bloom_bytes: int = 64 * 1024 * 1024,
    merge_manifest: bool = False,
) -> dict[str, Any]:
    t0 = time.time()
    out_dir.mkdir(parents=True, exist_ok=True)

    dec: decontaminate.Decontaminator | None = None
    if use_decontam:
        if blacklist_sources:
            dec = decontaminate.Decontaminator()
            for p in blacklist_sources:
                p = Path(p)
                dec.source_files.append(p.name)
                texts = (
                    decontaminate.extract_exam_texts(p)
                    if "exam" in p.name.lower()
                    else decontaminate.extract_blind_texts(p)
                )
                for txt in texts:
                    dec.add_text(txt)
        else:
            dec = decontaminate.Decontaminator.default()

    dedup = BloomDedup(num_bytes=bloom_bytes, num_hashes=4)
    domains: list[dict[str, Any]] = []

    if lccc_path is not None:
        domains.append(_clean_lccc(lccc_path, out_dir / "lccc.txt", dec, dedup, t0))
    if c4_inputs:
        domains.append(_clean_c4(c4_inputs, out_dir / "c4.txt", dec, dedup, t0))
    if wiki_inputs:
        domains.append(_clean_wiki(wiki_inputs, out_dir / "wiki.txt", dec, dedup, t0))
    if industry_tech_inputs:
        domains.append(
            _clean_industry_tech(
                industry_tech_inputs,
                out_dir / "tech_industry.txt",
                dec,
                dedup,
                t0,
                max_chars=industry_max_chars,
            )
        )
    if c4_office_inputs:
        domains.append(_clean_c4_office(c4_office_inputs, out_dir / "office_c4.txt", dec, dedup, t0))

    if not domains:
        raise ValueError("必须至少指定一个语料源（--lccc / --c4 / --wiki / --industry-tech / --c4-office）")

    manifest_path = out_dir / "clean_manifest.json"
    merged_domains = domains
    if merge_manifest and manifest_path.is_file():
        old_manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        new_by_name = {d["domain"]: d for d in domains}
        kept_old = [d for d in old_manifest.get("domains", []) if d.get("domain") not in new_by_name]
        merged_domains = kept_old + domains

    manifest = {
        "schema_version": 1,
        "elapsed_s": round(time.time() - t0, 2),
        "use_decontam": use_decontam,
        "blacklist_sixgrams": len(dec.sixgrams) if dec else 0,
        "blacklist_short_exact": len(dec.short_exact) if dec else 0,
        "bloom_dedup": {
            "num_bytes": dedup.num_bytes,
            "num_hashes": dedup.num_hashes,
            "items_added": dedup.items_added,
            "duplicates_found": dedup.duplicates_found,
        },
        "domains": merged_domains,
    }
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return manifest


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="多域语料流式清洗、PII脱敏、反SEO与去污染流水线")
    parser.add_argument("--out-dir", type=Path, required=True, help="清洗后按域落盘输出目录")
    parser.add_argument("--lccc", type=Path, default=None, help="lccc_large.jsonl.gz 路径")
    parser.add_argument("--c4", nargs="*", type=Path, default=None, help="C4 分片目录或 .json.gz 文件列表")
    parser.add_argument("--wiki", nargs="*", type=Path, default=None, help="Wiki 文本目录或文件列表（物理隔离输出）")
    parser.add_argument(
        "--industry-tech",
        nargs="*",
        type=Path,
        default=None,
        help="Apache-2.0 技术/编程行业 .jsonl(.gz) 文件或目录列表",
    )
    parser.add_argument(
        "--c4-office",
        nargs="*",
        type=Path,
        default=None,
        help="未训练 C4-zh 分片列表（定向提取技术/办公散文，ODC-BY）",
    )
    parser.add_argument(
        "--industry-max-chars",
        type=int,
        default=0,
        help="tech_industry 最大保留汉字数上限（0=不限）",
    )
    parser.add_argument("--blacklist-sources", nargs="*", type=Path, default=None, help="自定义去污染黑名单 TSV")
    parser.add_argument("--no-decontam", action="store_true", help="禁用去污染（仅测试用途）")
    parser.add_argument("--bloom-mb", type=int, default=64, help="布隆去重内存 MB（默认 64）")
    parser.add_argument("--merge-manifest", action="store_true", help="合并既有 clean_manifest.json 中未重跑的域")
    args = parser.parse_args()

    manifest = run_clean(
        out_dir=args.out_dir,
        lccc_path=args.lccc,
        c4_inputs=args.c4,
        wiki_inputs=args.wiki,
        industry_tech_inputs=args.industry_tech,
        c4_office_inputs=args.c4_office,
        industry_max_chars=args.industry_max_chars,
        blacklist_sources=args.blacklist_sources,
        use_decontam=not args.no_decontam,
        bloom_bytes=max(1, args.bloom_mb) * 1024 * 1024,
        merge_manifest=args.merge_manifest,
    )
    print(f"清洗完成 -> {args.out_dir / 'clean_manifest.json'} (总耗时 {manifest['elapsed_s']}s)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
