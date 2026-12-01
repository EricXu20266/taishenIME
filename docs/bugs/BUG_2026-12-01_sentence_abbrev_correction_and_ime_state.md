# 整句混拼污染、纠错准入与跨 IME 状态回写 — 缺陷与机制任务单

> 日期：2026-12-01
> 基线版本：`v0.1.97`（G5 Dogfood 中，`tuning.json` 已开 `neural_lm_weight=1.2`）
> 状态：**已审计，最终方案已定，待实施**（本文档为开发任务依据，未改代码）
> 关联：`docs/engine/LM-DELIVERY-TRACKER.md`（M13 / M14）
> 修订：2026-12-01 审计版（v2）。初版根因有多处与代码不符，已按源码与本地探针逐条更正，见第〇节。

---

## 〇、审计结论（v2 新增）

### 审计方法

- 逐条对照初版引用的源码行（`sentence.rs` / `dictionary/mod.rs` / `lib.rs` / `tsf_*.cpp` / `tsf_contracts.h`）。
- 本地探针复现：`TS_SENTENCE_DEBUG=1 cargo run --release --example probe_sentence`、`probe_candidates`，以及直接查询 `resources/system_dict.db`。

### 初版结论勘误表

| 项 | 初版说法 | 审计结果 | 影响 |
|---|---|---|---|
| P0-1 根因 | 单字母 `a` 走 `combo_match` 的 `input.len()==1` 分支 → `a→an` | **不成立**。`char_graph` 对单字 `a/o/e` 已禁止走混拼通道（`sentence.rs:1233-1237`），`abbrev_span_candidates` 对 1 字节 key 也在 `combo_match` 前提前返回（`dictionary/mod.rs:3785`）。真实路径是 `zhjuhu`→这句话 + `aquan`→安全 | 初版主修方案改不到真实路径，**无效** |
| P0-1 「跨字数扩展」 | 错误路径比正确路径少 1 字 | **相反**。「这句话安全不是」7 字，「这句话全部是」6 字。错误路径胜在拿到了「这句话」三字词边，不是字数少 | 修复方向需改为「音节边界偷字」 |
| P0-1 未验证项 1 | 首选被压制未能本地复现 | **已复现**：无前文输入 `zhjuhuaquanbushi`，首选即「这句话安全不是」，正确句不在前 3 | 升级为确定的首选错误 |
| P0-2 根因 | 同进程其他 IME 改 compartment，泰深 `OnChange` 回写覆盖 | **证据不足**。TSF 中同一线程同一时刻只有一个键盘 TIP 处于激活态，thread-manager compartment 及其 sink 均为线程级；DLL 被进程加载 ≠ 在 A 窗口线程中激活。另发现 3 处**确定存在**的状态写入缺陷（见第三节） | 方案改为「确定缺陷先修 + 埋点二分定位」 |
| P1-1 根因 | `COMPLETION_TAKE=5` 导致补全挤占 | **次因**。主因是词库缺词：`system_dict` 中**没有「都会」**，且「都会区」误标 `dou'hui'qu`（应为 `du'hui'qu`）。`douhui` 无 2 字精确词，补全自然占满前 3 | 主修在 taishen-dict，引擎侧为兜底 |
| P1-2 现状 | 判断依据只有「末键是数字」 | **不完整**。另有编辑会话实时读取光标前字符的兜底（`tsf_composition.cpp:181-225` `IsCharBeforeCaretAsciiDigit`） | 新规则需同时改两条路径 |
| P1-2 期望 | 感叹号/问号应为中文 | **已是现状**。`DigitFollowHalfWidthPunct` 只覆盖 `.` `,` `:`，`!` `?` 本就走中文 | 范围收窄为 `.` `,` `:` |
| P1-2 方案 | 第二个小数点起改中文句号；且要求 `1.23.6` 不退回全角 | **自相矛盾**，并会直接打破已有回归 `test_ascii_mode` STEP15（`1.23.6. 6.2`）及发布说明承诺的版本号 `0.1.96` | 改为「只有 `.` 在数字后保半角，其余标点一律中文」，不做延迟判定（见第五节） |
| P2-1 样例 | `diaojiao` 生成「调教」 | 成立。词库只有 `tiao'jiao 调教`；当前 `diaojiao` 前 5 为「调角/吊脚/吊脚楼/吊角楼/调」。同时发现 `douhui`（都 dōu/dū）是同一类多音字缺陷 | 多音字表应同时覆盖「缺读音」与「误读音」两类 |

