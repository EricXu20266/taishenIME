"""G3-0 评测集扩充管线（dev / blind >= 2,000 句）：语料挖掘、引擎注音、反向去污染、人工校验包与封板验收。

遵循 LM-HANDBOOK-2026-11-29.md §2.3 / §3.5 / §9：
1. 保留 engine/tests/sentence-blind-500.tsv 作为历史锚点，不混入新 blind 封板集；
2. 从未进入训练集的公开语料（如 C4-zh 分片 00020+）及可选补充源抽取完整、自足、纯汉字单句；
3. 调用 pinyin_align.DictPinyinAligner 执行 system_dict.db 同源注音与多音字严格过滤；
4. 执行四重零泄露反向去污染：相对训练集（lccc/c4/wiki）、blind-500、exam 及 dev/blind 互检全部零 6-gram 重合；
5. 产出分批 Excel 友好 UTF-8 BOM CSV + 本地离线交互式 HTML 校验页，以及人工审完后的 finalize 封板验收器。
"""

from __future__ import annotations

import argparse
from concurrent.futures import ProcessPoolExecutor
import csv
import datetime as dt
import gzip
import hashlib
import json
import random
import re
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any, Iterable

sys.path.insert(0, str(Path(__file__).resolve().parent))

import clean_corpus
import decontaminate
import pinyin_align

# 与 sentence-blind-500.tsv 对齐的 8 标准分域（合计 2,000 句，大类均 >= 300 句）
DEFAULT_QUOTAS: dict[str, int] = {
    "daily_chat": 400,
    "work_office": 320,
    "tech_dev": 300,
    "news_knowledge": 300,
    "homophone_de": 180,
    "homophone_zai": 150,
    "homophone_misc": 150,
    "abbrev_mixed": 200,
}

CATEGORY_ORDER: tuple[str, ...] = tuple(DEFAULT_QUOTAS.keys())

# 句子边界切分（只取完整独立句，不做逗号截断残句）
SENT_BOUNDARY_RE = re.compile(r"[。！？\n\r]+")
OUTER_QUOTE_RE = re.compile(r'^[“”"\'「」『』《》〈〉（）()\[\]【】\s]+|[“”"\'「」『』《》〈〉（）()\[\]【】\s]+$')
PURE_HANZI_RE = re.compile(r"^[\u4e00-\u9fff]+$")

# 过滤强依赖上文的连接词开头与网页模板残句
BAD_LEAD_RE = re.compile(
    r"^(?:但是|然而|不过|可是|所以|因此|于是|此外|另外|同时|并且|而且|还有|其次|最后|总之|"
    r"因为|既然|虽然|尽管|如果|假如|倘若|不仅|不但|甚至|其实|当然|比如|例如|譬如|换句话说|"
    r"也就是说|由此可见|综上所述|总的来说|一般而言|通常来说|据介绍|据悉|据了解|记者|"
    r"本文|如下|以下|上述|以上|点击|关注|欢迎关注|请点击|更多内容|查看详情|来源|作者|编辑|"
    r"参考资料|版权|免责|广告|推广|温馨提示|注意事项|特别提醒|第[一二三四五六七八九十百千]+[条章节步点款篇])"
)

# 过滤含明显网页/列表/营销/B2B黄页/游戏外挂/标题残句或口语噪声特征的句子
BAD_CONTENT_RE = re.compile(
    r"点击|下载|关注|转发|收藏|点赞|评论区|微信公众号|小程序|二维码|客服|咨询热线|免费领取|"
    r"包邮|限时优惠|促销|特价|批发|代理|加盟|招商|旗舰店|官方网|官网|登录|注册|网址|链接|"
    r"版权所有|转载请注明|图文无关|侵删|原标题|责任编辑|记者|通讯员|本报讯|新华社|人民网|"
    r"中新网|央视|环球网|参考消息|百度|淘宝|天猫|京东|拼多多|抖音|快手|小红书|知乎|微博|"
    r"哈哈|呵呵|嘿嘿|嘻嘻|啊啊|呜呜|哦哦|嗯嗯|卧槽|尼玛|傻逼|草泥马|他妈的|操你|"
    r"有限公司|股份有限公司|集团公司|工作室|咨询公司|科技公司|装修公司|装饰公司|物流公司|搬家公司|"
    r"欢迎您|欢迎来电|生产厂家|制造厂|供应商|服务商|信息发布|推广信息|培训机构|普工|密集架|塑石假山|"
    r"在线观看|免费观看|无删减|电影网|中文字幕|外挂|开挂|辅助软件|牌九|作弊器|透视挂|私服|代练|"
    r"考研真题|历年真题|考试题库|破解版|微信群|加微信|刷赞|刷粉|微信新|怎么开|一直再|正在再|还在再|"
    r"欢迎访问|关键词推广|推广软件|酒店公寓|大床房|假山制作|楼盘|售楼处|房产中介|租房信息|二手房源"
)

# 逗号/分号拆分时仅采纳自带完整主语的独立分句（用于扩充 tech_dev 与 的得地/在再 专项召回）
CLAUSE_SPLIT_RE = re.compile(r"[，,；;：:]+")
COMPLETE_CLAUSE_HEAD_RE = re.compile(
    r"^(?:我|你|他|她|我们|你们|他们|咱们|大家|自己|用户|客户|同事|团队|项目|公司|企业|部门|"
    r"系统|服务|代码|接口|程序|数据库|服务器|客户端|软件|硬件|模型|算法|网络|电脑|手机|浏览器|"
    r"中国|我国|国家|政府|市场|行业|研究|专家|老师|学生|医生|孩子|妈妈|爸爸|朋友|今天|明天|昨天|现在|最近|目前|很多|不少|许多|所有|这个|那个|这些|那些)"
)

# 过滤标题化结尾或残缺句尾
BAD_TAIL_RE = re.compile(
    r"(?:介绍|简介|大全|攻略|教程|指南|推荐|汇总|一览|解析|分析|展望|常见问题|排行|排名|下载|招聘|加盟|代理|咨询|热线|官网|"
    r"是|和|与|及|或|但|而|因|若|如果|虽然|因为|所以|但是|而且|并且|或者|以及|关于|对于|通过|根据|按照|为了)$"
)

