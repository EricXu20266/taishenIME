# 候选细节六项优化、全简混热词统一学习与数字后半角标点稳定性修复记录

> 日期：2026-11-27  
> 基线版本：`v0.1.96` 后修复（待随下一版本打包部署）  
> 关联提交：`688a4b4`  
> 状态：**已修复并通过全量回归验证（待打包部署与实机确认）**  
> 关联探针：`cargo run --release --manifest-path engine/Cargo.toml --example probe_candidates -- ok on of oz om os or go ds niye woqu niqu nihe taqu taye douye xuya zhx chx shx zhs shh relea releas succe succes funct pyth depl key chang women wmy erty huar wanr niha nihaoa`

---

## 一、问题现象

结合 `v0.1.96` 实机排查与多组正交探针基线采样，收敛出六类共性体验问题：

1. **纯 2 字母常见英文输入残留低频硬凑中文词**：输入 `ok` 时产出「欧坑 / 哦开机可 / 欧空局」，`on` 产出「鸥鸟 / 欧鲇 / 欧尼修」，`of` 产出「偶发 / 藕粉 / 沤肥」，掩盖精确英文词 `OK` / `on` / `of`。
2. **2 音节口语/OOV 输入残留大比分差拆分与错纠/长尾噪音**：`niye` 首屏出现「你耶 / 你野」（分差达 `5.35 nats`）与「毕业 / 睨夜蛾属」；`taqu`/`taye` 在强二元搭配「他去 / 他也」后仍挤入「塔前 / 塔桥 / 踏青 / 踏月 / 塔依尔」；`woqu`/`niqu` 掺入「我区 / 我取 / 你区 / 你取」；`xuya` 漏入超长删字前缀「渲染层」。
3. **简拼常用词被多音错读及追加行序压出首屏**：输入 `zhx` 时，「重写」（`chong'xie` 在常用表排 634 位，借多音读音反压 `zhong'xie`）及常用表后追加词（`真香`、`只写`、`只需`）将高频日常词「这些」（1528 位、`sys_freq=3931`）挤到第 6 位之后；类似问题见于 `chx`（「出现 / 重新」落于「查下 / 抄袭」之后）、`shx`（「实行 / 首先」靠后）、`zhs`（「抓手 / 注释」压过「正是 / 正式 / 知识 / 重视」）。
4. **英文长前缀补全直到输入完整才显现，且 `key` 首屏英文过多**：输入 `relea`、`succe`、`funct`、`depl` 时英文补全词全部落入尾部甚至不可见（`releas` 的 `release` 排第 9，`relea`/`succe`/`succes` 前 10 完全缺失），直到打满整个英文单词才可上屏；同时 `key` 首屏占用 3 个英文槽位（`key / keywords / keyword`）。
5. **全拼 / 简拼（`ds`） / 完整声母简拼（`shh`） / 混拼（`shurf` / `dshi` / `shhou` / `zhx`）热词学习与提权不一致**：
   - 在已有老词的拥挤词库下，反复经 `ds` 选择「但是」或经 `shh` 选择「时候」，候选位次纹丝不动；
   - 经混拼（`shurf`、`shhou`、`dshi`、`zhyang`、`xzai`）查询时用户词频归零，跨拼法选词无法互通累积。
6. **Windows 宿主数字后小数点/分隔符反复退回全角**：连续输入 `1.23.6. 6.2` 等小数序列时，点号在 Chrome / Electron 等反复重入 `ITfKeyEventSink::OnTestKeyDown` 或夹杂焦点/虚键事件的宿主内仍可能退回全角句号 `。`。

---

## 二、根因分析与机制修复