### 最终优先级（审计后）

| 编号 | 问题 | 优先级 | 状态 |
|---|---|---|---|
| P0-1 | 混拼段长上限 + 音节截断导致「音节边界偷字」，首选错误 | P0 | **根因确认，已本地复现** |
| P0-2 | 切回其他输入法后出现「特殊输入状态」 | P0 | 根因未确认；3 处确定缺陷待修 + 埋点 |
| P1-1 | `douhui` 补全占满首屏 | P1 | **根因确认：词库缺「都会」** |
| P1-2 | 小数后 `,` `.` `:` 全半角 | P1 | 规则已定 |
| P1-3 | 切窗后首次输入，候选窗先在旧位置闪一下再到焦点 | P1 | 已定位（历史修复未覆盖兜底路径） |
| P2-1 | 多音字误读纠错机制 | P2 | 方案已定，分步实施 |

---

## 一、问题总览（原始现象）

| 编号 | 现象 |
|---|---|
| P0-1 | `zhishaowozhjuhuaquanbushi` 次选「至少我这句话安全不是」；去掉前文后首选即错误 |
| P0-2 | A 窗口使用系统自带拼音输入法、B 窗口使用泰深；B 输入后切回 A，A 的输入法「可以输入但进入特殊输入状态」 |
| P1-1 | `douhui` 首屏出现「都悔青 / 都会区 / 都会亮」 |
| P1-2 | `1.458` 后的逗号/句号给半角 |
| P2-1 | 多音字误读（如 `diaojiao`）无法得到「调教」 |

---

## 二、P0-1 混拼「音节边界偷字」

### 本地复现（审计实测）

```
probe_sentence zhjuhuaquanbushi
[graph] -24.824 [这句话|安全|不是]      ← 首选错误
        -27.993 [这句话|啊|全部|是]
        -28.635 [这句话|安全|不|是]
最终：这句话安全不是 / 这 / 着

probe_sentence zhishaowozhjuhuaquanbushi
[graph] -35.470 [至少|我|这句话|安全|不是]   ← 图内仍是错误路径最高
        -38.205 [至少|我这|句|话|全部|是]
[decode] 至少我这句话全部是(-76.32) / 至少我这句话安全不是(-79.87) / 至少我这句话全不是(-80.55)
```

有前文时 decode 重排把正确句拉回首位，错误句以 3.55 分差落在 #2；无前文时错误句直接首选。

### 真实根因链

1. `zh` 非合法音节 → `exact_clean=false` → 启用混拼伪段（`sentence.rs:1220-1256`）。
2. **段长上限**：`ABBREV_MAX_LEN = 6`（`sentence.rs:141`）。正确伪段 `zhjuhua`（7 字节）进不了混拼通道，**「这句话」三字词边无法由正确切分产生**。
3. **音节截断**：`combo_rec_slices`（`dictionary/mod.rs:6677`）允许任一音节按「音节前缀」匹配，`zhjuhu` 中的 `hu` 被当作 `hua` 的前缀 → 6 字节的 `zhjuhu` 成功读成「这句话」。
4. 被截掉的 `a` 落入下一段：`aquan` 经 `combo_match` 读成 `an|quan` →「安全」；或单独 `a` →「啊」。
5. 「这句话」+「安全」+「不是」都是高频词边且搭配好，图内分数压过只能走 `这|句|话|全部|是` 散字路径的正确句。
6. 次选保留：两条路径段边界不同、段数不多于首选，命中 `alt_split_ok`（`lib.rs:2629-2632`，`SENTENCE_ALT_SPLIT_DELTA_LIMIT=3.8`），3.55 分差得以保留。