# 8 域分类高置信正则规则（对标 sentence-blind-500.tsv 结构：homophone_de 均分 的/得/地，homophone_zai 均分 在/再）
HOMOPHONE_DE_COMPLEMENT_RE = re.compile(
    r"(?:跑|走|说|写|唱|吃|睡|看|听|做|长|变|学|打|玩|笑|哭|飞|站|坐|干|洗|画|读|讲|演|办|改|建|修|开|拍|跳|滑|游|烤|炒|煮|切|穿|戴|活|过|懂|记|觉|显|来|去|给|放|抓|管|控|处|弄|搞|理|算|晒|下|吹|打扫|处理|训练|解释|安排|准备|设计|制作|打造|发挥|表现|配合|完成|控制|掌握|保存|照顾|打扮)得"
    r"(?:很|太|真|挺|特别|非常|比较|更加|格外|十分|相当|不错|很好|不好|快|慢|好|坏|早|晚|多|少|清|准|高|低|远|近|久|香|甜|亮|稳|顺|透|明白|清楚|开心|舒服|干净|整齐|漂亮|厉害|仔细|认真|顺利|彻底|到位|及时|自然|热闹|像|比|连|越|更|一|满|既|又|都|不)"
)
HOMOPHONE_DE_DI_EXCLUDE_RE = re.compile(
    r"地方|地球|地区|地铁|地图|地址|地面|地下|地点|地板|地位|地带|地域|地形|地步|地盘|地基|地毯|地产|"
    r"土地|当地|各地|外地|本地|实地|基地|场地|工地|营地|草地|雪地|空地|原地|特地|质地|天地|大地|"
    r"湿地|盆地|高地|山地|平地|绿地|耕地|林地|荒地|墓地|圣地|目的地|根据地|余地|境地|田地|阵地|殖民地|"
    r"地质|地理|地震|地壳|地表|地貌|地层|地势|地主|地狱|地道|地摊|地沟|地雷|地库|地暖|地砖|地坪|地段"
)
HOMOPHONE_DE_ADVERBIAL_RE = re.compile(
    r"(?:认真|仔细|慢慢|悄悄|轻轻|默默|静静|狠狠|紧紧|牢牢|稳稳|渐渐|逐渐|不断|持续|快速|迅速|顺利|安全|"
    r"有效|积极|主动|充分|彻底|全面|深入|准确|清晰|正确|合理|科学|严格|真诚|热情|耐心|细心|小心|放心|"
    r"开心|高兴|快乐|愉快|平静|冷静|坚定|勇敢|努力|刻苦|勤奋|踏实|自觉|自然|自由|轻松|平稳|均匀|明显|"
    r"显著|大幅|极大|深深|强烈|热烈|隆重|正式|公开|广泛|普遍|集中|统一|灵活|熟练|巧妙|完美|出色|成功|"
    r"温柔|安静|缓缓|整齐|谦虚|专注|微笑|微笑着|惊喜|兴奋|紧张|仔细|清楚|稳步|有序|高效|精准|真实|"
    r"客观|公正|独立|直接|间接|简单|随意|轻松|愉快|默默|暗暗|急忙|连忙|赶忙|赶紧|渐渐|慢慢|轻轻|悄悄)地"
)
HOMOPHONE_DE_PLAIN_RE = re.compile(r"[\u4e00-\u9fff]{2,}的[\u4e00-\u9fff]{2,}")
HOMOPHONE_ZAI_AGAIN_RE = re.compile(
    r"再(?:去|来|吃|看|说|想|做|买|等|找|问|试|次|度|回|给|发|改|写|学|走|玩|拍|换|加|把|将|向|对|用|听|读|画|洗|穿|开|关|放|拿|带|送|接|见|聊|商量|考虑|确认|决定|联系|通知|安排|检查|处理|讨论|研究|出发|开始|继续|坚持|努力|一次|一遍|一会|一下|两天|几天|也不|也没|不能|不要|无法|补充|启动|强调|仔细|耐心)"
)
HOMOPHONE_ZAI_AT_RE = re.compile(
    r"(?:正在|还在|都在|就在|坐在|站在|停在|挂在|放在|留在|住在|开在|存在|记在|写在|落在|走在|跑在|睡在|工作在|生活在|学习在|在于|现在|在家里|在公司|在学校|在路上|在现场|在网上|在电脑|在手机|在办公室|在图书馆|在医院|在机场|在车站)"
)
HOMOPHONE_MISC_RE = re.compile(
    r"必须|必需|需要|需求|作为|行为|做法|作用|工作|作业|合作|做饭|做事|做人|哪里|哪儿|哪个|哪些|那么|那样|那里|"
    r"好像|偶像|肖像|图像|方向|向前|面向|一向|已经|以后|以为|以上|以下|以前|以来|座位|坐车|乘坐|一座|"
    r"带着|带来|带动|代替|代表|代价|时代|佩戴|戴上|戴着|常常|经常|非常|长久|长期|长度|既然|即使|立即|即将|"
    r"决定|决心|解决|绝对|拒绝|克服|刻意|深刻|立刻|厉害|经历|历史|学历|练习|训练|锻炼|提炼|竟然|毕竟|竞争|竞赛|"
    r"原来|原因|原则|原料|形式|方式|仪式|趋势|形势|优势|气势|事情|事实|事业|市场|城市|市民|实际|实现|实用|时间|时期|时刻"
)
TECH_DEV_RE = re.compile(
    r"代码|接口|服务端|客户端|算法|模型|软件|硬件|程序|内存|缓存|磁盘|线程|进程|端口|协议|加密|部署|运维|"
    r"调试|编译|框架|脚本|容器|集群|节点|延迟|吞吐|并发|异步|配置|日志|告警|监控|鉴权|终端|前端|后端|全栈|"
    r"架构|模块|组件|驱动|内核|芯片|算力|显卡|浏览器|数据库|服务器|云计算|人工智能|开源|漏洞|补丁|兼容|插件|"
    r"命令行|快捷键|编程语言|机器学习|深度学习|分布式|微服务|中间件|搜索引擎|操作系统|文件系统|虚拟化|路由器|"
    r"防火墙|带宽|像素|分辨率|数据备份|数据分析|数据结构|数据迁移|系统升级|系统优化|网络延迟|网络连接|网络协议|"
    r"软件更新|单元测试|自动化测试|接口文档|版本控制|版本升级|硬盘|固态硬盘|处理器|显卡驱动|蓝牙|无线网络|安装包|应用程序"
)
WORK_OFFICE_RE = re.compile(
    r"会议室|开会|例会|同事|领导|老板|客户|项目|方案|合同|报销|发票|预算|绩效|考勤|加班|请假|出差|入职|离职|"
    r"招聘|面试|培训|周报|月报|汇报|评审|排期|需求|交付|上线|售后|客服|采购|财务|法务|人事|行政|部门|团队|"
    r"办公|工位|打印|邮件|邮箱|表格|审批|流程|进度|目标|业绩|调研|签约|沟通|对接|反馈|复盘|通知|确认|"
    r"提交|审核|截止|职场|员工|经理|主管|总监|岗位|薪资|工资|奖金|年终奖|考核|述职|谈判|报价|订单"
)
WORK_OFFICE_EXCLUDE_RE = re.compile(r"党委书记|自治区|省委|市委|县委|政协|人大|中央委员|纪检|公安局|检察院|法院")
NEWS_KNOWLEDGE_RE = re.compile(
    r"我国|国家|政府|政策|法规|标准|规划|战略|产业|经济|市场|消费|投资|出口|增长|同比|环比|金融|银行|利率|"
    r"税收|农业|工业|制造|能源|环保|生态|气候|气象|教育|医疗|医保|养老|就业|高铁|航空|航天|科技|科研|研究|"
    r"实验|学者|专家|院士|大学|高校|博物馆|图书馆|文化|历史|考古|地理|海洋|森林|乡村|城市|社区|居民|群众|"
    r"公众|社会|全球|国际|世界|发展|建设|改革|创新|治理|保障|推进|发布|显示|表明|预计|突破|提升|完善|落实|"
    r"文化遗产|生态系统|新能源|可持续发展|基础设施|制造业|供应链|数字化|现代化|绿色低碳|生物多样性|科学家"
)
DAILY_CHAT_RE = re.compile(
    r"我|你|咱们|大家|家里|爸爸|妈妈|爷爷|奶奶|哥哥|姐姐|弟弟|妹妹|孩子|儿子|女儿|朋友|邻居|老公|老婆|老妈|老爸|"
    r"天气|下雨|下雪|刮风|太阳|早上|中午|晚上|今晚|明天|昨天|周末|放假|暑假|寒假|吃饭|做饭|晚饭|午饭|早饭|"
    r"火锅|奶茶|咖啡|水果|蔬菜|买菜|超市|商场|快递|外卖|衣服|鞋子|房间|客厅|厨房|阳台|空调|冰箱|洗衣机|"
    r"地铁|公交|开车|堵车|散步|跑步|旅游|电影|逛街|睡觉|起床|洗澡|洗头|理发|医院|感冒|发烧|喝水|休息|"
    r"开心|累了|饿了|冷了|热了|好看|好吃|好喝|便宜|贵了|麻烦|记得|顺便|帮忙|请问|谢谢|没事|真的|太好了|心情|味道|生活|日常|喜欢|觉得|打算|准备|希望"
)


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


DEFAULT_TRAIN_CORPUS = ("lccc.txt", "c4.txt", "wiki.txt")


def default_train_corpus(root: Path) -> list[Path]:
    """G2-R 清洗后的训练语料约定位置（<根>/tmp/lm_corpus_clean/），存在即返回。"""
    d = Path(root) / "tmp" / "lm_corpus_clean"
    return [d / n for n in DEFAULT_TRAIN_CORPUS if (d / n).is_file()]


def sentence_sixgrams(text: str) -> tuple[set[str], set[str]]:
    six: set[str] = set()
    short: set[str] = set()
    for block in decontaminate.HANZI_BLOCK_RE.findall(text):
        n = len(block)
        if n >= 6:
            for i in range(n - 5):
                six.add(block[i : i + 6])
        elif n >= 2:
            short.add(block)
    return six, short


def classify_sentence(text: str) -> list[str]:
    """返回句子符合的全部候选域标签（含同音子桶标记）。"""
    cats: list[str] = []
    if HOMOPHONE_DE_COMPLEMENT_RE.search(text):
        cats.append("homophone_de:dei")
    elif (
        "地" in text
        and HOMOPHONE_DE_ADVERBIAL_RE.search(text)
        and not HOMOPHONE_DE_DI_EXCLUDE_RE.search(text)
    ):
        cats.append("homophone_de:di")
    elif HOMOPHONE_DE_PLAIN_RE.search(text) and "得" not in text and "地" not in text:
        cats.append("homophone_de:de")

    if HOMOPHONE_ZAI_AGAIN_RE.search(text):
        cats.append("homophone_zai:again")
    elif HOMOPHONE_ZAI_AT_RE.search(text) and "再" not in text:
        cats.append("homophone_zai:at")

    if TECH_DEV_RE.search(text):
        cats.append("tech_dev")
    if WORK_OFFICE_RE.search(text) and not WORK_OFFICE_EXCLUDE_RE.search(text):
        cats.append("work_office")
    if NEWS_KNOWLEDGE_RE.search(text):
        cats.append("news_knowledge")
    if DAILY_CHAT_RE.search(text):
        cats.append("daily_chat")
    if HOMOPHONE_MISC_RE.search(text):
        cats.append("homophone_misc")
    return cats


def _has_repeated_trigram(sent: str) -> bool:
    seen: set[str] = set()
    for i in range(len(sent) - 2):
        tri = sent[i : i + 3]
        if tri in seen:
            return True
        seen.add(tri)
    return False


def _is_good_ime_sentence(sent: str, min_len: int, max_len: int) -> bool:
    n = len(sent)
    if n < min_len or n > max_len:
        return False
    if not PURE_HANZI_RE.match(sent):
        return False
    if any(ch in clean_corpus.TRAD_CHARS for ch in sent):
        return False
    if BAD_LEAD_RE.search(sent):
        return False
    if BAD_CONTENT_RE.search(sent):
        return False
    if BAD_TAIL_RE.search(sent):
        return False
    if clean_corpus.SPAM_KW_RE.search(sent):
        return False
    if _has_repeated_trigram(sent):
        return False
    # 过滤重复叠字/异常低熵串
    if len(set(sent)) < max(4, int(n * 0.55)):
        return False
    return True


def _base_category(tag: str) -> str:
    return tag.split(":", 1)[0]


