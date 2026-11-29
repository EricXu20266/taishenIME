# 泰深自建语言模型 — 多域语料数据源卡片与合规隔离台账（G2-R）

> **文档定位**：按 [LM-HANDBOOK-2026-11-29.md](LM-HANDBOOK-2026-11-29.md) §3.2「数据源卡片制度」记录 G2-R 阶段各域语料的公开来源、许可证义务、原始压缩包指纹、清洗流水线规则、产出规格、去污染与质检结果，以及商业化物理隔离边界。
>
> **脱敏约束**：严格遵守公开仓库脱敏红线，文中统一使用 `<项目根>` 占位，不出现任何本机绝对路径、私密数据库路径、表名或字段名；严格区分 `【实测】` / `【代码实证】` / `【算术】`。

---

## 一、许可证分级与物理隔离策略

G2-R 阶段共接入三个公开中文语料域，其中开源宽松许可与传染性许可（`share-alike`）在文件落盘、n-gram 构建、memmap 训练目录及 GPU 实验槽位四个层级保持严格物理隔离：

| 域标识 | 数据来源 | 许可证 | Share-Alike 传染性 | 语域定位与角色 | 使用范围与边界 |
|---|---|---|---|---|---|
| `lccc` | `LCCC large`（清华开源大型清洗中文对话语料） | **`MIT`** | 否（`false`） | 开放域日常口语对话（短轮次、生活化聊天表达） | **主线可用**：`B2_multi` 与 GPU 正式候选槽位 `E1`–`E3` |
| `c4` | `C4` 中文子集前 20 分片（`c4-zh.tfrecord-00000..00019`） | **`ODC-BY`** | 否（`false`） | 现代中文网页散文（新闻/专栏/百科/日常叙事，已做强反 SEO 与散文纯化） | **主线可用**：`B2_multi` 与 GPU 正式候选槽位 `E1`–`E3` |
| `wiki` | 中文维基百科 50 万页分片（`corpus_500k`）+ 社区论坛语料（`nga_corpus.txt`） | **`CC-BY-SA-4.0`** | **是（`true`）** | 百科书面骨架与少量社区长句（G2 已实测单域饱和） | **物理隔离科学对照**：仅用于 `B2_multi_wiki` 与 `E4_all_d192`，**严禁混入可商用发行权重** |

> **关键隔离保障【代码实证】**：清洗流水线 `<项目根>/tools/lm_train/clean_corpus.py` 强制按域输出到独立文件（`lccc.txt` / `c4.txt` / `wiki.txt`）；训练入口 `train.py` 与打包脚本 `pack_train_kit.py` 以目录名显式选择组合，`E1_open_d192` / `E2_open_d256` / `E3_open_d192_l4` 仅加载 `lccc` + `c4`。

---

## 二、多域清洗与去污染汇总总览【实测】

清洗流水线由 `<项目根>/tools/lm_train/clean_corpus.py` 统一执行，落盘于 `<项目根>/tmp/lm_corpus_clean/`（受 `.gitignore` 覆盖，不入库），统计汇总来自 `<项目根>/tmp/lm_corpus_clean/clean_manifest.json`（含 `c4` 二轮散文纯化 `--merge-manifest` 后的最终口径）：

1. **统一基础设施【代码实证】**：
   - 字符与编码归一：UTF-8 解码，HTML 实体反转义（`html.unescape`），Unicode NFKC 归一，去除不可见控制符、零宽字符，ASCII 多空白折叠，保留 `\ufffd` 损坏字符整行丢弃。
   - 简繁过滤：基于高频繁体特征字集合 `TRAD_CHARS` 按域设阈值剔除繁体句/页（防止词表 `<unk>` 与简繁混淆）。
   - PII 隐私脱敏：正则匹配并整行丢弃手机号（`1[3-9]\d{9}`）、18 位身份证号、邮箱、URL（`http(s)://` / `www.`）、400/800 与固定电话。
   - 反赌博/黑帽 SEO 关键词：命中 `SPAM_KW_RE` 或恶意后缀域名（`URL_HOST_BAD_RE`）整行/整篇丢弃。
   - 跨行近似去重：64 MB（`67,108,864` 字节）4 哈希位向量布隆过滤器 `BloomDedup`（实测 `items_added=575,524`，`duplicates_found=4,424` 对应最终重跑合并统计；单域统计见下表 `lines_deduped`）。
   - 零泄露去污染：`Decontaminator.default()` 加载自 `dev` / `blind` / `exam` 黑名单（6-gram **`3,245`** 条、`<6` 字短句精确 **`74`** 条），命中即整行剔除。