对照：`zhishaowozhejuhuaquanbushi`（`zhe` 全拼）整串 `exact_clean=true`，不走混拼通道，问题消失——与初版对照实验一致。

### 最终方案

**主修 A：禁止「偷字截断」（`combo_rec_slices` / 混拼词边准入）**

非末段（`end < n`）的混拼伪段，若其最后一个音节以「含元音的严格前缀」P 匹配目标音节 S，且 `P + input[end]` 仍是 S 的前缀，则拒绝该词边。

- 语义：用户显然在继续打这个音节（`hu`+`a`=`hua`），段边界不能切在音节中间。
- 不受影响：声母简拼（`nim`→你们，`m` 是声母）、完整音节、末段半音节补全（`end == n`，用户尚未打完）。
- 实现：`seg_words(cache, seg, true)` 返回结果时附带「末音节匹配类型」，或在 `char_graph` 中对非末段混拼词边追加一次 `S.starts_with(P + next_char)` 检查；不改 `combo_match` 的公共语义（其他 12 处调用保持不变）。

**主修 B：段长上限与词典侧对齐**

`ABBREV_MAX_LEN` 由 6 提升到 8（与 `dictionary::ABBREV_SEG_MAX_LEN = 8` 对齐），使 `zhjuhua` 能直接产出「这句话」。

- 延迟由现有 `abbrev_budget` 兜底；须在 `lat_abbrev` / `probe_perf` 上测长串尾键 P99，超出现有门槛则只对「含 zh/ch/sh 或含元音」的 7–8 字节段放开。
- A、B 互补：只做 A，正确句退化为 `这|句|话|全部|是`（-28.77），能赢但不稳；只做 B，偷字路径仍在图内竞争。

**辅修 C：收紧 `alt_split_ok`**

增加条件 `entry.clean_coverage == top.clean_coverage`，并要求候选路径中混拼词边数不多于首选，避免「混拼更宽松」的路径借结构歧义豁免挤进 #2。

**撤销**：初版「单字母元音段禁止 `is_valid_syllable` 分支」—— 该分支在整句通道不可达，改动无收益，不做。

### 验收

- `zhjuhuaquanbushi` 首选为「这句话全部是」；`zhishaowozhjuhuaquanbushi` 及完整长串前 3 不含「安全不是」。
- 新增探针（固定集）：上述两串 + `zhishaowozhjuhuaquanbushiyicixingdeshurude`，以及同类偷字样例 `wozhdaole`、`nimzaigan`、`tamenhuai`（声母简拼不得被 A 误伤）。
- `exam` 正向零退化；`blind-2000` 全拼 Top-1 不降、简拼分层不降；混拼长串尾键 P99 不超现门槛。

---

## 三、P0-2 切回其他输入法后的「特殊输入状态」

### 审计判断

初版「同进程其他 IME 写 compartment → 泰深 `OnChange` 回写」与 TSF 模型不符：同一线程同时只有一个键盘 TIP 激活，`GUID_COMPARTMENT_KEYBOARD_OPENCLOSE` / `INPUTMODE_CONVERSION` 是 thread-manager compartment，sink 也挂在本线程。`tasklist /m` 只能说明 DLL 被加载，不能说明 A 窗口线程中泰深处于激活态。日志中无 `Deactivate`（该日志在 `debug_log` 开启时必写，且有 30s 限频的 `[FOCUSPROBE] Deactivate` ForceLog）只能说明泰深在其线程内一直激活。

**根因尚未确认**。但审计发现以下确定存在的跨实例状态写入缺陷，均可能导致其他线程/进程的输入模式被改写，应先修：