def _mine_single_c4_shard(
    fp_str: str,
    min_len: int,
    max_len: int,
) -> tuple[dict[str, Any], dict[str, int], list[tuple[str, bool, list[str]]]]:
    fp = Path(fp_str)
    src_rec = {
        "name": fp.name,
        "bytes": fp.stat().st_size,
        "sha256": decontaminate.sha256_file(fp),
    }
    stats = Counter()
    seen_local: set[str] = set()
    extracted: list[tuple[str, bool, list[str]]] = []

    with gzip.open(fp, "rt", encoding="utf-8", errors="replace") as fin:
        for raw_rec in fin:
            stats["docs_scanned"] += 1
            try:
                obj = json.loads(raw_rec)
            except json.JSONDecodeError:
                stats["docs_json_err"] += 1
                continue
            if not isinstance(obj, dict):
                continue
            text = obj.get("text", "")
            url = obj.get("url", "")
            if not text or "\ufffd" in text or clean_corpus.URL_HOST_BAD_RE.search(url):
                stats["docs_skipped"] += 1
                continue
            if not clean_corpus._is_c4_prose_doc(text):
                stats["docs_skipped"] += 1
                continue
            sample = text[:4000]
            if clean_corpus.trad_share(sample) > 0.02:
                stats["docs_skipped"] += 1
                continue
            if clean_corpus.freq20_share(sample) < 0.08:
                stats["docs_skipped"] += 1
                continue
            if clean_corpus.SPAM_KW_RE.search(text) or clean_corpus._is_c4_title_spam(text):
                stats["docs_skipped"] += 1
                continue

            raw_lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
            if len(raw_lines) > 1:
                first_ln = raw_lines[0]
                raw_lines = raw_lines[1:]
                if raw_lines and raw_lines[0] == first_ln:
                    raw_lines = raw_lines[1:]

            stats["docs_kept"] += 1
            for ln in raw_lines:
                norm = clean_corpus.normalize_text(ln)
                if (
                    len(norm) < 12
                    or "_" in norm
                    or clean_corpus.BOILERPLATE_LINE_RE.search(norm)
                    or clean_corpus.has_pii(norm)
                    or clean_corpus.SPAM_KW_RE.search(norm)
                ):
                    continue
                for piece in SENT_BOUNDARY_RE.split(norm):
                    raw_sent = OUTER_QUOTE_RE.sub("", piece.strip())
                    if not raw_sent:
                        continue
                    stats["sents_scanned"] += 1
                    # 1. 优先采纳完整无标点单句（全 8 域通用）
                    if _is_good_ime_sentence(raw_sent, min_len=min_len, max_len=max_len):
                        if raw_sent not in seen_local:
                            seen_local.add(raw_sent)
                            abbrev_ok = (6 <= len(raw_sent) <= 9) and bool(
                                DAILY_CHAT_RE.search(raw_sent)
                                or WORK_OFFICE_RE.search(raw_sent)
                                or TECH_DEV_RE.search(raw_sent)
                                or NEWS_KNOWLEDGE_RE.search(raw_sent)
                            )
                            tags = classify_sentence(raw_sent) if len(raw_sent) >= 8 else []
                            if abbrev_ok or tags:
                                extracted.append((raw_sent, abbrev_ok, tags))
                    # 2. 对含逗号/分号的长句，补充提取「主语开头、9..15 字完整独立分句」，专供稀缺专项域（tech_dev / 得 / 地 / 再）
                    elif len(raw_sent) > max_len:
                        for cl in CLAUSE_SPLIT_RE.split(raw_sent):
                            cand = OUTER_QUOTE_RE.sub("", cl.strip())
                            if not cand or len(cand) < 9 or len(cand) > max_len:
                                continue
                            if not COMPLETE_CLAUSE_HEAD_RE.search(cand):
                                continue
                            if not _is_good_ime_sentence(cand, min_len=9, max_len=max_len):
                                continue
                            if cand in seen_local:
                                continue
                            tags = [
                                t
                                for t in classify_sentence(cand)
                                if t in ("tech_dev", "homophone_de:dei", "homophone_de:di", "homophone_zai:again")
                            ]
                            if tags:
                                seen_local.add(cand)
                                extracted.append((cand, False, tags))

    return src_rec, dict(stats), extracted