| 问题归类 | 根因定位 | 修复方案与关键符号 | 涉及文件 |
|---|---|---|---|
| **1. 纯 2 字母英文清理** | `looks_like_english_word` 仅覆盖 `len >= 3`；2 字母查询还会从 `domain_short_index` 混入长尾领域延伸词 | 新增 `is_two_letter_pure_eng`（2 字母、非完整拼音、非合法拼音前缀、无 `>=1600`/常用/活跃用户 2+ 字中文词、精确命中英文词典），触发后置顶英文并清理低频非核心中文词；`query_short` / `query_short_single_chars` / `query_short_meta` 对 2 字母跳过 `domain_short_index` 前缀扩展（保留 `domain_exact_short_index` 精确命中的 `dh→带货` 等），从而完全保护 `oz`/`om`/`os`/`or`/`go`/`ds`/`do`/`no`/`so`/`to` | `engine/src/lib.rs`、`engine/src/dictionary/mod.rs` |
| **2. 2 音节 OOV 净屏与纠错约束** | `apply_sentence_candidates` 允许 `strong_bigram` 无视分差上限且未向已有 `Dictionary` 候选传播 `strong_two_char`；`Match::Inferred`/`Truncation` 未避让可信 `Shape`；`Match::Extension` 未对有精确词/强整句场景的超低频 `4+` 字长缀降级；`deletion_variants` `v_exact == 0` 未核对音节字数 | 2 音节 fallback 统一严格受 `delta <= SENTENCE_DELTA_LIMIT` 约束；`apply_sentence_candidates` 无条件向已有候选叠加 `strong_two_char`；存在强二元 2 音节全拼时清理非用户/非常用前缀 `Correction` 噪声（保住 `niha→你帮` 与 `zhonggou/zongguo→中国`）；`deletion_variants` `v_exact == 0` 校验汉字数匹配 `input_syl_count`；`ranking.rs` 新增 `has_credible_shape` 避让及 `4+` 字 `<500` 词频长缀降入 `tier 6` | `engine/src/lib.rs`、`engine/src/ranking.rs` |
| **3. 简拼跨读音常用误标与词序倒挂** | `query_short_meta` / `query_abbrev_full_meta` / `query_mixed_meta` 丢弃了本键常用标记与真词频，排序按全局 `common_words` 判别导致多音词借道超车；`common_dict.txt` 按追加行序导致 200+ 后加词压过核心高频词 | 引入 `ComboMetaEntry` 与 `Candidate.combo_common_checked`（保持 `dict_layer = None` 防系统对数词频冒充用户线性频次），还原系统真词频并严格按当前输入键判定常用身份；`reduce_candidates` 对多字 `Match::Shape` 候选仅保留 `<200` 顶尖词行序、`200+` 统一归平改由系统词频（缺词频 `common.db` 独占词经 `lm::unigram` log10 校准）竞争；`query_combo` 同步接入 `is_keyboard_run` 过滤防键盘连打（`erty`）混入 `Combo` | `engine/src/dictionary/mod.rs`、`engine/src/lib.rs` |
| **4. 英文长前缀上屏与槽位收敛** | `promote_english` 只处理精确命中；`reposition_promoted_english` 在 `candidates.len() <= 2` 时早退且有可信中文时仍放 3 个英文槽位；`has_credible_chinese` 未校验非完整拼音 `freq=1` 用户别名可信度 | 新增 `promote_english_prefix`（`len >= 4`、无精确/可信混拼/常用中文整词、且非含精确词的完整拼音），提权首选补全词至首屏中文后第 3 位；有可信中文时 `eng_cands.truncate(2)`（全拼与双拼 `query_all_shuangpin` 对齐）；`reposition_promoted_english` 早退阈值放宽至 `<= 1`；`has_credible_chinese` 引入 `is_credible_user_cn`，防止 `freq=1` 误学别名（`hello→和了咯`）压过英文 | `engine/src/lib.rs` |
| **5. 全/简/双声母/混拼学习与衰减统一** | 用户词典缺少 `user_short_full_index`（致使 `shh→shihou` 失配）和 `user_word_readings`（混拼 `shurf`/`dshi`/`shhou` 拿不到用户频次）；线性历史计数使老词永远压住新连选热词，且拥挤简拼阈值高达 `>=15` | 字典层补齐 `user_short_full_index` 与 `user_word_readings`（并在全生命周期同步维护与清除）；`batch_word_facts` 跨全拼、紧凑简拼、完整声母简拼及读音反查表取最高衰减分（不叠加防双算、单音节保持读音隔离）；`effective_user_decay` 改为对数历史压缩 `10·ln(1+decayed)` + 30 分钟冲刺 + 6 小时热身；`reduce_candidates` 统一多字符简拼/混拼提权门槛（常用词 `>=2` / 习惯 `>=3`） | `engine/src/dictionary/mod.rs`、`engine/src/lib.rs` |
| **6. Windows 数字后标点半角原子提交** | `OnTestKeyDown` / `ImeProcessKey` 在预判阶段消费 `g_lastCommitEndsWithDigit`，在 Chrome/Electron 重入 `OnTestKeyDown` 时于上屏前过早清零状态并回落全角 | `EvalEngineKeyEat` 保持中文标点拦截，移除 `OnTestKeyDown`、`ImeProcessKey` 与 `UpdateDigitFollowOnPassthrough` 中的状态消费和 `m_lastDigitPunct*` 补丁，使 `ShouldEatKey` 保持无副作用幂等；改为在 `HandleKeyDown` / `tryHandleRemotePunct` / `tryPunct` 提交阶段依据 `hadDigitBefore && !hasActiveInput` 原子提交半角 `.` / `,` / `:` 并复位状态；扩展 `IsPureModifierVk` 覆盖 `0x15..=0x1F` IME 虚键 | `platform/windows/src/tsf_key_sink.cpp`、`platform/windows/src/tsf_keyevent.cpp`、`platform/windows/src/tsf_text_service.h`、`platform/windows/src/imm32/imm32_ime.cpp` |