| # | 缺陷 | 位置 |
|---|---|---|
| D1 | 失焦（`OnSetFocus(pdimFocus==nullptr)`）时仍执行 `AppStateApplyRemote` 与 `SyncCompartmentsFromState`，后台实例在失焦瞬间写 compartment | `tsf_focus_caret.cpp:431-439` |
| D2 | 进程级中英记忆以 **前台进程名** 为键（`UpdateProcAsciiMemory` → `GetForegroundProcessName`）。后台实例（`OnChange` / `InitCompartments` / 失焦回调）执行时前台已是 A，结果把 B 的状态记到 A 名下，A 下次激活泰深时读到错误状态 | `app_state.cpp` `UpdateProcAsciiMemory` / `AppStateGetAsciiRemote` |
| D3 | 配置热加载在所有激活实例中执行 `ApplyConfig → SyncCompartmentsFromState`，与焦点无关；B 中切换标点/全半角落盘后，所有进程内的泰深实例同时写各自线程的 compartment | `tsf_text_service.cpp:496-509` |
| D4 | `Deactivate` 只 `Unadvise`，不恢复 compartment；泰深写入的 `NATIVE|SYMBOL` / `FULLSHAPE` 位残留在线程上，同线程下一个激活的 TIP 可能读到该值启动 | `tsf_text_service.cpp:403-465`、`tsf_contracts.cpp:324-345` |
| D5 | 全角状态 `g_fullWidth` 是进程级静态变量，而中英状态是实例级，同进程多线程（explorer）下状态口径不一致 | `tsf_keyevent.cpp:103-105` |

### 最终方案

1. **D1**：`OnSetFocus` 在 `pdimFocus == nullptr` 时只做 `HideCandidateUi` 与上下文释放，直接返回，不读写 app 记忆与 compartment。
2. **D2**：app 记忆读写只在「本线程持有焦点」时进行（`m_pFocusContext != nullptr` 且 `GetForegroundWindow` 的线程 == `GetCurrentThreadId()`）；否则跳过。键改为本进程映像名，不再用前台进程名。
3. **D3**：配置热加载对非焦点实例只更新内存状态，不调用 `SyncCompartmentsFromState`；在下次获得焦点时再同步。
4. **D4**：`InitCompartments` 中写入前快照原值；`Deactivate` 时若当前值仍等于泰深最后一次写入值，则恢复快照（不等于说明已被他人修改，不动）。
5. **防御**：`OnChange` 入口用 `ITfInputProcessorProfileMgr::GetActiveProfile(GUID_TFCAT_TIP_KEYBOARD)` 校验当前激活 TIP 是否为泰深 CLSID，不是则直接返回。代价低，与根因无关也应保留。
6. **D5**：本轮不改（改动面大），记入技术债；`g_fullWidth` 改为实例级状态另开任务。
7. **埋点**（`[IMESTATE]` ForceLog，限频）：所有 compartment 写入点记录 `pid / tid / 是否持焦 / 前台 hwnd 所属 pid-tid / GUID / 旧值→新值 / 调用来源`，`OnChange` 记录收到的值。

### 定位步骤（修复前后各做一遍）

1. 记录系统设置「允许我为每个应用窗口使用不同的输入法」开/关两种状态。
2. 分三组复现：A/B 不同进程；A/B 同一 Electron 进程（单 UI 线程）；A 为 explorer 搜索框。
3. 每组再做一次「结束 `taishen_server.exe` 后复现」以排除服务端。
4. 以 `[IMESTATE]` 日志确认 A 线程 compartment 是否被泰深改写：若有 → D1–D4 覆盖；若无 → 非泰深写入，转查其他输入法自身的跨窗口状态同步，并在文档中关闭本项。

### 验收

- 三组复现路径下，A 窗口中/英、全/半角、标点状态与切换前一致。
- `[IMESTATE]` 日志中不存在「非持焦实例写 compartment」记录。
- `exam`、TSF 冒烟与 `test_ascii_mode` 全通过。

---

## 四、P1-1 `douhui` 补全占满首屏

### 审计实测

```
probe_candidates douhui
都悔青(Completion) / 都会区(Completion) / 都会亮(Completion) / 都(Dictionary) / 斗(Dictionary)
```

`system_dict` 查询：无「都会」词条（两种读音均无）；`dou'hui'qing 都悔青`、`dou'hui'qu 都会区`（**读音错误**，应为 `du'hui'qu`）。