2. **三域清洗与 memmap 产物对比【实测】**：

| 域 | 原始体量 | 清洗后文件大小 | 清洗后 `lines_kept` | 清洗后 `chars_kept`（汉字） | 去污剔除（清洗 / prepare） | memmap `train_spans / train_tokens` | memmap `val_spans / val_tokens` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `lccc` | `607,605,643 B` (`.jsonl.gz`) | `1,168,313,285 B` (`1.09 GiB`) | `11,702,618` | `336,860,898` | `262,247` / `0` | `36,566,503` / `308,518,108` | `182,531` / `1,539,117` |
| `c4` | `1,395,819,939 B` (20 `.json.gz`)【算术】 | `272,808,586 B` (`260.2 MiB`) | `571,240` | `80,465,517` | `17,678` / `0` | `5,830,485` / `69,617,935` | `29,478` / `352,554` |
| **开放商用合集 (`lccc+c4`)** | **`2,003,425,582 B`**【算术】 | **`1,441,121,871 B`**【算术】 | **`12,273,858`**【算术】 | **`417,326,415`**【算术】 | `279,925` / `0`【算术】 | **`42,396,988` / `378,136,043`**【算术】 | **`212,009` / `1,891,671`**【算术】 |
| `wiki`（隔离对照） | `835,806,987 B` (`.txt`)【算术】 | `362,107,375 B` (`345.3 MiB`) | `10,290,299` | `117,199,949` | `28,491` / `0` | `6,513,918` / `77,824,214` | `32,717` / `391,063` |
| **全量对照 (`lccc+c4+wiki`)** | **`2,839,232,569 B`**【算术】 | **`1,803,229,246 B`**【算术】 | **`22,564,157`**【算术】 | **`534,526,364`**【算术】 | `308,416` / `0`【算术】 | **`48,910,906` / `455,960,257`**【算术】 | **`244,726` / `2,282,734`**【算术】 |

> **统一词表对齐【实测】**：三域 memmap 全部使用同一份封闭基础汉字词表 `<项目根>/tmp/lm_runs/g2r/data/vocab.json`（`vocab_size = 7,396`，`vocab_sha256 = 31af62ca2ddecc456d284359f1b81ed20a8a947669d7dc78db5a921d0187945d`，文件字节 SHA256 `50322880cdbccaae7836cb9f035c644cb897cacea7e71ced24a56fb0e0918959`），且全部经二次去污验证（`decontamination.lines_removed_total = 0`）。

---

## 三、分域数据源卡片明细

### 3.1 数据源卡片 #1：`lccc`（LCCC large 对话语料）

- **来源与获取路径**：公开中文对话数据集 `LCCC large`（经 `hf-mirror.com` 下载后流式校验 gzip 完整，无任何解压错误），原包单文件存放于 `<项目根>/tmp/lm_corpus_raw/lccc_large.jsonl.gz`。
- **许可证**：`MIT`（无 share-alike 条款，可商用）。
- **原始指纹【实测】**：
  - 文件名：`lccc_large.jsonl.gz`
  - 体积：`607,605,643` 字节
  - SHA256：`0eaf3b39e1f54c414c3c75a8319f89c8a98b4bc6f91913b051a0b849e7d3326f`
- **专项清洗规则【代码实证】**：
  - 逐行解析 JSON 轮次数组；因为 LCCC 原始词间已分好空格，先合并全部空白还原连续汉字字符串；
  - 跳过含 `\ufffd`、含 `TRAD_CHARS`、命中 `SPAM_KW_RE`、命中 PII 或 `<2` 汉字的轮次；
  - 同一对话留存轮次用全角句号 `。` 拼接（保留话轮语义连贯并支持后续按标点切 span），总汉字 `<4` 丢弃；
  - 经 `Decontaminator.default()` 与 `BloomDedup` 后写出。
- **清洗流水线精确计数【实测】**：
  - `dialogs_scanned`: `12,007,759`（`dialogs_json_err`: `0`）
  - `turns_scanned`: `32,888,775`
  - 轮次过滤：`bad_char=0`, `trad=11,019`, `spam=20,280`, `pii=2,697`, `short=197,794`；对话过短跳过 `13,083`
  - 去污染与去重：`lines_removed_6gram=5,107`, `lines_removed_exact=257,140`, `lines_deduped=29,811`
  - **产出**：`lccc.txt`（`1,168,313,285` B，SHA256 `1dee16b1f224172e2524d5e7645eb25360d19115163b3db40deb974eebda0609`），`lines_kept = 11,702,618`，`chars_kept = 336,860,898`