---

## 三、修改前后实测对照

### 1. 引擎候选探针对照（`probe_candidates`，空用户词库 / `system_dict.db.bin`）

| 输入 | 修改前 | 修改后 |
|---|---|---|
| `ok` | `欧坑 / 哦开机可 / 欧空局 / OK / oklahoma` | **`OK(English) / oklahoma(English) / okay(English)`** |
| `on` | `鸥鸟 / 欧鲇 / 欧尼修 / 欧南喜 / 欧尼尔` | **`on(English) / one(English) / only(English)`** |
| `of` | `偶发 / 藕粉 / 沤肥 / 偶犯 / 偶逢` | **`of(English) / off(English) / office(English)`** |
| `oz` / `om` / `os` / `or` | `欧洲...` / `欧盟...` / `偶数...` / `偶然...` | **`欧洲` / `欧盟` / `偶数` / `偶然`（正例保留首位）** |
| `go` / `ds` | `工作...` / `但是...` | **`工作` / `但是`（正例保留首位）** |
| `niye` | `你也 / 你耶 / 你野 / 毕业 / 睨夜蛾属` | **`你也 / 你也不知道 / 你也不想想 / 你也不看看 / 你也看到了`** |
| `woqu` / `niqu` | 含 `我区 / 我取`、`你区 / 你取` | **`我去 / 握取 / ...`、`你去 / ...`（无 `我区/你取` 噪点）** |
| `taqu` | `他去 / 她去 / 它去 / 塔前 / 塔桥 / 踏青` | **`他去 / 她去 / 他 / 它 / 她`** |
| `taye` | `他也 / 她也 / 它也 / 他也不知道 / 踏月 / 塔依尔` | **`他也 / 她也 / 他也不知道 / 他 / 它`** |
| `xuya` | `需要 / 选题 / 渲染层 / 许雅 / 许亚 / 徐亚` | **`需要(Completion) / 选题 / 许雅 / 许亚 / 徐亚`（清除「渲染层」）** |
| `zhx` | `重写 / 真香 / 只写 / 只需 / 执行 / 这些` | **`这些 / 中心 / 主席 / 执行 / 中学`** |
| `chx` | `查下 / 重写 / 抄袭 / 出现 / 程序 / 重新` | **`出现 / 重新 / 程序 / 查下 / 重写`** |
| `shx` | `试下 / 刷新 / 筛选 / 首先 / 实行 / 数学` | **`实行 / 首先 / 数学 / 筛选 / 试下`** |
| `zhs` | `这是 / 抓手 / 只是 / 注释 / 真实 / 至少` | **`这是 / 正是 / 正式 / 知识 / 重视`** |
| `shh` | `社会 / 上海 / 时候 / 生活 / 说话` | **`社会 / 上海 / 时候 / 生活 / 说话`（空用户库保持稳态）** |
| `wmy` | — | **`我们要 / 我们也 / 我们有 / 万美元 / 我没有`** |
| `relea` | 无 `release` | **`热了啊 / 若了啊 / release(English) / 热泪 / 热辣`** |
| `releas` | `release` 居第 9 | **`人类按时 / 人类阿三 / release(English) / 人类阿萨 / 热泪`** |
| `succe` / `succes` | 无 `success` | **`苏猜测 / 素猜测 / success(English)`** / **`俗称测试 / 素材测试 / success(English)`** |
| `funct` / `pyth` / `depl` | `funct`/`depl` 无英文，`pyth` `#4 Python` | **`function` / `Python` / `deployment` 均居第 3 位** |
| `key` | `可以 / 科研 / key / keywords / keyword`（3 英） | **`可以 / 科研 / key(English) / keywords(English) / 可用`（2 英）** |
| `chang` / `women` | 全中文无英文 | **5 中文 0 英文（负例保护）** |
| `erty` / `huar` / `wanr` / `niha` / `nihaoa` | 考试正交项 | **`儿童/儿童城/耳`、`花儿`、`玩儿`、`你好/你帮`、`你好/鸟氨酸` 全数保住** |