### 根因

1. **主因（词库）**：缺高频副词组合「都会（dōu huì）」，`douhui` 没有任何 2 字精确词，`exact_saturated=false`，补全被允许并按词频插入首位区域。「都会区」读音误标又额外贡献一条错误补全。
2. **次因（引擎）**：2 音节无精确词时，整句兜底「都|会」未能进入首屏；补全一次最多 5 条（`COMPLETION_TAKE=5`，`lib.rs:3498`）且对已在列的前缀扩展候选只改身份（`lib.rs:3507-3517`），单纯下调 TAKE 不能减少已在列的补全。

### 最终方案

1. **taishen-dict（主修）**：补「都会 dou'hui」高频词；修正「都会区」为 `du'hui'qu`，并以本例为种子跑一次「都/还/长/行/重/调/得/地/着」等高频多音字的读音抽检（与 P2-1 多音字表同一管线）。同步后本仓库只读消费，禁止手改 `resources/`。
2. **引擎（兜底）**：
   - 当输入是 ≥2 个完整音节且无精确多字词时，2 音节整句兜底（强 bigram，如 `都|会`）排在补全之前；
   - 首屏（第 1 页）补全最多 1 条，且不占第 1 位（除非无任何其他多字候选）；`COMPLETION_TAKE` 降为 2；
   - 保留 `lian → 联系` 这类「单音节停顿」场景的补全能力（该场景不受上条限制影响，因为没有 2 音节整句兜底）。

### 验收

- 词库同步后 `douhui` 首选「都会」；引擎兜底在**不同步词库**的情况下也能让「都会」进入首屏前 2。
- `douhui` 首屏补全 ≤ 1 条；英文长前缀补全 `relea` / `succe` 不退化。
- `lian` 首屏仍含「联系」：**不成立**（2026-12-01 复核）。补全候选已由 `completion_candidates` 生成，但 `lian` 的 32 个精确单字占据前排，补全在候选数截断处被切掉。这是「单字优先」的既有设计，不是本轮引入；本轮不为一条与设计冲突的验收改全局 tier（会动 exam 基线）。`lian` 继续输入 `lianxi` 即可得到「联系」。
- `blind-2000` 简拼分层指标不降。

---

## 五、P1-2 数字后标点：只有小数点保半角

### 现状

- `DigitFollowHalfWidthPunct` 对 `.` `,` `:` 一律半角（`tsf_keyevent.cpp:37-50`）。
- 两条判定路径：内存标志 `g_lastCommitEndsWithDigit`（`tsf_key_sink.cpp:421-456`）+ 编辑会话读光标前字符兜底（`tsf_composition.cpp:181-225`）。
- `!` `?` 不在半角表内，数字后本就输出中文标点。

### 目标规则（以实机可观测行为为准）

| 键 | 光标前是数字/小数 | 其他位置 |
|---|---|---|
| `.` | 半角 `.`（小数点、版本号、IP） | 中文「。」 |
| `,` | **中文「，」** | 中文「，」 |
| `:` | **中文「：」** | 中文「：」 |
| `!` `?` | 中文 | 中文 |
| `+ - * / % ^` | 半角 | 半角 |

规则收敛为一句话：**只有 `.` 在数字后保持半角，其余标点一律中文**。

不区分主键盘与小键盘，合并为单一的 `.` 判定——无小键盘的用户输入小数同样落半角，不会被迫切换。

### 取舍

- `1,000` → `1，000`、`12:30` → `12：30`：不再保护千分位与时间，与目标行为一致；确需半角时切英文模式。
- `1.458` 后按 `.` 仍为半角，数字态下暂时没有句号入口（空格或切出数字态可绕过）。**已知局限，本轮不弥补**：场景小；`Shift + .` 已被「》」正常占用，不能挪用；双击替换与候选栏出口留待后续评估。

### 实现要点