- **清洗后抽检【实测】**：全量扫描 `repl=0, spam=0, pii=0, decontam_leak=0`；随机 30 行抽样 100% 为干净日常中文对话。
- **memmap 配置与产出【实测】**（`<项目根>/tmp/lm_runs/g2r/data/lccc/`）：`min_span_len=4, val_ratio=0.005, max_unk_ratio=0.1`；`spans_skipped_short=11,457,134`, `spans_skipped_unk=28,748`, `train_spans=36,566,503` (`308,518,108` tok, `16,562` unk), `val_spans=182,531` (`1,539,117` tok, `86` unk)。

---

### 3.2 数据源卡片 #2：`c4`（C4-zh 网页散文纯化版）

- **来源与获取路径**：公开多语言网页语料 C4 中文子集（`allenai/c4` 中文分片前 20 片 `00000`–`00019`，经 `hf-mirror.com` 下载，gzip 20/20 全量无错），原始包存放于 `<项目根>/tmp/lm_corpus_raw/`。
- **许可证**：`ODC-BY`（无 share-alike 条款，可商用）。
- **专项清洗规则（含二轮散文纯化收紧）【代码实证】**：
  - **文档级漏斗**：① URL 不含恶意垃圾后缀（`URL_HOST_BAD_RE`）且无 `\ufffd`；② `_is_c4_prose_doc` 要求前 4,000 非空字符 `>=64`、汉字占比 `>=0.55`、含 `>=10` 字连续汉字串；③ 前 4,000 字 `trad_share <= 0.03`、`FREQ20` 高频汉字占比 `>= 0.08`（专项拦下伪装正常汉字比的站点导航与关键词堆砌站）；④ 未命中 `SPAM_KW_RE` 与 `_is_c4_title_spam`；⑤ 句末标点（`[。！？]`）密度：`punct_cnt >= 1` 且 `punct_cnt * 400 >= doc_hanzi`；
  - **标题剥离与行级纯化**：强制丢弃网页首行 `<title>`（及紧跟的完全重复标题行）以切断站群 SEO 标题注入；留存段落行要求 `len >= 15`、不含 `_`、含句末标点、不命中网页模板关键词 `BOILERPLATE_LINE_RE`、`|<3` 且 `><3`、无 PII/spam、汉字 `>=10` 且密度 `>=0.55`、`trad_share <= 0.02`、`ln_ch>=40` 时 `freq20 >= 0.06`；单文档净留存汉字 `<40` 整篇丢弃；经 `Decontaminator.default()` 与 `BloomDedup` 后落盘。
- **清洗流水线精确计数【实测】**：
  - `docs_scanned`: `1,065,279`（`docs_json_err`: `0`）
  - 文档级淘汰：`bad_char_or_url=86,232`, `not_prose=276,744`, `trad=54,977`, `low_freq20=370,886`, `spam_or_title=134,669`, `punct_sparse=17,397`, `too_short_after_clean=11,962`（文档留存仅约 `10.55%`【算术】，精度优先）
  - 行级去污与去重：`lines_removed_6gram=4,870`, `lines_removed_exact=12,808`, `lines_deduped=4,424`
  - **产出**：`c4.txt`（`272,808,586` B，SHA256 `04136005dc2d72a1e9dd98309ffb31977e610643d97e12d2292feb881c04db0f`），`lines_kept = 571,240`，`chars_kept = 80,465,517`
- **清洗后抽检【实测】**：全量扫描 `spam=0, pii=0, decontam_leak=0, repl=7`（来自残余 `&...` HTML 编码解码）；30 行人工抽检几乎全部为流畅现代散文/新闻/技术述评（仅样本 `[18]` 残余 1 条极短数字彩名碎片，已判定可接受并锁定为最终版）。
- **memmap 配置与产出【实测】**（`<项目根>/tmp/lm_runs/g2r/data/c4/`）：`min_span_len=6, val_ratio=0.005, max_unk_ratio=0.1`；`spans_skipped_short=3,332,922`, `spans_skipped_unk=6,680`, `train_spans=5,830,485` (`69,617,935` tok, `5,528` unk), `val_spans=29,478` (`352,554` tok, `23` unk)。
- **原始 20 分片明细【实测】**：