### 2. 全简混热词学习隔离回归（临时 SQLite `user_dict`，见 `candidate_quality_20261126` 第 12e 节）

| 场景 | 验证条件 | 实测结果 |
|---|---|---|
| **拥挤 `ds`** | 预置 3~7 天前高计数老词（`都是=30/当时=25/多少=20/单身=15`） | 选 1 次「但是」不劫持首位（仍是「都是」）；连选 3 次后 `ds` 与混拼 `dshi` 首位均升为「但是」，SQLite 仅存规范键 `danshi→但是=3`（`ds` 脏键数为 0） |
| **完整声母 `shh`** | 预置 `社会=30/上海=25/生活=20/说话=15` | 经 `shh` 连选 3 次「时候」后，`shh` 与 `shhou` 首位升至「时候」，SQLite 仅累计 `shihou→时候=3`（`shh` 脏键数为 0） |
| **混拼与跨拼法** | 预置 `中心=20/这些=18/主席=16`，经 `shurf` 选 3 次「输入法」、经 `zhx` 选 3 次「中学」 | `srf` / `shrf` 首位升为「输入法」，`zhx` 首位切为「中学」，SQLite 均仅存规范全拼且无 `shurf`/`zhx` 脏键 |

---

## 四、全量验证与交付状态

| 验证项 | 命令 | 结果 |
|---|---|---|
| Rust 格式校验 | `cargo fmt --manifest-path engine/Cargo.toml` | **通过** |
| Rust 引擎全量测试 | `cargo test --manifest-path engine/Cargo.toml -- --test-threads=1` | **457 单元测试 + 21 集成测试全部通过，0 失败**（7 ignored；含 `candidate_quality_20261126` 第 12a–12e 节、`user_dict_crowding`、`candidate_fix`、`repro_learn` 等） |
| 输入法考试基准 | `cargo run --release --manifest-path engine/Cargo.toml --example exam` | **290/290（100.0%）+ 已知缺陷 11/11（100.0%）**（L1 `96/96`、L2 `60/60`、L3 `13/13`、L4 `72/72`/`61/61`、L5 `60/60`） |
| Windows C++ CTest | `ctest --test-dir platform/windows/build -LE gui --output-on-failure` | **13/13 通过，0 失败**（按 `-LE gui` 排除交互窗口用例 `test_settings_dialog`；`test_ascii_mode.exe` 独立输出 `STEP15 OK digit-followed half-width punctuation (, . :) & 1.23.6. 6.2` 及 `ALL TESTS PASSED`） |
| 前端/配置 Lint | `npx biome check .` | **通过（0 错误）** |

* **交付状态（遵循 `taishenIME.md` DoD 口径）**：当前处于「**已修（已本地提交 `688a4b4`）**」，尚未执行 `package.ps1` 与 `install/install_latest.ps1` 打包部署到本机安装目录，待后续打包与实机确认后闭环。