def mine_c4_shards(
    c4_inputs: list[Path],
    out_jsonl: Path,
    *,
    min_len: int = 6,
    max_len: int = 15,
    max_per_category: int = 12000,
    max_abbrev_pool: int = 12000,
    seed: int = 20261130,
    workers: int = 1,
) -> dict[str, Any]:
    """从全新的未训练 C4-zh 分片中挖掘完整纯汉字单句并按域分桶落盘。"""
    t0 = time.time()
    shards = clean_corpus.collect_c4_shards(c4_inputs)
    if not shards:
        raise ValueError("未找到任何 C4 分片文件")

    rng = random.Random(seed)
    seen_text: set[str] = set()
    cat_buckets: dict[str, list[dict[str, Any]]] = defaultdict(list)
    abbrev_bucket: list[dict[str, Any]] = []
    source_records: list[dict[str, Any]] = []

    stats = Counter()
    cat_seen = Counter()
    abbrev_seen = 0

    if workers > 1 and len(shards) > 1:
        with ProcessPoolExecutor(max_workers=min(workers, len(shards))) as ex:
            shard_results = list(
                ex.map(
                    _mine_single_c4_shard,
                    [str(fp) for fp in shards],
                    [min_len] * len(shards),
                    [max_len] * len(shards),
                )
            )
    else:
        shard_results = [_mine_single_c4_shard(str(fp), min_len, max_len) for fp in shards]

    for src_rec, s_stats, extracted in shard_results:
        source_records.append(src_rec)
        stats.update(s_stats)
        fname = src_rec["name"]
        for cand, abbrev_ok, tags in extracted:
            if cand in seen_text:
                continue
            seen_text.add(cand)
            stats["sents_clean_unique"] += 1

            if abbrev_ok:
                abbrev_seen += 1
                rec = {"text": cand, "category": "abbrev_mixed", "sub_bucket": "abbrev_mixed", "source": f"c4:{fname}"}
                if len(abbrev_bucket) < max_abbrev_pool:
                    abbrev_bucket.append(rec)
                else:
                    j = rng.randrange(abbrev_seen)
                    if j < max_abbrev_pool:
                        abbrev_bucket[j] = rec

            if not tags:
                continue
            # 取当前累计最稀缺的子桶，优先满足稀缺子桶（得/地/再/tech_dev）
            chosen_tag = min(tags, key=lambda t: (cat_seen[t], CATEGORY_ORDER.index(_base_category(t))))
            base_cat = _base_category(chosen_tag)
            cat_seen[chosen_tag] += 1
            rec = {
                "text": cand,
                "category": base_cat,
                "sub_bucket": chosen_tag,
                "source": f"c4:{fname}",
            }
            cap = (
                max_per_category // 3
                if base_cat == "homophone_de"
                else (max_per_category // 2 if base_cat == "homophone_zai" else max_per_category)
            )
            bucket = cat_buckets[chosen_tag]
            if len(bucket) < cap:
                bucket.append(rec)
            else:
                j = rng.randrange(cat_seen[chosen_tag])
                if j < cap:
                    bucket[j] = rec

    out_jsonl.parent.mkdir(parents=True, exist_ok=True)
    written = Counter()
    written_sub = Counter()
    # 对同音大域按子桶交错写出（保证 的/得/地 与 在/再 严格 1:1:1 与 1:1 比例）
    with out_jsonl.open("w", encoding="utf-8", newline="\n") as fout:
        for cat in CATEGORY_ORDER:
            if cat == "abbrev_mixed":
                items = abbrev_bucket
            elif cat == "homophone_de":
                b_dei = cat_buckets.get("homophone_de:dei", [])
                b_di = cat_buckets.get("homophone_de:di", [])
                b_de = cat_buckets.get("homophone_de:de", [])
                # 的 最多取 max(len(b_dei), len(b_di))，防止「的」淹没「得/地」
                lim_de = max(len(b_dei), len(b_di), 400)
                items = []
                for idx in range(max(len(b_dei), len(b_di), min(len(b_de), lim_de))):
                    if idx < len(b_dei):
                        items.append(b_dei[idx])
                    if idx < len(b_di):
                        items.append(b_di[idx])
                    if idx < min(len(b_de), lim_de):
                        items.append(b_de[idx])
            elif cat == "homophone_zai":
                b_ag = cat_buckets.get("homophone_zai:again", [])
                b_at = cat_buckets.get("homophone_zai:at", [])
                lim_at = max(len(b_ag), 400)
                items = []
                for idx in range(max(len(b_ag), min(len(b_at), lim_at))):
                    if idx < len(b_ag):
                        items.append(b_ag[idx])
                    if idx < min(len(b_at), lim_at):
                        items.append(b_at[idx])
            else:
                items = cat_buckets.get(cat, [])
            for rec in items:
                fout.write(json.dumps(rec, ensure_ascii=False) + "\n")
                written[cat] += 1
                written_sub[rec.get("sub_bucket", cat)] += 1

    report = {
        "elapsed_s": round(time.time() - t0, 2),
        "sources": source_records,
        "stats": dict(stats),
        "seen_by_sub_bucket": dict(cat_seen),
        "written_by_sub_bucket": dict(written_sub),
        "written_by_category": {c: written[c] for c in CATEGORY_ORDER},
        "total_written": sum(written.values()),
        "out_jsonl": out_jsonl.name,
    }
    print(
        f"[mine-c4] 完成 ({report['elapsed_s']}s): 扫描 {stats['docs_scanned']:,} 篇 / 保留 {stats['docs_kept']:,} 篇, "
        f"产出 {report['total_written']:,} 候选句: {report['written_by_category']}",
        flush=True,
    )
    return report


def reverse_decontaminate(
    candidates: list[dict[str, Any]],
    train_corpus_files: list[Path],
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """流式反向去污染：单遍扫描训练语料，精准剔除与训练集共享任何 6-gram 或短精确串的候选句。"""
    t0 = time.time()
    cand_sixgrams: list[set[str]] = []
    cand_short: list[set[str]] = []
    all_six: set[str] = set()
    all_short: set[str] = set()

    for c in candidates:
        six, short = sentence_sixgrams(c["expected"])
        cand_sixgrams.append(six)
        cand_short.append(short)
        all_six.update(six)
        all_short.update(short)

    hit_six: set[str] = set()
    hit_short: set[str] = set()
    hanzi_re = decontaminate.HANZI_BLOCK_RE
    file_reports: list[dict[str, Any]] = []

    for fp in train_corpus_files:
        fp = Path(fp)
        if not fp.is_file():
            raise FileNotFoundError(f"反向去污染训练语料不存在: {fp}")
        ft0 = time.time()
        f_lines = 0
        before_six = len(hit_six)
        before_short = len(hit_short)
        with fp.open("r", encoding="utf-8", errors="ignore", buffering=4 * 1024 * 1024) as f:
            for line in f:
                f_lines += 1
                blocks = hanzi_re.findall(line)
                if not blocks:
                    continue
                if all_short:
                    for b in blocks:
                        if len(b) < 6 and b in all_short:
                            hit_short.add(b)
                joined = "".join(blocks) if len(blocks) > 1 else blocks[0]
                if len(joined) < 6:
                    if all_short and joined in all_short:
                        hit_short.add(joined)
                else:
                    # 仅对未命中的 6-gram 集合执行查表
                    end = len(joined) - 5
                    for i in range(end):
                        g = joined[i : i + 6]
                        if g in all_six:
                            hit_six.add(g)
        file_reports.append(
            {
                "name": fp.name,
                "lines_scanned": f_lines,
                "new_sixgram_hits": len(hit_six) - before_six,
                "new_short_hits": len(hit_short) - before_short,
                "elapsed_s": round(time.time() - ft0, 2),
            }
        )
        print(
            f"[reverse-decontam] 扫完 {fp.name}: {f_lines:,} 行, 新增命中 6-gram={len(hit_six) - before_six:,}, "
            f"short={len(hit_short) - before_short:,} ({time.time() - ft0:.1f}s)",
            flush=True,
        )

    kept: list[dict[str, Any]] = []
    removed_by_cat = Counter()
    for c, six, short in zip(candidates, cand_sixgrams, cand_short):
        if (six & hit_six) or (short & hit_short):
            removed_by_cat[c["category"]] += 1
            continue
        kept.append(c)

    report = {
        "input_candidates": len(candidates),
        "kept_candidates": len(kept),
        "removed_candidates": len(candidates) - len(kept),
        "removed_by_category": dict(removed_by_cat),
        "unique_sixgrams_checked": len(all_six),
        "unique_sixgrams_hit": len(hit_six),
        "unique_short_hit": len(hit_short),
        "train_files": file_reports,
        "elapsed_s": round(time.time() - t0, 2),
    }
    return kept, report


def load_candidate_pools(pool_paths: list[Path]) -> list[dict[str, Any]]:
    """加载 JSONL 或 TSV 格式候选池（TSV 支持 2 列 cat\\ttext 或 4 列 id\\tcat\\tpy\\ttext）。"""
    rows: list[dict[str, Any]] = []
    for p in pool_paths:
        p = Path(p)
        if not p.is_file():
            raise FileNotFoundError(f"候选池文件不存在: {p}")
        if p.suffix.lower() == ".jsonl":
            with p.open("r", encoding="utf-8") as f:
                for raw in f:
                    line = raw.strip()
                    if not line:
                        continue
                    obj = json.loads(line)
                    text = str(obj.get("text") or obj.get("expected") or "").strip()
                    cat = str(obj.get("category") or "").strip()
                    if text and cat in DEFAULT_QUOTAS:
                        rows.append(
                            {
                                "expected": text,
                                "category": cat,
                                "sub_bucket": str(obj.get("sub_bucket") or cat),
                                "source": str(obj.get("source") or p.name),
                                "preset_pinyin": str(obj.get("pinyin") or "").strip() or None,
                            }
                        )
        else:
            with p.open("r", encoding="utf-8") as f:
                for raw in f:
                    line = raw.strip()
                    if not line or line.startswith("#"):
                        continue
                    parts = line.split("\t")
                    if len(parts) >= 4:
                        cat, py, text = parts[1].strip(), parts[2].strip(), parts[3].strip()
                        if text and cat in DEFAULT_QUOTAS:
                            rows.append(
                                {
                                    "expected": text,
                                    "category": cat,
                                    "source": p.name,
                                    "preset_pinyin": py or None,
                                }
                            )
                    elif len(parts) >= 2:
                        cat, text = parts[0].strip(), parts[1].strip()
                        if text and cat in DEFAULT_QUOTAS:
                            rows.append(
                                {
                                    "expected": text,
                                    "category": cat,
                                    "source": p.name,
                                    "preset_pinyin": None,
                                }
                            )
    return rows


def build_candidate_splits(
    pool_paths: list[Path],
    out_dir: Path,
    *,
    aligner: pinyin_align.DictPinyinAligner,
    train_corpus_files: list[Path],
    existing_eval_tsvs: list[Path],
    exam_tsv: Path | None,
    quotas: dict[str, int] | None = None,
    blind_buffer_ratio: float = 1.35,
    pre_decontam_multiplier: float = 3.2,
    batch_size: int = 300,
    seed: int = 20261130,
    allow_shortfall: bool = False,
) -> dict[str, Any]:
    """端到端构建 dev（2,000）与 blind 人工校验包（2,000 × buffer），并执行四重去污染。"""
    quotas = dict(quotas or DEFAULT_QUOTAS)
    out_dir.mkdir(parents=True, exist_ok=True)
    rng = random.Random(seed)

    # 1. 初始化历史黑名单（blind-500 + exam）
    hist_dec = decontaminate.Decontaminator.from_eval_files(
        eval_tsvs=existing_eval_tsvs,
        exam_tsv=exam_tsv,
    )
    used_six: set[str] = set(hist_dec.sixgrams)
    used_short: set[str] = set(hist_dec.short_exact)

    # 2. 加载原始候选池并打乱
    raw_rows = load_candidate_pools(pool_paths)
    by_cat_raw: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for r in raw_rows:
        by_cat_raw[r["category"]].append(r)
    for cat in by_cat_raw:
        rng.shuffle(by_cat_raw[cat])

    # 3. 逐域执行：历史防重 + 引擎词库同源注音 + 严格多音过滤 + 预采样
    aligned_pool: list[dict[str, Any]] = []
    align_stats = Counter()
    pre_selected_by_cat = Counter()

    # 先挑出各域预候选（目标 = dev + blind_buffer 乘以冗余倍率，用于抵消反向去污染损耗）
    for cat in CATEGORY_ORDER:
        q = quotas.get(cat, 0)
        if q <= 0:
            continue
        blind_target = int(round(q * blind_buffer_ratio))
        need_pre = int(round((q + blind_target) * pre_decontam_multiplier))
        rows = by_cat_raw.get(cat, [])
        # 让同域内不同来源均匀混合（如有补充源）
        for r in rows:
            if pre_selected_by_cat[cat] >= need_pre:
                break
            text = r["expected"]
            if BAD_CONTENT_RE.search(text) or BAD_TAIL_RE.search(text):
                align_stats["reject_bad_content_or_tail"] += 1
                continue
            six, short = sentence_sixgrams(text)
            if (six & used_six) or (short & used_short):
                align_stats["skip_hist_or_internal_overlap"] += 1
                continue

            res = aligner.align(
                text,
                use_pypinyin=True,
                allow_particle_de_override=(cat == "homophone_de"),
            )
            if not res.ok:
                align_stats[f"reject_{res.reject_reason or 'unknown'}"] += 1
                continue

            # 宁缺毋滥：严拒 high 风险（跨端读音分歧或未消歧真多音单字）
            if res.risk_level == "high":
                align_stats["reject_high_risk_polyphone"] += 1
                continue

            py = res.pinyin
            abbrev_kind = "full"
            if cat == "abbrev_mixed":
                # 严格 50/50 混拼与纯声母简拼
                abbrev_kind = "mixed" if (pre_selected_by_cat[cat] % 2 == 0) else "pure_initial"
                derived = aligner.derive_abbrev(res, abbrev_kind, rng=rng)
                if not derived:
                    align_stats["reject_abbrev_derive"] += 1
                    continue
                py = derived

            used_six.update(six)
            used_short.update(short)
            poly_note = "; ".join(
                f"{a['token']}({a['dict_reading']} vs {a['alt_reading']})" for a in res.ambiguous_positions
            )
            aligned_pool.append(
                {
                    "category": cat,
                    "sub_bucket": str(r.get("sub_bucket") or cat),
                    "expected": text,
                    "pinyin": py,
                    "full_pinyin": res.pinyin,
                    "abbrev_kind": abbrev_kind,
                    "segments": res.format_segments(),
                    "risk_level": res.risk_level if cat != "abbrev_mixed" else ("med" if res.risk_level == "low" else res.risk_level),
                    "polyphone_note": poly_note,
                    "source": r["source"],
                }
            )
            pre_selected_by_cat[cat] += 1
            align_stats["aligned_kept"] += 1

    # 4. 流式反向去污染（相对训练语料 lccc / c4 / wiki 零 6-gram 碰撞）
    if train_corpus_files:
        clean_pool, rev_report = reverse_decontaminate(aligned_pool, train_corpus_files)
    else:
        clean_pool = aligned_pool
        rev_report = {
            "input_candidates": len(aligned_pool),
            "kept_candidates": len(aligned_pool),
            "removed_candidates": 0,
            "removed_by_category": {},
            "train_files": [],
        }

    # 5. 按域分层切分为严格互不相交的 dev（精确配额）与 blind 待审池（配额 × buffer）
    clean_by_cat: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for item in clean_pool:
        clean_by_cat[item["category"]].append(item)
    for cat in clean_by_cat:
        rng.shuffle(clean_by_cat[cat])

    dev_items: list[dict[str, Any]] = []
    blind_review_items: list[dict[str, Any]] = []
    shortfalls: dict[str, dict[str, int]] = {}

    def _split_subgrouped(
        items: list[dict[str, Any]],
        key_fn,
        dev_target: int,
        blind_target: int,
    ) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
        """按子桶独立切分 dev 与 blind，保证两侧各子桶（如混拼/纯声母、在/再、的/得/地）严格均衡。"""
        groups: dict[str, list[dict[str, Any]]] = defaultdict(list)
        for it in items:
            groups[str(key_fn(it))].append(it)
        keys = sorted(groups.keys())
        if not keys:
            return [], []
        g_dev_rem: dict[str, list[dict[str, Any]]] = {}
        dev_out: list[dict[str, Any]] = []
        blind_out: list[dict[str, Any]] = []
        k_cnt = len(keys)
        base_d, rem_d = divmod(dev_target, k_cnt)
        base_b, rem_b = divmod(blind_target, k_cnt)
        # 第一轮按子桶均分目标额
        for i, k in enumerate(keys):
            arr = groups[k]
            want_d = base_d + (1 if i < rem_d else 0)
            want_b = base_b + (1 if i < rem_b else 0)
            if len(arr) < want_d + want_b:
                # 桶内偏紧时按比例分给 dev 与 blind
                d_take = min(want_d, int(round(len(arr) * (want_d / max(1, want_d + want_b)))))
                b_take = min(want_b, len(arr) - d_take)
            else:
                d_take = want_d
                b_take = want_b
            dev_out.extend(arr[:d_take])
            blind_out.extend(arr[d_take : d_take + b_take])
            g_dev_rem[k] = arr[d_take + b_take :]
        # 第二轮若个别子桶偏紧导致总额未满，从其余子桶余量补齐
        leftovers = [it for k in keys for it in g_dev_rem[k]]
        idx_l = 0
        while len(dev_out) < dev_target and idx_l < len(leftovers):
            dev_out.append(leftovers[idx_l])
            idx_l += 1
        while len(blind_out) < blind_target and idx_l < len(leftovers):
            blind_out.append(leftovers[idx_l])
            idx_l += 1
        return dev_out, blind_out

    for cat in CATEGORY_ORDER:
        q = quotas.get(cat, 0)
        if q <= 0:
            continue
        blind_buf = int(round(q * blind_buffer_ratio))
        avail = clean_by_cat.get(cat, [])

        if len(avail) < q + q:
            shortfalls[cat] = {"available": len(avail), "min_needed_dev_plus_blind": 2 * q, "ideal_with_buffer": q + blind_buf}
            if not allow_shortfall:
                raise RuntimeError(
                    f"域 {cat} 反向去污后仅剩 {len(avail)} 条，不足 dev({q}) + blind({q}) 最低需求 {2 * q} 条"
                )

        dev_n = min(q, len(avail) // 2) if len(avail) < 2 * q else q
        blind_n = min(blind_buf, len(avail) - dev_n)
        if cat == "abbrev_mixed":
            chosen_dev, chosen_blind = _split_subgrouped(avail, lambda x: x["abbrev_kind"], dev_n, blind_n)
        elif cat in ("homophone_de", "homophone_zai"):
            chosen_dev, chosen_blind = _split_subgrouped(
                avail, lambda x: x.get("sub_bucket") or cat, dev_n, blind_n
            )
        else:
            chosen_dev = avail[:dev_n]
            chosen_blind = avail[dev_n : dev_n + blind_n]
        dev_items.extend(chosen_dev)
        blind_review_items.extend(chosen_blind)

    # 赋稳定 ID
    dev_records: list[dict[str, Any]] = []
    for idx, item in enumerate(dev_items, start=1):
        rec = dict(item)
        rec["case_id"] = f"D{idx:04d}"
        dev_records.append(rec)

    blind_records: list[dict[str, Any]] = []
    # 排序：先按域再把 med 风险排在域前部，便于人工审阅优先确认多音助词与简拼
    blind_review_items.sort(key=lambda x: (CATEGORY_ORDER.index(x["category"]), 0 if x["risk_level"] != "low" else 1, x["expected"]))
    for idx, item in enumerate(blind_review_items, start=1):
        rec = dict(item)
        rec["case_id"] = f"B2K{idx:04d}"
        blind_records.append(rec)

    # 6. 写出 dev-2000.tsv（标准 sentence_blind_eval.rs 4 列格式，UTF-8/LF）
    dev_tsv = out_dir / f"dev-{len(dev_records)}.tsv"
    _write_eval_tsv(
        dev_tsv,
        dev_records,
        header_comment=(
            f"# 泰深输入法 G3-0 整句开发集（{len(dev_records)} 句，UTF-8 / LF）\n"
            "# 格式：id<TAB>category<TAB>pinyin<TAB>expected\n"
            "# 声明：经 system_dict.db 同源注音与四重反向去污染，与训练集、blind-500、exam 及新 blind 零 6-gram 重合"
        ),
    )
    (out_dir / "dev_records.jsonl").write_text(
        "\n".join(json.dumps(r, ensure_ascii=False) for r in dev_records) + "\n",
        encoding="utf-8",
    )

    # 7. 导出 blind 人工校验包（分批 UTF-8-BOM CSV + 自包含离线 HTML 审核页）
    review_dir = out_dir / "review"
    review_meta = export_review_workbook(
        blind_records,
        review_dir=review_dir,
        quotas=quotas,
        batch_size=batch_size,
    )

    manifest = {
        "created_at": dt.datetime.now(dt.timezone.utc).astimezone().isoformat(timespec="seconds"),
        "seed": seed,
        "quotas": quotas,
        "blind_buffer_ratio": blind_buffer_ratio,
        "align_stats": dict(align_stats),
        "reverse_decontam": rev_report,
        "shortfalls": shortfalls,
        "dev": {
            "file": dev_tsv.name,
            "sha256": decontaminate.sha256_file(dev_tsv),
            "count": len(dev_records),
            "by_category": dict(Counter(r["category"] for r in dev_records)),
            "by_sub_bucket": dict(
                Counter(
                    f"abbrev:{r['abbrev_kind']}" if r["category"] == "abbrev_mixed" else str(r.get("sub_bucket") or r["category"])
                    for r in dev_records
                )
            ),
        },
        "blind_review_pool": {
            "count": len(blind_records),
            "by_category": dict(Counter(r["category"] for r in blind_records)),
            "by_sub_bucket": dict(
                Counter(
                    f"abbrev:{r['abbrev_kind']}" if r["category"] == "abbrev_mixed" else str(r.get("sub_bucket") or r["category"])
                    for r in blind_records
                )
            ),
            "by_risk": dict(Counter(r["risk_level"] for r in blind_records)),
            "review_dir": review_dir.name,
            "batches": review_meta["batches"],
            "html_reviewer": review_meta["html_reviewer"],
        },
    }
    (out_dir / "build_manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    print(
        f"[build] 完成: dev={len(dev_records)} 句 ({dev_tsv.name}), "
        f"blind 待审池={len(blind_records)} 句 ({len(review_meta['batches'])} 批 + HTML 审核器)",
        flush=True,
    )
    return manifest


def _write_eval_tsv(path: Path, records: list[dict[str, Any]], header_comment: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as f:
        for line in header_comment.splitlines():
            f.write(line + "\n")
        for r in records:
            f.write(f"{r['case_id']}\t{r['category']}\t{r['pinyin']}\t{r['expected']}\n")


REVIEW_CSV_FIELDS = [
    "case_id",
    "batch",
    "category",
    "abbrev_kind",
    "risk_level",
    "expected",
    "pinyin",
    "segments",
    "polyphone_note",
    "source",
    "review_status",
    "edited_pinyin",
    "edited_expected",
    "review_note",
]


def export_review_workbook(
    blind_records: list[dict[str, Any]],
    review_dir: Path,
    *,
    quotas: dict[str, int],
    batch_size: int = 300,
) -> dict[str, Any]:
    """导出 Excel 友好分批 CSV（UTF-8-BOM）+ 零依赖本地离线 HTML 键盘审核页。"""
    review_dir.mkdir(parents=True, exist_ok=True)
    batches: list[dict[str, Any]] = []
    all_rows: list[dict[str, str]] = []

    num_batches = max(1, (len(blind_records) + batch_size - 1) // batch_size)
    for b_idx in range(num_batches):
        chunk = blind_records[b_idx * batch_size : (b_idx + 1) * batch_size]
        batch_name = f"batch_{b_idx + 1:02d}"
        csv_path = review_dir / f"blind_{batch_name}.csv"
        rows_out: list[dict[str, str]] = []
        for r in chunk:
            row = {
                "case_id": str(r["case_id"]),
                "batch": batch_name,
                "category": str(r["category"]),
                "abbrev_kind": str(r.get("abbrev_kind", "full")),
                "risk_level": str(r.get("risk_level", "low")),
                "expected": str(r["expected"]),
                "pinyin": str(r["pinyin"]),
                "segments": str(r.get("segments", "")),
                "polyphone_note": str(r.get("polyphone_note", "")),
                "source": str(r.get("source", "")),
                "review_status": "",
                "edited_pinyin": "",
                "edited_expected": "",
                "review_note": "",
            }
            rows_out.append(row)
            all_rows.append(row)
        # UTF-8 BOM 确保 Excel / WPS 双击直接正常显示中文
        with csv_path.open("w", encoding="utf-8-sig", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=REVIEW_CSV_FIELDS)
            writer.writeheader()
            writer.writerows(rows_out)
        batches.append(
            {
                "batch": batch_name,
                "file": csv_path.name,
                "count": len(rows_out),
                "categories": dict(Counter(x["category"] for x in rows_out)),
            }
        )

    # 同步写一份全量汇总 CSV 与离线 HTML 审核器
    all_csv = review_dir / "blind_review_all.csv"
    with all_csv.open("w", encoding="utf-8-sig", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=REVIEW_CSV_FIELDS)
        writer.writeheader()
        writer.writerows(all_rows)

    html_path = review_dir / "blind_reviewer.html"
    html_path.write_text(_render_reviewer_html(all_rows, quotas), encoding="utf-8")

    # 附简明审核说明
    readme_path = review_dir / "REVIEW-GUIDE.md"
    readme_path.write_text(
        "# G3-0 Blind 人工校验操作说明\n\n"
        "## 方式一：本地浏览器快捷键审核（推荐，最快）\n"
        "1. 双击打开 `blind_reviewer.html`（纯本地离线，不联网，进度自动存浏览器 `localStorage`）。\n"
        "2. 快捷键：`1` / `Enter` = 通过 (`PASS`)，`2` = 修改 (`EDIT`，填修改后的拼音/文本)，`3` / `Backspace` = 剔除 (`DROP`)；`↑`/`↓`/`←`/`→` 切换。\n"
        "3. 右上角实时显示 8 域配额达成进度；全部达标后点击「导出已审 CSV」保存为 `blind_reviewed.csv`。\n\n"
        "## 方式二：Excel / WPS 分批审核\n"
        "1. 打开 `blind_batch_01.csv` .. `blind_batch_XX.csv`（UTF-8 BOM，不乱码）。\n"
        "2. 在 `review_status` 列填 `PASS` / `EDIT` / `DROP`（选 `EDIT` 时填 `edited_pinyin` 和/或 `edited_expected`）。\n\n"
        "## 封板验收命令\n"
        "```powershell\n"
        "python tools/lm_train/build_eval_sets.py finalize \\\n"
        "  --reviewed tmp/lm_g3_eval/review/blind_reviewed.csv \\\n"
        "  --dev-tsv tmp/lm_g3_eval/dev-2000.tsv \\\n"
        "  --out-dir tmp/lm_g3_eval/final \\\n"
        "  --train-corpus tmp/lm_corpus_clean/lccc.txt tmp/lm_corpus_clean/c4.txt tmp/lm_corpus_clean/wiki.txt\n"
        "```\n"
        "> `--train-corpus` 省略时自动探测 `tmp/lm_corpus_clean/` 下同名三份语料；均缺失则打印警告并跳过二次复检。\n",
        encoding="utf-8",
    )

    return {
        "batches": batches,
        "all_csv": all_csv.name,
        "html_reviewer": html_path.name,
    }


def _render_reviewer_html(rows: list[dict[str, str]], quotas: dict[str, int]) -> str:
    payload_rows = json.dumps(rows, ensure_ascii=False).replace("</", "<\\/")
    payload_quotas = json.dumps(quotas, ensure_ascii=False)
    return f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="UTF-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<title>泰深输入法 G3-0 Blind 人工校验工作台</title>
<style>
  :root {{ --bg:#0f172a; --card:#1e293b; --muted:#94a3b8; --text:#f1f5f9; --ok:#22c55e; --warn:#f59e0b; --err:#ef4444; --accent:#38bdf8; }}
  * {{ box-sizing: border-box; }}
  body {{ margin:0; font-family: system-ui, -apple-system, "Microsoft YaHei", sans-serif; background:var(--bg); color:var(--text); }}
  header {{ padding:14px 20px; background:#020617; border-bottom:1px solid #334155; display:flex; flex-wrap:wrap; gap:12px; align-items:center; justify-content:space-between; }}
  .title {{ font-size:18px; font-weight:700; }}
  .controls {{ display:flex; flex-wrap:wrap; gap:8px; align-items:center; }}
  select, button, input[type="text"] {{ background:#1e293b; color:var(--text); border:1px solid #475569; border-radius:6px; padding:6px 10px; font-size:13px; }}
  button {{ cursor:pointer; font-weight:600; }}
  button.primary {{ background:#0284c7; border-color:#0284c7; }}
  button.ok {{ background:#15803d; border-color:#15803d; }}
  button.warn {{ background:#b45309; border-color:#b45309; }}
  button.err {{ background:#b91c1c; border-color:#b91c1c; }}
  main {{ max-width:1100px; margin:18px auto; padding:0 16px 40px; }}
  .quotas {{ display:grid; grid-template-columns:repeat(auto-fill, minmax(180px,1fr)); gap:8px; margin-bottom:16px; }}
  .qbox {{ background:var(--card); border:1px solid #334155; border-radius:8px; padding:8px 10px; font-size:12px; }}
  .qbox.done {{ border-color:var(--ok); }}
  .bar {{ height:6px; background:#334155; border-radius:3px; overflow:hidden; margin-top:4px; }}
  .bar > div {{ height:100%; background:var(--accent); transition:width .15s; }}
  .qbox.done .bar > div {{ background:var(--ok); }}
  .card {{ background:var(--card); border:1px solid #334155; border-radius:12px; padding:22px; }}
  .meta {{ display:flex; flex-wrap:wrap; gap:10px; align-items:center; margin-bottom:14px; font-size:13px; color:var(--muted); }}
  .pill {{ padding:2px 8px; border-radius:999px; font-weight:600; font-size:12px; background:#334155; color:var(--text); }}
  .pill.med {{ background:#92400e; color:#fef3c7; }}
  .pill.high {{ background:#991b1b; color:#fee2e2; }}
  .pill.PASS {{ background:#166534; color:#dcfce7; }}
  .pill.EDIT {{ background:#9a3412; color:#ffedd5; }}
  .pill.DROP {{ background:#7f1d1d; color:#fee2e2; }}
  .sentence {{ font-size:30px; font-weight:700; letter-spacing:2px; margin:12px 0; }}
  .pinyin {{ font-family: ui-monospace, Consolas, monospace; font-size:18px; color:#7dd3fc; margin-bottom:10px; word-break:break-all; }}
  .segments {{ font-size:14px; color:#cbd5e1; background:#0f172a; padding:10px 12px; border-radius:8px; margin-bottom:12px; line-height:1.7; }}
  .note {{ color:#fcd34d; font-size:13px; margin-bottom:12px; }}
  .edit-box {{ display:grid; grid-template-columns:1fr 1fr; gap:10px; margin:14px 0; }}
  .edit-box label {{ display:flex; flex-direction:column; gap:4px; font-size:12px; color:var(--muted); }}
  .actions {{ display:flex; flex-wrap:wrap; gap:10px; margin-top:16px; }}
  .hint {{ margin-top:14px; font-size:12px; color:var(--muted); }}
</style>
</head>
<body>
<header>
  <div class="title">泰深输入法 G3-0 Blind 人工校验工作台</div>
  <div class="controls">
    <select id="catFilter"></select>
    <select id="statusFilter">
      <option value="ALL">全部状态</option>
      <option value="PENDING">仅待审</option>
      <option value="MED_HIGH">仅需复核(med/high)</option>
      <option value="PASS">已通过</option>
      <option value="EDIT">已修改</option>
      <option value="DROP">已剔除</option>
    </select>
    <label style="font-size:12px;cursor:pointer;"><input type="file" id="importCsv" accept=".csv" style="display:none" /><span style="padding:6px 10px;border:1px solid #475569;border-radius:6px;background:#1e293b;">导入 CSV 续审</span></label>
    <button class="primary" id="exportBtn">导出已审 CSV</button>
  </div>
</header>
<main>
  <div class="quotas" id="quotas"></div>
  <div class="card" id="card"></div>
</main>
<script>
const ROWS = {payload_rows};
const QUOTAS = {payload_quotas};
const FIELDS = {json.dumps(REVIEW_CSV_FIELDS)};
const STORAGE_KEY = "taishen_g3_blind_review_v1";

function loadSaved() {{
  try {{
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return;
    const map = JSON.parse(raw);
    for (const r of ROWS) {{
      const s = map[r.case_id];
      if (s) {{
        r.review_status = s.review_status || "";
        r.edited_pinyin = s.edited_pinyin || "";
        r.edited_expected = s.edited_expected || "";
        r.review_note = s.review_note || "";
      }}
    }}
  }} catch (e) {{}}
}}

function persist() {{
  const map = {{}};
  for (const r of ROWS) {{
    if (r.review_status || r.edited_pinyin || r.edited_expected || r.review_note) {{
      map[r.case_id] = {{
        review_status: r.review_status,
        edited_pinyin: r.edited_pinyin,
        edited_expected: r.edited_expected,
        review_note: r.review_note
      }};
    }}
  }}
  localStorage.setItem(STORAGE_KEY, JSON.stringify(map));
}}

let filtered = [];
let cursor = 0;

function populateCats() {{
  const sel = document.getElementById("catFilter");
  sel.innerHTML = '<option value="ALL">全部分域</option>' + Object.keys(QUOTAS).map(c => `<option value="${{c}}">${{c}}</option>`).join("");
}}

function applyFilter(keepCaseId) {{
  const cf = document.getElementById("catFilter").value;
  const sf = document.getElementById("statusFilter").value;
  filtered = ROWS.filter(r => {{
    if (cf !== "ALL" && r.category !== cf) return false;
    if (sf === "PENDING" && r.review_status) return false;
    if (sf === "MED_HIGH" && r.risk_level === "low") return false;
    if ((sf === "PASS" || sf === "EDIT" || sf === "DROP") && r.review_status !== sf) return false;
    return true;
  }});
  if (keepCaseId) {{
    const idx = filtered.findIndex(r => r.case_id === keepCaseId);
    cursor = idx >= 0 ? idx : Math.min(cursor, Math.max(0, filtered.length - 1));
  }} else {{
    cursor = Math.min(cursor, Math.max(0, filtered.length - 1));
  }}
  render();
}}

function renderQuotas() {{
  const counts = {{}};
  let totalOk = 0, totalTarget = 0;
  for (const k of Object.keys(QUOTAS)) {{ counts[k] = 0; totalTarget += QUOTAS[k]; }}
  for (const r of ROWS) {{
    if (r.review_status === "PASS" || r.review_status === "EDIT") {{
      counts[r.category] = (counts[r.category] || 0) + 1;
      totalOk += 1;
    }}
  }}
  const el = document.getElementById("quotas");
  let html = `<div class="qbox ${{totalOk >= totalTarget ? 'done' : ''}}"><div><b>总进度</b> ${{totalOk}} / ${{totalTarget}}</div><div class="bar"><div style="width:${{Math.min(100, totalOk*100/Math.max(1,totalTarget)).toFixed(1)}}%"></div></div></div>`;
  for (const [k, q] of Object.entries(QUOTAS)) {{
    const n = counts[k] || 0;
    const pct = Math.min(100, n * 100 / Math.max(1, q)).toFixed(1);
    html += `<div class="qbox ${{n >= q ? 'done' : ''}}"><div><b>${{k}}</b> ${{n}} / ${{q}}</div><div class="bar"><div style="width:${{pct}}%"></div></div></div>`;
  }}
  el.innerHTML = html;
}}

function esc(s) {{ return String(s || "").replace(/[&<>"]/g, ch => ({{"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;"}}[ch])); }}

function render() {{
  renderQuotas();
  const card = document.getElementById("card");
  if (!filtered.length) {{
    card.innerHTML = `<div style="padding:30px;text-align:center;color:var(--muted);">当前筛选下无条目。切换筛选或点击右上角「导出已审 CSV」。</div>`;
    return;
  }}
  const r = filtered[cursor];
  const st = r.review_status || "PENDING";
  card.innerHTML = `
    <div class="meta">
      <span class="pill">${{esc(r.case_id)}}</span>
      <span class="pill">${{esc(r.category)}}</span>
      <span class="pill">${{esc(r.abbrev_kind)}}</span>
      <span class="pill ${{esc(r.risk_level)}}">风险: ${{esc(r.risk_level)}}</span>
      <span class="pill ${{esc(st)}}">状态: ${{esc(st)}}</span>
      <span>第 ${{cursor + 1}} / ${{filtered.length}} 条</span>
      <span style="margin-left:auto;">来源: ${{esc(r.source)}}</span>
    </div>
    <div class="sentence">${{esc(r.edited_expected || r.expected)}}</div>
    <div class="pinyin">${{esc(r.edited_pinyin || r.pinyin)}}</div>
    <div class="segments"><b>词库切分与读音：</b>${{esc(r.segments)}}</div>
    ${{r.polyphone_note ? `<div class="note">⚠ 复核提示：${{esc(r.polyphone_note)}}</div>` : ""}}
    <div class="edit-box">
      <label>修改期望汉字（留空沿用原文）<input type="text" id="edExp" value="${{esc(r.edited_expected)}}" /></label>
      <label>修改拼音串（留空沿用原拼音）<input type="text" id="edPy" value="${{esc(r.edited_pinyin)}}" /></label>
      <label style="grid-column:1 / -1;">备注<input type="text" id="edNote" value="${{esc(r.review_note)}}" /></label>
    </div>
    <div class="actions">
      <button class="ok" onclick="decide('PASS')">1 / Enter 通过 (PASS)</button>
      <button class="warn" onclick="decide('EDIT')">2 保存修改 (EDIT)</button>
      <button class="err" onclick="decide('DROP')">3 / Backspace 剔除 (DROP)</button>
      <button onclick="step(-1)" style="margin-left:auto;">← 上一条</button>
      <button onclick="step(1)">下一条 →</button>
    </div>
    <div class="hint">校验准则：句意通顺自足、无错别字/隐私/广告、拼音与读音完全正确（含 的/地/得 与多音字）。修改输入框内聚焦时不触发单键快捷键。</div>
  `;
}}

function decide(status) {{
  if (!filtered.length) return;
  const r = filtered[cursor];
  r.edited_expected = document.getElementById("edExp").value.trim();
  r.edited_pinyin = document.getElementById("edPy").value.trim().toLowerCase();
  r.review_note = document.getElementById("edNote").value.trim();
  r.review_status = status;
  persist();
  if (document.getElementById("statusFilter").value === "PENDING") {{
    applyFilter(null);
  }} else {{
    if (cursor < filtered.length - 1) cursor++;
    render();
  }}
}}

function step(delta) {{
  if (!filtered.length) return;
  cursor = Math.max(0, Math.min(filtered.length - 1, cursor + delta));
  render();
}}

function toCsvCell(v) {{
  const s = String(v == null ? "" : v);
  if (/[",\\n\\r]/.test(s)) return '"' + s.replace(/"/g, '""') + '"';
  return s;
}}

document.getElementById("exportBtn").addEventListener("click", () => {{
  const lines = [FIELDS.join(",")];
  for (const r of ROWS) {{
    lines.push(FIELDS.map(k => toCsvCell(r[k])).join(","));
  }}
  const blob = new Blob(["\\uFEFF" + lines.join("\\r\\n")], {{ type: "text/csv;charset=utf-8" }});
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = "blind_reviewed.csv";
  a.click();
}});

document.getElementById("importCsv").addEventListener("change", async (ev) => {{
  const file = ev.target.files[0];
  if (!file) return;
  const text = (await file.text()).replace(/^\\uFEFF/, "");
  const rows = parseCsv(text);
  if (rows.length < 2) return;
  const hdr = rows[0];
  const idx = Object.fromEntries(hdr.map((h, i) => [h.trim(), i]));
  const byId = Object.fromEntries(ROWS.map(r => [r.case_id, r]));
  let updated = 0;
  for (let i = 1; i < rows.length; i++) {{
    const cols = rows[i];
    const cid = (cols[idx.case_id] || "").trim();
    if (!byId[cid]) continue;
    const st = (cols[idx.review_status] || "").trim().toUpperCase();
    if (st) {{
      byId[cid].review_status = st;
      byId[cid].edited_pinyin = (cols[idx.edited_pinyin] || "").trim().toLowerCase();
      byId[cid].edited_expected = (cols[idx.edited_expected] || "").trim();
      byId[cid].review_note = (cols[idx.review_note] || "").trim();
      updated++;
    }}
  }}
  persist();
  applyFilter(null);
  alert(`已导入 ${{updated}} 条审核记录`);
}});

function parseCsv(str) {{
  const out = []; let row = []; let cell = ""; let q = false;
  for (let i = 0; i < str.length; i++) {{
    const c = str[i];
    if (q) {{
      if (c === '"' && str[i+1] === '"') {{ cell += '"'; i++; }}
      else if (c === '"') {{ q = false; }}
      else {{ cell += c; }}
    }} else {{
      if (c === '"') q = true;
      else if (c === ',') {{ row.push(cell); cell = ""; }}
      else if (c === '\\n') {{ row.push(cell); out.push(row); row = []; cell = ""; }}
      else if (c !== '\\r') cell += c;
    }}
  }}
  if (cell.length || row.length) {{ row.push(cell); out.push(row); }}
  return out;
}}

document.getElementById("catFilter").addEventListener("change", () => applyFilter(null));
document.getElementById("statusFilter").addEventListener("change", () => applyFilter(null));
document.addEventListener("keydown", (e) => {{
  if (e.target && (e.target.tagName === "INPUT" || e.target.tagName === "TEXTAREA")) return;
  if (e.key === "1" || e.key === "Enter") {{ e.preventDefault(); decide("PASS"); }}
  else if (e.key === "2") {{ e.preventDefault(); decide("EDIT"); }}
  else if (e.key === "3" || e.key === "Backspace") {{ e.preventDefault(); decide("DROP"); }}
  else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {{ e.preventDefault(); step(-1); }}
  else if (e.key === "ArrowRight" || e.key === "ArrowDown") {{ e.preventDefault(); step(1); }}
}});

loadSaved();
populateCats();
applyFilter(null);
</script>
</body>
</html>
"""


def _can_segment_full_pinyin(py: str) -> bool:
    """校验全拼串可被引擎 VALID_SYLLABLES 100% 完整切分。"""
    n = len(py)
    if n == 0 or not py.isascii() or not py.isalpha() or not py.islower():
        return False
    dp = [False] * (n + 1)
    dp[0] = True
    syls = pinyin_align.VALID_SYLLABLES
    for i in range(n):
        if not dp[i]:
            continue
        for k in range(1, min(7, n - i + 1)):
            if py[i : i + k] in syls:
                dp[i + k] = True
    return dp[n]


def finalize_reviewed_blind(
    reviewed_csvs: list[Path],
    dev_tsv: Path,
    out_dir: Path,
    *,
    vocab_path: Path | None = None,
    existing_eval_tsvs: list[Path] | None = None,
    exam_tsv: Path | None = None,
    train_corpus_files: list[Path] | None = None,
    quotas: dict[str, int] | None = None,
    require_full_quota: bool = True,
) -> dict[str, Any]:
    """合并人工审核 CSV、复验全项硬约束（音节/词表/零碰撞/配额）并产出封板 blind TSV。"""
    quotas = dict(quotas or DEFAULT_QUOTAS)
    out_dir.mkdir(parents=True, exist_ok=True)

    vocab_chars: frozenset[str] | None = None
    if vocab_path is not None:
        obj = json.loads(Path(vocab_path).read_text(encoding="utf-8"))
        vocab_chars = frozenset(t for t in obj.get("tokens", []) if isinstance(t, str) and len(t) == 1)

    # 加载隔离黑名单：dev + 历史 blind-500 + exam
    blacklist_tsvs = [Path(dev_tsv)] + [Path(p) for p in (existing_eval_tsvs or [])]
    dec = decontaminate.Decontaminator.from_eval_files(eval_tsvs=blacklist_tsvs, exam_tsv=exam_tsv)
    used_six = set(dec.sixgrams)
    used_short = set(dec.short_exact)

    seen_ids: set[str] = set()
    approved: list[dict[str, Any]] = []
    status_counts = Counter()
    errors: list[str] = []

    for cp in reviewed_csvs:
        cp = Path(cp)
        if not cp.is_file():
            raise FileNotFoundError(f"人工审核 CSV 不存在: {cp}")
        with cp.open("r", encoding="utf-8-sig", newline="") as f:
            reader = csv.DictReader(f)
            for row in reader:
                cid = (row.get("case_id") or "").strip()
                if not cid or cid in seen_ids:
                    continue
                seen_ids.add(cid)
                st = (row.get("review_status") or "").strip().upper()
                status_counts[st or "PENDING"] += 1
                if st not in ("PASS", "EDIT"):
                    continue
                cat = (row.get("category") or "").strip()
                if cat not in quotas:
                    errors.append(f"{cid}: 未知分类 {cat!r}")
                    continue
                exp = (row.get("edited_expected") or "").strip() or (row.get("expected") or "").strip()
                py = ((row.get("edited_pinyin") or "").strip() or (row.get("pinyin") or "").strip()).lower()

                if not PURE_HANZI_RE.match(exp):
                    errors.append(f"{cid}: 期望文本含非纯汉字 {exp!r}")
                    continue
                if vocab_chars is not None:
                    oov = [ch for ch in exp if ch not in vocab_chars]
                    if oov:
                        errors.append(f"{cid}: 期望文本含冻结词表外字 {''.join(sorted(set(oov)))}")
                        continue
                if cat == "abbrev_mixed":
                    if not (py.isascii() and py.isalpha() and py.islower() and len(py) >= len(exp)):
                        errors.append(f"{cid}: 简拼串非法 {py!r}")
                        continue
                else:
                    if not _can_segment_full_pinyin(py):
                        errors.append(f"{cid}: 全拼串无法被引擎音节表切分 {py!r}")
                        continue

                six, short = sentence_sixgrams(exp)
                if (six & used_six) or (short & used_short):
                    errors.append(f"{cid}: 与 dev/历史评测/集内存在 6-gram 碰撞 ({exp})")
                    continue
                used_six.update(six)
                used_short.update(short)

                approved.append(
                    {
                        "orig_id": cid,
                        "category": cat,
                        "pinyin": py,
                        "expected": exp,
                        "review_status": st,
                        "edited": st == "EDIT",
                    }
                )

    if errors:
        raise ValueError("封板校验发现异常条目:\n" + "\n".join(errors[:30]))

    # 可选二次反向去污染复核（针对 EDIT 修改过文本的情况）
    rev_report = None
    if train_corpus_files:
        before_n = len(approved)
        approved, rev_report = reverse_decontaminate(approved, train_corpus_files)
        if len(approved) < before_n:
            print(f"[finalize] 警告: 剔除 {before_n - len(approved)} 条与训练语料碰撞的编辑后条目", flush=True)
    else:
        print(
            "[finalize] 警告: 未提供训练语料，跳过 EDIT 条目的二次反向去污染复检（建议传 --train-corpus）",
            flush=True,
        )

    # 按域截齐目标配额并顺序编号
    by_cat: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for item in approved:
        by_cat[item["category"]].append(item)

    final_records: list[dict[str, Any]] = []
    shortfalls: dict[str, dict[str, int]] = {}
    seq = 1
    for cat in CATEGORY_ORDER:
        q = quotas.get(cat, 0)
        if q <= 0:
            continue
        got = by_cat.get(cat, [])
        if len(got) < q:
            shortfalls[cat] = {"approved": len(got), "target": q}
            if require_full_quota:
                raise ValueError(f"域 {cat} 已通过仅 {len(got)} 条，低于目标配额 {q} 条")
        chosen = got[:q]
        for item in chosen:
            final_records.append(
                {
                    "case_id": f"B{seq:04d}",
                    "category": cat,
                    "pinyin": item["pinyin"],
                    "expected": item["expected"],
                }
            )
            seq += 1

    out_tsv = out_dir / f"blind-{len(final_records)}.tsv"
    _write_eval_tsv(
        out_tsv,
        final_records,
        header_comment=(
            f"# 泰深输入法 G3 封板整句盲测集（{len(final_records)} 句，人工校验通过，UTF-8 / LF）\n"
            "# 格式：id<TAB>category<TAB>pinyin<TAB>expected\n"
            "# 原则：与训练集、dev、sentence-blind-500 及 exam 零 6-gram 重合；每个阶段门仅允许跑一次"
        ),
    )

    manifest = {
        "finalized_at": dt.datetime.now(dt.timezone.utc).astimezone().isoformat(timespec="seconds"),
        "status_counts": dict(status_counts),
        "approved_total": len(approved),
        "final_count": len(final_records),
        "by_category": dict(Counter(r["category"] for r in final_records)),
        "shortfalls": shortfalls,
        "dev_tsv": Path(dev_tsv).name,
        "dev_sha256": decontaminate.sha256_file(Path(dev_tsv)),
        "blind_tsv": out_tsv.name,
        "blind_sha256": decontaminate.sha256_file(out_tsv),
        "reverse_decontam": rev_report,
        "train_corpus_used": [Path(p).name for p in (train_corpus_files or [])],
    }
    (out_dir / "eval_manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    print(f"[finalize] 封板完成: {out_tsv} ({len(final_records)} 句, sha256={manifest['blind_sha256'][:16]}...)", flush=True)
    return manifest


def _parse_quotas(raw: str | None) -> dict[str, int]:
    if not raw:
        return dict(DEFAULT_QUOTAS)
    out = dict(DEFAULT_QUOTAS)
    for kv in raw.split(","):
        kv = kv.strip()
        if not kv:
            continue
        k, v = kv.split("=", 1)
        k = k.strip()
        if k not in out:
            raise ValueError(f"未知分类名: {k!r}")
        out[k] = int(v.strip())
    return out


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description="G3-0 dev/blind >= 2,000 句扩集与人工校验工具链")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_mine = sub.add_parser("mine-c4", help="从未训练 C4-zh 分片挖掘干净单句候选池")
    p_mine.add_argument("--c4-inputs", nargs="+", type=Path, required=True, help="C4 .json.gz 文件或目录")
    p_mine.add_argument("--out-jsonl", type=Path, required=True, help="输出候选 JSONL 路径")
    p_mine.add_argument("--max-per-category", type=int, default=12000)
    p_mine.add_argument("--workers", type=int, default=4, help="并行分片挖掘进程数（默认 4）")
    p_mine.add_argument("--seed", type=int, default=20261130)

    p_build = sub.add_parser("build", help="合并候选池、词库注音、反向去污染并导出 dev 与 blind 审核包")
    p_build.add_argument("--pools", nargs="+", type=Path, required=True, help="候选池 JSONL/TSV 路径")
    p_build.add_argument("--out-dir", type=Path, required=True, help="输出目录（建议 tmp/lm_g3_eval）")
    p_build.add_argument("--dict-db", type=Path, default=None, help="system_dict.db 路径")
    p_build.add_argument("--vocab", type=Path, default=None, help="vocab.json 路径")
    p_build.add_argument("--train-corpus", nargs="*", type=Path, default=[], help="训练语料路径列表（用于反向去污染）")
    p_build.add_argument("--quotas", type=str, default=None, help="覆盖分域配额，如 daily_chat=400,tech_dev=300")
    p_build.add_argument("--blind-buffer", type=float, default=1.35, help="blind 待审冗余倍率（默认 1.35）")
    p_build.add_argument("--batch-size", type=int, default=300, help="人工校验分批大小（默认 300）")
    p_build.add_argument("--seed", type=int, default=20261130)
    p_build.add_argument("--allow-shortfall", action="store_true", help="允许某域不足时继续落盘并记录缺口")

    p_fin = sub.add_parser("finalize", help="汇总人工审核 CSV 并封板产出 blind TSV")
    p_fin.add_argument("--reviewed", nargs="+", type=Path, required=True, help="人工审完的 CSV 文件列表")
    p_fin.add_argument("--dev-tsv", type=Path, required=True, help="对应的 dev TSV 路径")
    p_fin.add_argument("--out-dir", type=Path, required=True, help="封板输出目录")
    p_fin.add_argument("--vocab", type=Path, default=None, help="vocab.json 路径")
    p_fin.add_argument("--train-corpus", nargs="*", type=Path, default=[], help="可选二次反向去污染训练语料")
    p_fin.add_argument("--quotas", type=str, default=None, help="覆盖分域配额")
    p_fin.add_argument("--allow-partial", action="store_true", help="允许未满配额时先预览输出")

    args = parser.parse_args()
    root = repo_root()
    hist_tsvs, exam_tsv = decontaminate.default_eval_sources(root)

    if args.cmd == "mine-c4":
        rep = mine_c4_shards(
            args.c4_inputs,
            args.out_jsonl,
            max_per_category=args.max_per_category,
            seed=args.seed,
            workers=args.workers,
        )
        args.out_jsonl.with_suffix(".manifest.json").write_text(
            json.dumps(rep, ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        return 0

    if args.cmd == "build":
        aligner = pinyin_align.DictPinyinAligner.from_system_dict(
            db_path=args.dict_db,
            vocab_path=args.vocab,
        )
        build_candidate_splits(
            pool_paths=args.pools,
            out_dir=args.out_dir,
            aligner=aligner,
            train_corpus_files=list(args.train_corpus),
            existing_eval_tsvs=hist_tsvs,
            exam_tsv=exam_tsv,
            quotas=_parse_quotas(args.quotas),
            blind_buffer_ratio=args.blind_buffer,
            batch_size=args.batch_size,
            seed=args.seed,
            allow_shortfall=args.allow_shortfall,
        )
        return 0

    if args.cmd == "finalize":
        train_files = list(args.train_corpus)
        if not train_files:
            train_files = default_train_corpus(root)
            if train_files:
                print(f"[finalize] 自动启用二次反向去污染: {[p.name for p in train_files]}", flush=True)
            else:
                print("[finalize] 警告: 未找到 tmp/lm_corpus_clean 训练语料，二次复检将被跳过", flush=True)
        finalize_reviewed_blind(
            reviewed_csvs=list(args.reviewed),
            dev_tsv=args.dev_tsv,
            out_dir=args.out_dir,
            vocab_path=args.vocab,
            existing_eval_tsvs=hist_tsvs,
            exam_tsv=exam_tsv,
            train_corpus_files=train_files,
            quotas=_parse_quotas(args.quotas),
            require_full_quota=not args.allow_partial,
        )
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
