# 词表扩张实施方案 v2（2026-11-28）

> **执行仓库**：`E:\AllinDeepSeek\taishen-dict`（**不是** `taishenIME`）
> **执行方**：Gemini
> **产出**：`curate/staging/LLM-T*.tsv`（5 列）+ `tmp/dict-expand/` 报告
> **性质**：补「该收未收」的词块，不是无脑加量

---

## 零、为什么必须在 DICT 侧做

| 理由 | 说明 |
|---|---|
| **词库唯一起源** | `taishen-dict/curate/` 是人工维护源；`taishenIME/resources/` 是同步产物，**禁止直接改**（改了两边分叉，下次同步被覆盖） |
| **去重基准在 DICT** | `output/system_dict.db` + `output/domains/domains.db` + `curate/common_dict.txt`（`tools/mine_input_strings.py` 的 `load_existing_words()` 已实现三库去重） |
| **构建链路在 DICT** | `pipeline.py` → `tools/verify_build.py` → `tools/sync_to_ime.py`，IME 侧只做末端回归 |

**铁律**：不改 `taishenIME` 仓库任何文件。IME 侧仅在最后跑回归验证（只读）。

---

## 一、既有资产（动手前必须读完，不要重造）

| 资产 | 路径 | 作用 |
|---|---|---|
| 候选挖掘器 | `tools/mine_input_strings.py` | 从**真实语料**（user 打字 / AI 正文 / 论坛）挖高频共现字串，用 PMI 凝固度 + 左右熵 + 频次三指标过滤。**已实现三库去重与 pypinyin 注音** |
| 语义筛选提示词 | `tools/FILTER_PROMPT.md` | 判断单个候选「该收 / 该剔除」的语义判据（**本方案的核心判据来源**） |
| 候选暂存格式 | `curate/staging/*.tsv` | 5 列：`word  pinyin  freq  entry  verdict` |
| 构建管线 | `pipeline.py` | 融合 `curate/extra_words.txt`（L356-377）与 `curate/domains/*.txt`（L466+） |
| 校验阀门 | `tools/verify_build.py` | 简繁分集完整性 + `common.db` rank 连续 + `bigram.db` 自洽（**不查词条质量**） |
| 同步脚本 | `tools/sync_to_ime.py` | 产物 → `taishenIME/resources/`（哈希对账） |

**注意**：`tools/mine_input_strings.py` 在 `.gitignore` 里（本机工具），可以运行但不会入库。

---

## 二、已验证失败路径（不要重走）

`curate/staging/L1-low.tsv` 里积压 **292,609 条 `accept`**，entry 大量指向 `extra_words.txt`，**但没有入库**。抽样：

```
大气污染指数    da'qi'wu'ran'zhi'shu    60
奥丽安娜        ao'li'an'na              60
那一段时间      na'yi'duan'shi'jian      60
人有多大胆      ren'you'duo'da'dan       60
你用的什么      ni'yong'de'shen'me       60
你有多少钱      ni'you'duo'shao'qian     60
```

**全是句子片段 / 专名，不是词。**

`curate/staging/ORAL-01.tsv` 的 235 条 `reject` 剔的正是同类（`才是最重要的` / `点点滴滴都是` / `我们什么时候`）。

**结论：纯补量这条路已经试过并失败，卡点是语义判据，不是数量。**
本方案任何一批都必须过语义筛，**禁止**把生成结果直接写进 `curate/extra_words.txt`。

---

## 三、目标与边界

### 目标

补齐「字都登录、组合未登录」的高频词块，改善候选池覆盖质量。

**不设「净增 15 万」这类硬指标**——量不是问题（L1-low 证明 29 万条垃圾毫无价值）。目标改为：**每个类型产出的 `accept` 里，人工抽检 100 条，可用率 ≥ 80%**。

### 边界

- **只允许写**：`curate/staging/LLM-T*.tsv`（暂存）、`tmp/dict-expand/`（中间文件与报告）
- **不得写**：`curate/extra_words.txt`、`curate/domains/*.txt`、`pipeline.py`、`tools/**`、`output/**`
- **不得改**：`taishenIME` 仓库任何文件
- 正式入库由人工确认后执行（见 §十）

---

## 四、两条来源并行