1. `DigitFollowHalfWidthPunct` 只保留 `.`（主键盘 `VK_OEM_PERIOD` 与小键盘 `VK_DECIMAL`），删除 `,` 与 `:` 分支。
2. 判定输入统一为「光标前是数字且不在小数点后」，由 `IsCharBeforeCaretAsciiDigit` 提供；内存标志仅作快速路径。
3. `tryHandleRemotePunct` 与 `CommitComposition` 的 `digitFollowText` 同步为上述口径。
4. 计算符号 `+ - * / % ^` 维持透传。

### 验收

- `3.14` / `0.1.96` / `192.168.1.1` / STEP15 `1.23.6. 6.2` 保持半角。
- `1,000` → `1，000`；`12:30` → `12：30`；`1.458，` 为中文逗号；`1.458!` / `1.458?` 中文（现状保持）。
- `test_ascii_mode` STEP15 保持；新增 STEP16 覆盖「逗号/冒号中文 + 小数点半角 + 主/小键盘一致」；Chrome / Electron / Notepad++ 实机各验一遍。
- 已知局限：数字态下无法直接输入「。」，本轮不修，仅记录在案。

---

## 六、P1-3 切窗后首次输入：候选窗先错位再跳到焦点

### 现象

切换窗口后第一次输入，候选窗在别处闪一下，随后才出现在当前焦点处。

### 历史修复与失效点

- `3a9644e`「修复切窗首字候选窗错位」已修复第一分支：切窗后 `ActivateEx` 的 `GetFocus` 可能返回 `S_FALSE`、`OnSetFocus` 滞后，导致 `m_pFocusContext` 为空，取不到光标而落到鼠标位置。修复方式是 `OnKeyDown` 用 `pic` 校正焦点上下文。
- 该修复未覆盖第二分支：焦点上下文已校正，但**同步取光标全部失败时使用的 Win32 兜底**仍可能取到另一处坐标。

### 日志证据

同一 `sessionId`（同进程、同会话）的 `Show` 记录在两组坐标间跳变，间隔不到 1 秒：

```
12:20:04.159  caret=(973,849)  win=(973,874)
12:20:04.432  caret=(898,827)  win=(898,852)
12:20:05.917  caret=(913,827)  win=(913,852)
```

两组坐标 y 相差 22px，属于两个不同的光标来源交替生效。

### 根因

`engine` 侧无关，问题在 `platform/windows/src/tsf_focus_caret.cpp` 的取光标顺序：

1. `GetCaretRectFromContext` 走异步编辑会话；首次按键时尚未解析，返回非 `S_OK`。
2. `m_hasLastCaretRect` 在切窗时已被 `OnSetFocus` 清空，跳过。
3. 落到 `GetCaretRectFromGuiThread`：它用 `GetForegroundWindow()` + `GetGUIThreadInfo` 取前台线程 caret。窗口切换瞬间前台窗口可能尚未切换完成，取到的是**另一处（旧窗口或旧文本框）**的 caret，于是第一次 `Show` 错位。
4. 随后异步回调 `OnCaretRectResolved` 到达，`SendMove` 把窗口移到正确位置，形成「先闪错、后到位」。

### 修复方案

1. **宿主一致性校验**（主修）：`GetCaretRectFromGuiThread` 取到 caret 后，比对 `gti.hwndCaret` 所属窗口与当前 `m_pFocusContext` 的 active view 窗口（`ITfContextView::GetWnd`）；不一致直接返回 false，不采用该坐标。
2. **不拿不确定坐标做首帧**：切窗后首次取光标（`!m_hasLastCaretRect`）且 context 异步未解析时，宁可延迟到 `OnCaretRectResolved` 再 `Show`，也不要先用 GUI 兜底坐标显示。
3. **兜底降级**：一致性校验与延迟都不可用时，回退到鼠标位置并标记为「临时坐标」，下一次 `Move` 必须无条件覆盖。
4. 保留 `OnKeyDown` 的 `pic` 校正，不动。

### 验收

- 切窗后首次输入，候选窗只在焦点处出现一次，无旧位置闪现。
- 连续切换 3 个窗口各输入一次，均无错位。
- 同一窗口内移动光标、翻页、组词不回归。
- `[Show]` 日志中同一会话的 caret 坐标不再出现两组值交替。

