# 词表扩张基线（v3 执行前，2026-11-28）

> 用途：v3「LLM 模拟人工录入」执行完成后的对比基准。
> 采集脚本：`tmp/dict-baseline.py`

---

## 一、词库现状（`taishen-dict/output/`）

| 库 | 表 | 词数 | 备注 |
|---|---|---:|---|
| system_dict | system_dict | 371,811 | 主词表（简体）|
| system_dict | system_dict_trad | 18,669 | 繁体原文 |
| domains | domain_words | 176,620 | 领域词 |
| common | common_words | 2,619 | 人工精选高频 |
| **三库并集** | — | **528,717** | **v3 去重基准** |

`curate/extra_words.txt` 现有条目：**9,597**（v3 新增词的落点）

## 二、按词长分布（system_dict）

| 长度 | 词数 | 占比 |
|---:|---:|---:|
| 1 字 | 7,322 | 2.0% |
| 2 字 | 115,430 | 31.1% |
| 3 字 | 137,619 | 37.1% |
| 4 字 | 92,349 | 24.9% |
| 5 字 | 12,212 | 3.3% |
| 6 字 | 5,650 | 1.5% |
| 7 字 | 451 | 0.1% |
| 8 字 | 94 | 0.0% |
| 9 字 | 40 | 0.0% |
| 10 字 | 10 | 0.0% |
| 11 字 | 3 | 0.0% |
| **合计** | **371,180** | 100% |

**v3 目标词长分布**：2 字约 60%、3 字约 30%、4 字约 10%。

## 三、领域分布（`domains.db`，全部领域）

| 领域 | 词数 |
|---|---:|
| thuocl_diming | 37,830 |
| thuocl_animal | 16,702 |
| thuocl_poem | 13,210 |
| thuocl_medical | 12,971 |
| thuocl_it | 10,200 |
| thuocl_history | 9,628 |
| thuocl_food | 7,950 |
| thuocl_law | 5,607 |
| biology | 5,118 |
| medical | 4,588 |
| conversation | 4,350 |
| art | 4,278 |
| astronomy | 4,243 |
| chemistry | 4,128 |
| economics | 3,323 |
| food | 2,813 |
| literature | 2,672 |
| math | 2,401 |
| geography | 2,035 |
| computer | 1,946 |
| thuocl_caijing | 1,823 |
| law | 1,807 |
| physics | 1,774 |
| sport | 1,725 |
| modern | 1,696 |
| thuocl_car | 1,545 |
| history | 1,513 |
| philosophy | 1,460 |
| psychology | 1,327 |
| agriculture | 1,083 |
| military | 970 |
| game | 863 |
| meteorology | 804 |
| proper_noun | 702 |
| thuocl_chengyu | 552 |
| network_slang | 213 |
| computer_extra | 195 |
| sci_extra | 195 |
| idiom | 192 |
| forum_slang | 188 |
| **合计** | **176,620** |

## 四、拼音音节基准

| 来源 | 数量 | 可用性 |
|---|---:|---|
| `system_dict.pinyin` 直接 `split("'")` | 29,039 | ❌ 不可用（含整串无分隔值）|
| 再过滤长度 ≤6 | 1,804 | ⚠️ 仍混入双音节连写（`bailan` = bai+lan）|
| **pypinyin 自举**（扫 CJK 基本区） | **410** | ✅ **推荐** |

> ⚠️ **数据质量**：`system_dict.pinyin` 格式不统一——多音节词有的带分隔（`zhe'ge`），有的整串连写（`guoyouyinhang` / `bailan`）。
> 因此音节校验**不要从 `system_dict.pinyin` 提取**，用 pypinyin 自举：

```python
from pypinyin import lazy_pinyin
hanzi = [chr(c) for c in range(0x4E00, 0x9FA6)]
valid = {s for s in lazy_pinyin(hanzi) if s and s.isascii() and s.isalpha()}
```

## 五、IME 侧同步产物（`taishenIME/resources/`）

| 库 | 词数 |
|---|---:|
| system_dict | 371,811 |
| domains | 176,620 |
| common | 2,619 |

> IME 侧是 `sync_to_ime.py` 的同步产物，**v3 不改这里**，只用于确认同步链路基线。

## 六、引擎回归基线（2026-11-28 实测，严格模式默认启用）

| 指标 | 基线值 | 门槛 |
|---|---:|---|
| 负例 T1-OOV | **0.1%**（4 / 4313） | ≤ 0.5%（不升） |
| 负例 T5-OOV | 1.0% | 观察项 |
| 正例多字 Top-1 | **64.4%** | ≥ 64.4% |
| word/full 多字 Top-1 | 98.3% | ≥ 98.3% |
| word/mixed Top-1 | 86.4% | ≥ 86.4% |
| word/initial Top-1 | 45.0% | 观察项 |
| `exam` | **274/290** | ≥ 274 |
| 正例总 Top-1 | 62.5% | 观察项 |

复跑命令：

```powershell
cd E:\AllinDeepSeek\taishenIME
cargo run --release --manifest-path engine/Cargo.toml --example corpus_eval
cargo run --release --manifest-path engine/Cargo.toml --example exam
```

## 七、v3 完成后的对比方式

| 检查项 | 怎么查 |
|---|---|
| 词库净增 | 重跑本脚本，对比「三库并集」与「按词长分布」 |
| 新增词质量 | 抽查 `curate/staging/LLM-*.tsv` 的 accept 行 |
| 是否污染 | 对比「六、引擎回归基线」每一项 |
| 同步链路 | 对比「五、IME 侧同步产物」词数 |

**判定：第六节任一指标退化，即回滚该批词。**