| 来源 | 工具 | 特点 |
|---|---|---|
| **A. 真实语料挖掘** | `tools/mine_input_strings.py`（已有） | 质量最高（真实打字频次），但受语料覆盖限制 |
| **B. LLM 定向生成** | 本方案新增 | 可覆盖语料没涉及的语义域，但需强语义筛 |

**先跑 A 再跑 B**。A 的结果能告诉 B「哪类已有覆盖」，避免重复。

A 的执行：

```powershell
cd E:\AllinDeepSeek\taishen-dict
python tools/mine_input_strings.py --min-freq 2 --pmi-min 1.0 --ent-min 1.0 --top 2000
# 产出：tmp/input_string_bigrams.txt、tmp/input_string_trigrams.txt
```

---

## 五、LLM 生成流程（B 路）

### 5.1 提示词（两段，都必须用）

**生成阶段 prompt**：

```
你是中文输入法词库编辑。任务是补「用户会连着敲、期待一次上屏」的词块。

输出规则：
1. 每行一个词块，长度 2-4 个汉字，不加编号、不加标点、不作解释
2. 只输出「固定搭配」——两个成分绑在一起才有意义，拆开就变味
3. 不输出句子片段（如「你用的什么」「那一段时间」）
4. 不输出「动词+了/过/完」这类开放组合（到了、做了、改完）
5. 不输出人名、地名、品牌名、纯数字、字母词

类型：{TYPE}
请输出 100 个「{TYPE}」的词块。
```

**筛选阶段 prompt**：**直接复用 `tools/FILTER_PROMPT.md` 全文**（该文档已定义「该收三种 / 该剔除三种」）。

其核心一问：**用户会不会敲下这串拼音，然后期待这串字一次性出现在候选里？**

- 会 → `accept`
- 不会（两个字分开打更自然）→ `reject`

**生成与筛选必须用两次独立调用**（不同 prompt、不同上下文），不要在同一次对话里自产自筛。

### 5.2 双阶段过滤

**阶段 1 · 形式过滤**（脚本，逐级收敛并输出漏斗）

| 步 | 规则 |
|---|---|
| 1 | 去空白、批内去重 |
| 2 | 长度 **2–4** 个汉字（>4 一律剔除，L1-low 的教训） |
| 3 | 纯 CJK `[\u4e00-\u9fff]` |
| 4 | **不在三库并集内**（`system_dict` + `system_dict_trad` + `domains.db` + `common_dict.txt`） |
| 5 | pypinyin 注音成功，且音节数 == 汉字数 |
| 6 | 每个音节在合法音节集合内（提取方法见下） |
| 7 | 不含重复字（排除 `啊啊`/`爱爱`） |

合法音节集合提取（一次性，落盘复用）：

```python
import sqlite3, json
con = sqlite3.connect('output/system_dict.db')
syls = set()
for (py,) in con.execute("SELECT DISTINCT pinyin FROM system_dict"):
    syls.update(x for x in py.split("'") if x)
json.dump(sorted(syls), open('tmp/dict-expand/valid_syllables.json', 'w', encoding='utf-8'), ensure_ascii=False)
# 预期约 400 个音节
```

**阶段 2 · 语义过滤**（LLM，按 `FILTER_PROMPT.md`）

输入阶段 1 留存的候选（每批 ≤ 200 条），让模型逐条给 `accept` / `reject` + 理由。**保留 reject 记录**，用于事后核对判据稳定性。

### 5.3 生成量 ≠ 目标量

阶段 1 第 4 步（三库去重）会剔掉相当比例。**先校准再上量**：

1. 只跑一个类型的前 10 批（1,000 条），走完两个阶段
2. 测出端到端留存率 `r = accept 数 / 1000`
3. 按 `所需批数 = 目标 accept 数 ÷ (100 × r)` 反推
4. `r` 与反推结果写进 `tmp/dict-expand/funnel.md`

**禁止**用固定批数拍脑袋——留存率没测出来之前，任何批数都是猜的。

### 5.4 注音

```python
from pypinyin import lazy_pinyin
syls = lazy_pinyin(word)      # ['hai', 'mei']
pinyin = "'".join(syls)        # "hai'mei"（音节分隔格式）
```