---

## 七、P2-1 纠错机制：有界生成 + LM 裁决 + 保护层

> 机制设计，不是单点修复。`diaojiao` / `douhui` 只是样例。

### 结论（审计确认，保持）

1. 不做全局 t/d 模糊音（误伤面过大）。
2. 先做**多音字读音表**：确定性、低噪声、随词库发布。
3. LM 只做**裁决**，不做生成；第二步接入。
4. 保护层是硬约束：原输入有可信候选时，纠错不得竞争首屏。

### 审计补充：多音字问题分两类，处理通道不同

| 类型 | 例 | 性质 | 通道 |
|---|---|---|---|
| 缺读音 / 误标读音 | 缺「都会 dou'hui」；「都会区」误标 `dou'hui'qu` | 词库数据错误 | **直接修词库**，进入正常精确层，不走纠错 |
| 用户误读 | `diaojiao` → 调教（标准 `tiao'jiao`） | 输入错误 | 纠错通道，低权重，受保护层约束 |

### 分层设计

| 层 | 职责 | 数据/实现 |
|---|---|---|
| 生成层 | 有界产生候选 | `polyphone_misread.txt`（词 → 误读拼音），由 taishen-dict 产出；模糊音/邻键纠错仅在原输入无可信结果时启用 |
| 裁决层 | 判断该不该纠 | 神经 LM 计算 Δ = logP(纠错文本 \| 前文) − logP(原输入最优解释 \| 前文)，超过阈值才放行 |
| 保护层 | 不影响正常输入 | 原输入存在可信候选（`exact_has_credible`）时纠错候选只进第二屏之后；条数硬上限 2；纠错选中不以误读键写入 user_dict（只记词频，不建立 `diaojiao→调教` 映射） |

### 误读表的生成约束（防止组合爆炸）

- 从 `system_dict` 反推「字 → 读音集合」，仅保留读音数 ≥2 的高频字（首批 ≤ 300 字，人工校对）。
- 词条筛选：词频 ≥ 阈值，且每词**只替换 1 个字**的读音；替换后的拼音键若已是其他词的精确键且该词频更高，则丢弃（避免与正常词冲突）。
- 首批规模上限 2 万条，随 `resources` 发布，引擎单独小索引，只做精确键查询，不参与前缀/混拼扩展。
- 引擎新增 `Source::Correction` + `reason::POLYPHONE`，不进入正常精确层。

### LM 裁决的边界

- LM 不生成候选，只在给定集合内排序/准入。
- 当前模型（`d=256, L=2, V=7396, 5.47 MB`）判别力有限，接入前做小样本评估（≥200 条误读正例 + ≥1000 条正常输入负例）。
- 打分复用 `neural_rerank` 批量 Trie，纠错候选与 Top-N 同批送入，重测边际延迟。

### 分步实施

1. **第一步**：taishen-dict 修缺读音/误标（含「都会」）+ 误读表 + 引擎有界生成 + 保护层；不动 LM。
2. **第二步（评估后）**：LM 准入分接入，设阈值与回退开关。
3. **第三步（可选）**：实机误纠样本迭代阈值，形成误纠率/召回率指标。

### 验收