| 分片文件 | 字节数 | SHA256 |
|---|---:|---|
| `c4-zh.tfrecord-00000-of-01024.json.gz` | 70,106,866 | `b58e2bfa1b5319623877a479525affdab7e0e01c26216a7bc2f6c02ec2cca027` |
| `c4-zh.tfrecord-00001-of-01024.json.gz` | 70,306,530 | `112ba91bb1ff75d45d948245059d0879cf62d63d0a822cc7eacecc573cbaafc1` |
| `c4-zh.tfrecord-00002-of-01024.json.gz` | 69,323,817 | `3bdb2f59c24ee7443c15711549e95b75345b27f882bbfd02363e3ea67b4beeac` |
| `c4-zh.tfrecord-00003-of-01024.json.gz` | 69,409,850 | `c3fe7d3e1acf88e9d1a3db5b48eea6a3fae8d709605c2c61f74668def7ed342f` |
| `c4-zh.tfrecord-00004-of-01024.json.gz` | 70,239,508 | `1b0216f5fe15d3ea96942e184f8f54e7ef99b52994dee497295f33490bda0810` |
| `c4-zh.tfrecord-00005-of-01024.json.gz` | 69,705,586 | `4fc271d4eb3fa52ce302ab238109f95ad692027723f3c68409c7ac53308c2244` |
| `c4-zh.tfrecord-00006-of-01024.json.gz` | 69,995,256 | `a905de91b2a816293c5f49e1a6409c34b5e0ae296ef3383d3c27120217d85218` |
| `c4-zh.tfrecord-00007-of-01024.json.gz` | 69,624,235 | `c0492c1d06b601db00668df2502cb8cd1f4b5e352b49a499a4e2495a6ffcae80` |
| `c4-zh.tfrecord-00008-of-01024.json.gz` | 70,063,292 | `5582ad62c757380d28ca13b0d8eb304baea09c2c6be6c61ee52e2f0e1715d907` |
| `c4-zh.tfrecord-00009-of-01024.json.gz` | 69,280,831 | `e9f720a4340f989461d1633d42d167b721acb91d223a896df77a6a3115eac950` |
| `c4-zh.tfrecord-00010-of-01024.json.gz` | 69,998,307 | `78f1df017ba98e464ca135bd64c68c38293ce51dcdebe904facfe2a9373f0f4c` |
| `c4-zh.tfrecord-00011-of-01024.json.gz` | 69,322,785 | `5e96eb09d9177f51628d9c24f230e9caf3b591611609485181f18ee80bcf01b0` |
| `c4-zh.tfrecord-00012-of-01024.json.gz` | 69,930,560 | `3423347fe1601ce0a9f13d05a926e402df5fc74b8cd370fb7469cb3fc866301e` |
| `c4-zh.tfrecord-00013-of-01024.json.gz` | 70,058,010 | `01f216e77903a2c4298c6908d391bce8efdd4717e5e45a6529495e4c0b4ae2c8` |
| `c4-zh.tfrecord-00014-of-01024.json.gz` | 69,598,350 | `611d97507861fe9f6500c179175558b41fd43a8b85286746ef78d9721b59236d` |
| `c4-zh.tfrecord-00015-of-01024.json.gz` | 69,879,946 | `4955dafc84cac174fc2e71dd3e2506689e506556abf0c20b5dde8c28a70c5393` |
| `c4-zh.tfrecord-00016-of-01024.json.gz` | 69,948,288 | `04101c8649eff3b13106b06bcaa90c9b78cdc9e9659d626a62ba673cfea405e5` |
| `c4-zh.tfrecord-00017-of-01024.json.gz` | 70,015,516 | `0b612ceb82d5f824482b3be6e4def4f6494bec96c8dced79b458b60e25fb645b` |
| `c4-zh.tfrecord-00018-of-01024.json.gz` | 69,583,892 | `6eb1266e166b2d34a0e248642729f8968331238fec9981caf3c55724795b1a34` |
| `c4-zh.tfrecord-00019-of-01024.json.gz` | 69,428,514 | `929520c5795caea9e217e266315eb6a6a3a39faeb8589038101dd899681ffe19` |

---

### 3.3 数据源卡片 #3：`wiki`（物理隔离科学对照语料）