**必须带 `'` 分隔**——与 `curate/staging/*.tsv` 现有格式一致（`da'qi'wu'ran'zhi'shu`）。
注意 `tools/mine_input_strings.py` 输出的是无分隔格式（`haimei`），**不要照抄**。

---

## 六、类别清单（按「该收未收」的类型，不是语义域）

⚠️ **不要按「生活物品 / 食物饮品 / 情绪心理」这类语义域生成**——那些词绝大多数已在库（`system_dict` 有 11.5 万 2 字词），只会得到大量「已存在」和「生造词」。

按下面 6 个类型生成，每类都对齐 `FILTER_PROMPT.md` 的判据：

| # | 类型 | 判据 | 正确示例 | 反例（必须剔除） | 首批 accept 目标 |
|---|---|---|---|---|---:|
| T1 | **副词/情态 + 动词惯用搭配** | 虚词带语义，组词给不对 | 还没、就能、才会、都在、也没、都能、就不、还要 | 我把、你先、他去、把这 | 4,000 |
| T2 | **口语固定搭配** | 生活中真的会一起说 | 在哪、才是、那就、没啥、挺好、你看、帮你、是不是 | 的事、样的、是真、得很 | 4,000 |
| T3 | **词典漏收的现代词/技术词** | 词典没来得及收，但人在用 | 会话、跳过、去重、写回、每轮、卡顿、弹窗、排查 | — | 3,000 |
| T4 | **2 字实词块**（候选池主力） | 名词/动词/形容词的常用组合 | 有雨、降温、断网、没电、迟到、排队、扫码、付款 | — | 5,000 |
| T5 | **3–4 字固定搭配**（非开放组合） | 整体语义 ≠ 成分相加 | 打工人、显眼包、优先级、方法论、闭环 | 才是最重要的、点点滴滴都是 | 3,000 |
| T6 | **网络流行语（纯中文）** | 已进入日常口语 | 破防、内卷、躺平、社恐、凡尔赛、上岸 | emo、yyds、栓Q（字母词一律不收） | 1,000 |
| | **首批合计** | | | | **20,000** |

**交付节奏**：首批 6 类各跑一小批 → 人工抽检 → 可用率达标再放开（每批 ≤ 2 万 accept）。

---

## 七、产出格式

### 7.1 目录

```
taishen-dict/
├── tmp/dict-expand/
│   ├── raw/T1-b01.txt          # 生成阶段原始输出（每行一词块）
│   ├── valid_syllables.json    # 合法音节集合
│   ├── funnel.md               # 漏斗统计（每阶段剩余 + 实测留存率 r）
│   └── report.md               # 执行报告（类型 / 保留率 / reject 理由分布）
└── curate/staging/
    ├── LLM-T1.tsv              # 5 列，与现有 ORAL/P1/P2 一致
    ├── LLM-T2.tsv
    └── ...
```

### 7.2 TSV 格式（严格 5 列，tab 分隔）

```
word	pinyin	freq	entry	verdict
还没	hai'mei	60	extra_words.txt	accept
我把	wo'ba	60	extra_words.txt	reject
```

| 列 | 取值 |
|---|---|
| `word` | 词块本身 |
| `pinyin` | **音节用 `'` 分隔**（`hai'mei`），与 staging 现有文件一致 |
| `freq` | 统一 **60**（与 L1-low 同量级，属低频桶，不会压过真词） |
| `entry` | `extra_words.txt`（T1/T3/T4）、`domains/conversation.txt`（T2/T5/T6） |
| `verdict` | `accept` / `reject`（**reject 必须保留**，供核对判据） |

---

## 八、验收

### 8.1 生成侧（Gemini 自检，必须给数）

| 项 | 门槛 |
|---|---|
| TSV 格式合法（5 列、拼音带 `'`、freq=60） | 100% |
| 三库重复率（accept 内） | 0 |
| 拼音合法率 | ≥ 99.5% |
| **`reject` 率** | **30%–70%**（过低说明筛得不动，过高说明生成方向错） |
| **人工抽检 100 条可用率** | **≥ 80%** |
| `funnel.md` 含实测留存率 `r` | 必须 |

### 8.2 入库侧（人工执行，Gemini 不负责）