- `diaojiao` 在第二屏内出现「调教」，首屏不变；`exam` 正向零退化；`blind-2000` 全拼 Top-1 不降。
- 数据文件：`resources/polyphone_misread.txt` 由 `taishen-dict/tools/gen_polyphone_misread.py` 从 `system_dict` 反推生成（首批 300 个多音字、总量上限 2 万条、单误读键最多 2 条），经 `sync_to_ime.py` 同步；2026-12-01 已产出（20000 条）并同步。
- 首屏口径（2026-12-01 实测）：`diaojiao` 首屏 5 条为「调角/吊脚/吊脚楼/调/掉」，`调教` 固定落在第 6 位（第二页首位）。保护层不只依赖 `exact_has_credible`（调角词频 401 低于 1600），而是「首屏已有任一非纠错中文候选即不抢占」。
- 误纠率与召回评估（2026-12-01，`engine/examples/probe_polyphone_eval.rs`）：
  - 正例 200 条（表内等距抽样）、负例 1000 条（`system_dict` 高频词规范拼音）。
  - `page_size=5`：前两屏命中 189/200（94.5%），三屏 7，更后/缺失 4。
  - `page_size=9`：前两屏命中 197/200（98.5%），更后/缺失 0。
  - 两种 page_size 下负例首屏出现 POLYPHONE 候选均为 0 条（0.00%，门槛 ≤ 0.5%）。
  - 修复记录：P2-1 生成移到 `strong_two_char` 过滤之后，去重只看存活候选。此前 `cand_seen` 与候选列表不同步，删字变体加入的同文本候选被下游删除后仍占用去重位，导致 `jinduo→进度`、`puduo→普度` 等条目从未生成。
- 纠错专项集召回率提升，误纠率（正常输入首屏出现纠错候选的比例）≤ 0.5%。
- 关闭纠错通道时，行为与当前版本 100% 一致。

---

## 八、实施顺序

| 顺序 | 任务 | 依赖 | 仓库 |
|---|---|---|---|
| 1 | P0-1 主修 A（禁止偷字截断）+ 辅修 C + 探针入固定集 | — | taishenIME |
| 2 | P0-1 主修 B（段长 6→8）+ 延迟复测 | 1 | taishenIME |
| 3 | P0-2 埋点 `[IMESTATE]` + D1/D2/D3/D4 + `OnChange` 防御 | — | taishenIME |
| 4 | P0-2 按第三节定位步骤实机复核，确认或关闭根因 | 3 | — |
| 5 | P1-1 / P2-1 第一步：补「都会」、修「都会区」、多音字抽检、误读表 | — | taishen-dict |
| 6 | P1-1 引擎兜底（2 音节整句优先于补全、首屏补全 ≤1） | — | taishenIME |
| 7 | P1-2 `DigitFollowHalfWidthPunct` 收窄为仅 `.` + STEP16 | — | taishenIME |
| 7b | P1-3 `GetCaretRectFromGuiThread` 宿主一致性校验 + 首帧延迟 `Show` | — | taishenIME |
| 8 | P2-1 引擎有界生成 + 保护层；LM 裁决评估 | 5 | taishenIME |

---

## 九、未验证项

1. P0-1 主修 B 的长串尾键延迟（`ABBREV_MAX_LEN=8`）需实测。
2. P0-2 根因待按第三节定位步骤确认；若确认非泰深写入，本项降级关闭。
3. P1-2 逗号/冒号全角在 Chromium/Electron、Word、WPS 中的标点提交路径需实机验证。
4. P2-1 误读表首批规模与冲突丢弃率需在 taishen-dict 管线中统计。

---

## 十、涉及文件

- `engine/src/sentence.rs`（`ABBREV_MAX_LEN`、`char_graph` 混拼词边准入）
- `engine/src/dictionary/mod.rs`（`combo_rec_slices` 末音节匹配类型、误读表小索引）
- `engine/src/lib.rs`（`alt_split_ok`、`COMPLETION_TAKE`、补全首屏位次、`Source::Correction`）
- `engine/examples/probe_sentence.rs`（新增固定探针）
- `platform/windows/src/tsf_focus_caret.cpp`（D1）
- `platform/windows/src/app_state.cpp`（D2）
- `platform/windows/src/tsf_text_service.cpp`（D3、D4）
- `platform/windows/src/tsf_contracts.cpp`（D4 快照、`OnChange` 防御、`[IMESTATE]` 埋点）
- `platform/windows/src/tsf_keyevent.cpp`、`tsf_key_sink.cpp`、`tsf_composition.cpp`（P1-2）
- `platform/windows/test/test_ascii_mode.cpp`（STEP16）
- 词库侧：taishen-dict（「都会」补词、「都会区」读音修正、多音字抽检、`polyphone_misread.txt`）