- **来源与用途**：既有的 `corpus_500k` 13 个分片与 `nga_corpus.txt`（G0–G2 所用原始底座文本，位于仓库外本地语料盘，路径已在 manifest 剥离仅留相对文件名）。
- **许可证与隔离**：`CC-BY-SA-4.0`（`share_alike=true`），**物理隔离于独立 `wiki.txt` 与 `data/wiki/`，仅用于 `B2_multi_wiki` 与 GPU 对照实验 `E4_all_d192`，禁止用于任何产品级分发模型权重**。
- **专项清洗规则【代码实证】**：
  - 命中 `WIKI_JUNK_KEYWORDS`（已删除/侵犯版权/已上载/空白之前/重定向/消歧义/参考文献/外部链接/维基百科等）整行剔除；
  - 孤立日期残桩过滤：扣除「年/月/日」三字后有效汉字 `<6` 整行剔除（实测一次性清除了 2,285.8 万行维基条目日期碎片）；
  - `trad_share > 0.03` 与 PII 整行过滤；随后经 `Decontaminator.default()` 与 `BloomDedup`。
- **清洗流水线精确计数【实测】**：
  - `lines_scanned`: `40,294,047`
  - 过滤计数：`junk=106,750`, `date_stub=22,858,723`, `trad=5,801,263`, `pii=24`, `short=100`
  - 去污与去重：`lines_removed_6gram=28,456`, `lines_removed_exact=35`, `lines_deduped=1,208,397`
  - **产出**：`wiki.txt`（`362,107,375` B，SHA256 `5fc1f5a11bee91755451560417480a213374682f25e6e336ef8f80d6e4974361`），`lines_kept = 10,290,299`，`chars_kept = 117,199,949`
- **清洗后抽检【实测】**：全量扫描 `repl=0, pii=0, decontam_leak=0`。
- **memmap 配置与产出【实测】**（`<项目根>/tmp/lm_runs/g2r/data/wiki/`）：`min_span_len=6, val_ratio=0.005, max_unk_ratio=0.1`（因已在 `clean_corpus.py` 清洗，不再重复启用 `--clean-wiki`）；`spans_skipped_short=9,748`, `spans_skipped_unk=3,756,957`, `train_spans=6,513,918` (`77,824,214` tok, `364,114` unk), `val_spans=32,717` (`391,063` tok, `1,755` unk)。
- **原始 14 个文本源指纹【实测】**：

| 相对源文件名 | 字节数 | SHA256 |
|---|---:|---|
| `corpus_500k/corpus_000.txt` | 67,118,311 | `d8bf5f63ab201228d42e0f60cff3a4de740c1309bcb5a046ed0a9da17df4bf94` |
| `corpus_500k/corpus_001.txt` | 67,127,784 | `dc7586d274a384130255cad3e59ecc9b779bcc7af07093d9b1ade792af5c643d` |
| `corpus_500k/corpus_002.txt` | 67,125,946 | `8516f3bd4d2ca66ec8f4dfc1ae78a1e2f406ac3d230389122f353850779ef9c1` |
| `corpus_500k/corpus_003.txt` | 67,120,158 | `2ef5d20b41f573e08be40e319bccb141048d2b034af9c9a0dc74ed1ac6c86cbc` |
| `corpus_500k/corpus_004.txt` | 67,121,010 | `68e6f89af2aa43f1a4a5128c08558cc88d98e0e417f4e91361da1f75dd35186d` |
| `corpus_500k/corpus_005.txt` | 67,155,750 | `8a07064c81badf85da76109ad18c9b32f04716d3439f32d75ee6b1ae83c57e9f` |
| `corpus_500k/corpus_006.txt` | 67,124,663 | `2e248af605e14a286d318591a2fb55db60a9521309ee6b8df089c0251e699454` |
| `corpus_500k/corpus_007.txt` | 67,130,047 | `b90e84474f173cb99ae09667d7d90ae657da33fd62d6648d13695f8bd2f392ff` |
| `corpus_500k/corpus_008.txt` | 67,125,204 | `d9d16e6fcd3a19553f1d225736501bdc7fa0500c4878929a115eaf6d31e8355f` |
| `corpus_500k/corpus_009.txt` | 67,129,151 | `a89c609f695763e740a60d16e0db597d15c0b9811c28724a16196060a9dde0ab` |
| `corpus_500k/corpus_010.txt` | 67,128,237 | `0e84238ee69b33d17dd91a58800da4935a11ff6e60a029727fb9d7002021f518` |
| `corpus_500k/corpus_011.txt` | 67,133,415 | `49c695991f4db120aaafd09f22103a9396b2f01256e6bbb4392356e86f237b67` |
| `corpus_500k/corpus_012.txt` | 29,157,816 | `ab55d3927aac918567e8c8c056425979dbee5646c03a9c379143315e539298e2` |
| `nga_corpus.txt` | 1,109,495 | `05555b3e46f2cd43b9892f1912171cd4697b075762f0c44ac22411e972c1881c` |