```powershell
cd E:\AllinDeepSeek\taishen-dict
python pipeline.py --reuse-wiki          # 重建（约 30 秒）
python tools/verify_build.py             # 校验阀门
python tools/sync_to_ime.py              # 同步到 IME

# IME 侧回归（只读）
cd E:\AllinDeepSeek\taishenIME
engine\target\release\build_index.exe resources\system_dict.db resources\system_dict.db.bin
cargo run --release --manifest-path engine/Cargo.toml --example corpus_eval
cargo run --release --manifest-path engine/Cargo.toml --example exam
```

| 指标 | 当前基线 | 门槛 |
|---|---:|---|
| 负例 T1-OOV | 0.1% | **≤ 0.5%**（不升是硬要求） |
| 多字 Top-1 | 64.4% | ≥ 64.4% |
| `exam` | 274/290 | ≥ 274 |

**任何一项退化 → 回滚这批词（从 `extra_words.txt` 删掉对应行），检查语义筛是否漏放。**

---

## 九、风险与停止条件

| 风险 | 表现 | 应对 |
|---|---|---|
| **重复 L1-low 的错误** | 生成出大量句子片段/专名 | 长度硬限 2–4；语义筛必须跑；人工抽检 |
| **噪声词推高 OOV** | 新词本身是伪词，进候选池变成新垃圾 | 单批 ≤ 2 万；逐批 A/B；OOV 一升立即回滚 |
| **拼音错**（多音字） | `银行` 注成 `yin'xing` | 音节数校验 + 抽检 200 条；错的可走 `curate/pinyin_fix.txt` |
| **词库膨胀** | `system_dict.db` 体积暴涨 | 监控体积，单批增幅 > 10% 就停 |
| **同义异形重复** | `知道` / `知晓` 都生成 | 字形去重管不了语义，靠人工抽检 |

**立即停止的条件**（任一命中就停，写 `blocked` 报告）：
1. 人工抽检 100 条可用率 **< 80%**
2. 入库后 `corpus_eval` 负例 OOV 上升
3. 连续 2 批 `reject` 率 < 20%（说明生成方向错，筛不出问题）

---

## 十、接口与命令（谁做什么）

| 动作 | 路径 | 谁做 |
|---|---|---|
| 跑真实语料挖掘 | `python tools/mine_input_strings.py --top 2000` | Gemini（A 路） |
| LLM 生成 | 按 §5.1 提示词 | Gemini |
| 阶段 1 形式过滤 | 脚本落 `tmp/dict-expand/` | Gemini |
| 阶段 2 语义筛选 | 复用 `tools/FILTER_PROMPT.md` | Gemini |
| 产出 staging TSV | `curate/staging/LLM-T*.tsv` | Gemini |
| 人工审 staging | — | 人工 |
| 写入正式源 | `curate/extra_words.txt` / `curate/domains/*.txt` | 人工 |
| 重建 + 校验 + 同步 | `pipeline.py` → `verify_build.py` → `sync_to_ime.py` | 人工 |
| 重建 bin 索引 | `build_index.exe` | 人工 |
| 回归验证 | `corpus_eval` / `exam` | 人工 |

**Gemini 的输出止于 `curate/staging/LLM-T*.tsv`。** 不碰正式源，不碰构建管线，不碰 IME 仓库。

---

## 附录：与 v1 方案的差异（作废内容，仅留痕）

| 项 | v1（作废） | v2（本版） |
|---|---|---|
| 执行仓库 | `taishenIME` 的 `tmp/` | `taishen-dict` |
| 去重基准 | IME 的 `resources/*.db` | DICT 的 `output/*.db` + `curate/common_dict.txt` |
| 过滤判据 | 自创形式规则 | 复用 `tools/FILTER_PROMPT.md` 语义判据 |
| 产出 | 自创 `final.txt` | `curate/staging/LLM-T*.tsv`（对齐现有 5 列） |
| 类别 | 20 个语义域（日常动作/食物/情绪…） | 6 个「该收未收」类型（对齐筛选判据） |
| 目标 | 净增 15 万 | 首批 accept 2 万，人工可用率 ≥ 80% |
| 频次 | 400 | 60（与 L1-low 同量级） |
| 已踩坑 | 未提及 | 明确写入 L1-low 29 万条的失败教训 |
