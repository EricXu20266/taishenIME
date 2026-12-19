# 泰深输入法 (taishenIME)

> 纯自研本地离线中文拼音输入法 · Rust 统一语义内核 + 本地双层语言模型 + C++ / NSH 平台层

[![Rust](https://img.shields.io/badge/Rust-1.97+-orange.svg)](https://www.rust-lang.org)
[![C++](https://img.shields.io/badge/C++-17-blue.svg)](https://isocpp.org)
[![Version](https://img.shields.io/badge/version-0.2.7-blue.svg)](https://github.com/EricXu20266/taishenIME/releases)
[![License](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

泰深输入法是一款从零自研的中文拼音输入法：**100% 本地离线运行、零广告、零弹窗、不上传任何输入数据**。当前版本 **0.2.7**，已发布 Windows 版。

底层采用 **「超轻薄平台壳 + 独立后台服务 + 独立设置进程」** 架构：注入宿主软件的 TSF 模块仅 **~0.8 MB**（零引擎、零渲染、零网络库依赖），词库查询、**统计搭配 + 超轻量字级神经网络双层语言模型推理**与 Direct2D 全自绘界面统一由后台单一服务 `taishen_server.exe` 承载，多开软件不重复占内存，单键响应稳定在毫秒级；9 页设置中心独立为 Rust/NSH 进程 `taishen_settings.exe`。词库由独立工程 [taishen-dict](https://github.com/EricXu20266/taishen-dict) 构建与维护。

---

## 当前状态与支持平台

| 项目 | 状态 |
|---|---|
| 当前版本 | `0.2.7`（唯一真源：根 `Cargo.toml` `[workspace.package]`） |
| 全平台架构（OMNIPLATFORM） | ✅ 2026-12-16 合并入 `master`（merge commit `e3efd42`）：语义唯一真源（`crates/core` + `protocol` + `interp` + `runtime`），Windows 平台层收敛为薄壳，macOS 平台层 E2 代码收口，IPC v6 单真源 |
| Windows 10 / 11 | ✅ 正式支持：x64 + x86（TSF 主链路 + 可选 IMM32 兼容层），覆盖 UWP / AppContainer、任务栏搜索与游戏 |
| macOS | 🔧 平台层代码已收口并通过 CI 实编（`macos-dmg`），尚未正式发布 |
| Linux / Android / iOS | 📋 规划中（S5 平台补齐，见下方「后续展望」） |

---

## 核心特性

### 1. 输入与整句解码

- **全拼 / 简拼 / 混合拼写**：支持全拼、首字母简拼、声母+全拼混打（如 `zhongwshurf` → 中文输入法、`zhyang` → 这样）、显式隔音符（`xi'an`、`yu'an`）及拼音串中部移动光标插改
- **本地双层整句语言模型**：内置多域统计语言模型（`lm_ours.bin`）+ **5.5 MB 超轻量字级神经网络**（`neural_lm.bin`），无需联网即可流畅连打长句，精准消歧「的/地/得」「在/再」「他/她/它」及办公/研发专业词汇
- **四大原生双拼整句连打**：原生支持 **微软 / 搜狗 / 小鹤 / 自然码** 四套双拼方案（紫光、加加提供兼容映射），双拼码流全链路直通词图整句解码、神经网络重排与分段组词
- **16 字跨句语境记忆**：自动感知刚上屏的前文语境（如前句打完「这只小猫特别可爱」，下句敲 `tahenxihuanchiyu` 自动首选「它很喜欢吃鱼」），遇句末标点或切窗口自动重置
- **中英混输（中文优先）**：中文模式下免切换直输英文与大小写/驼峰词（如 `Hello`、`woshiEric`）。中文有常用词时稳居前两位、英文排第 3 位（如 `key` → 可以 / key）；纯英文词（如 `hello`、`python`）直接独占首位
- **智能前缀补全**：音节未打完即可提前补出高频整词，同时严格保护首屏常用单字不被挤占（支持设置页独立开关）
- **顺滑分段选词与重选**：长句选定前半段后汉字留框、剩余拼音实时重算后续候选，选完一次干净上屏，按 `ESC` 可整段撤回；支持选中刚上屏的错词重新唤出候选修改（Reconversion）

### 2. 排序、纠错与个人词库

- **候选纯净度保护**：精确词优先于组合拼词，严格压制无意义同音拼凑词霸占首屏；提供默认 / 单字优先 / 长词优先三种排序模式，支持 `[` `]` 以词定字
- **全位置智能纠错**：覆盖相邻键误触（`nihap` → 你好、`jiucup` → 纠错）、拼写倒置（`xinashi` → 显示、`wia` → wai）、漏打字母及末键重复容错（`zhinengg` → 智能），纠错结果只做兜底、绝不抢占正常精确词首位
- **多音字误读兜底**：内置 2 万条常见多音字易错读音映射，单字、词组与整句输入均可温和救回常见读音偏差
- **9 组独立模糊音**：`z/zh`、`c/ch`、`s/sh`、`n/l`、`f/h`、`r/l`、`an/ang`、`en/eng`、`in/ing` 按音节边界独立开关（默认全关，避免无意干扰）
- **越用越顺且「绝不学歪」**：支持整句自动拆词学习、近期热词提权与冷门旧词连续衰减；严格拦截半截拼音、纠错/模糊音临时选词写入个人词库，支持容量上限 LRU 自动裁剪与升级前自动备份自愈
- **自绘右键词条管理**：候选词右键弹出无失焦圆角菜单，支持按编码精准置顶、取消置顶、降权沉底或彻底删除个人词

### 3. 易用性与特殊输入模式

- **三大习惯一键搬家**：设置中心首页内置 **微软拼音 / 搜狗拼音 / 小狼毫（RIME）** 三套一键预设，3 秒对齐翻页键、预编辑与横竖排肌肉记忆
- **智能场景切换**：
  - **密码框与网址栏自动英文**（`ITfInputScope` 感知）
  - **应用级中英状态记忆 + 窗口拾取器**：终端/编辑器默认英文、聊天软件保持中文，支持鼠标直接点选屏幕窗口绑定进程，内置 Vim 模式（`Esc` / `Ctrl+[` 透传并自动切英文）
  - **数字后自动半角标点**：输入数字后紧跟 `.` `,` `:` 自动输出半角（输入 `0.2.0`、`1,000`、`12:30` 免切英文）
- **V 模式与效率工具**：
  - **计算器与转换**：算式计算（`v85+7*31`）、Unicode 编码（`U+`）、中文金额大写（`R+`）
  - **日期时间**：`rq` 日期 / `sj` 时间 / `xq` 星期 / `nl` 农历
  - **符号体系（183 分类 3,585 符号）**：单按 `v` 即时列出 `[v 单字]` + 热门符号；支持 `v1`–`v9` 数字分类、`vbd`/`vjt`/`vsx` 分类码及 `vdui`→✓、`vpi`→π 短码；配对括号引号自动成对上屏并居中光标
  - **自定义快捷短语**：支持外部短语文件扩展（如 `bq` → 不客气）
  - **拆字反查（U 模式）**：本地放置兼容拆字词表后支持 `u` + 部件拼音反查生僻字；查无结果自动回落常规拼音
  - **离线语音输入（可选）**：工具栏麦克风按钮，支持对接本地 Whisper 服务（不做任何云端上传）

### 4. 按键与快捷键

设置窗体「按键」页可随时修改并立即生效，支持独立恢复按键默认值：

| 功能 | 可选键位 | 默认配置 |
|------|---------|---------|
| 中/英文模式切换 | `Ctrl + 空格`、单按 `Shift`（≤300ms） | 两个都开 |
| 全/半角切换 | `无`、`Shift + 空格` | `Shift + 空格` |
| 中/英文标点切换 | `无`、`Ctrl + 句点` | `Ctrl + 句点` |
| 简/繁切换 | `无`、`Ctrl + Shift + A~Z` | `Ctrl + Shift + F` |
| 翻页附加键 | `,/.`、`-/=`、`[/]`（以词定字）、小键盘 `+/-`（`PgUp`/`PgDn` 固定生效） | 默认 `PgUp`/`PgDn`（可按预设或手动勾选） |

### 5. 界面与系统集成

- **自研 Direct2D / DirectWrite 窗体系统**：零 Win32 传统 `.rc` 对话框依赖，圆角卡片 + 胶囊高亮 + DirectWrite 文本布局缓存，全面适配多显示器与 2K/4K 高分屏 DPI 缩放
- **横排 / 竖排候选窗**：一键切换横竖排布局，支持页码指示、鼠标滚轮翻页与长词完整展示
- **深浅色跟随系统 + 10 色自定义配色器**
- **9 页设置中心**：基础 / 输入 / 外观 / 高级 / 符号 / 语音 / 按键 / 证书 / 词库
- **任务栏语言栏集成 + 可选浮动工具栏**：对齐微软拼音的任务栏「中/英」状态图标（左键切中英，右键出快捷菜单）
- **32 位 + 64 位双架构全覆盖**：原生支持 x64 与 x86 桌面软件、游戏聊天框、Windows 任务栏搜索框、开始菜单及 UWP（AppContainer）应用；附带按需启用的 IMM32 兼容层兜底极少数陈旧应用

---

## 系统架构（OMNIPLATFORM 统一语义 + V4 进程隔离）

```
┌───────────────────────────────────────────────────────────┐
│  宿主应用进程（64 位 / 32 位 / UWP 沙箱 / 游戏）             │
│  ┌─────────────────────────────────────────────────────┐  │
│  │ 超轻薄平台壳 taishen_ime.dll (~0.81 MB) / .ime       │  │
│  │ 冻结解释器 interp（classify.bin）· 按键路由 · 组合串  │  │
│  │ 焦点与输入域感知 · 缓存 server 推送的 EditState       │  │
│  └──────────────────────────┬──────────────────────────┘  │
└─────────────────────────────┼─────────────────────────────┘
                              │ 命名管道 IPC v6（低延迟共享会话）
┌─────────────────────────────▼─────────────────────────────┐
│  独立后台服务进程 taishen_server.exe (~6.5 MB)             │
│  ├─ Direct2D 自绘界面：候选窗 / 右键菜单 / 工具栏           │
│  ├─ Rust runtime（唯一 FFI taishen_step）：                │
│  │    core 确定性内核 · dict 只读词库 · rescore 整数重排     │
│  ├─ 本地双层语言模型：统计搭配 + 字级神经网络                │
│  └─ 零拷贝 mmap 词库索引：系统 37.2 万 + 40 领域 17.7 万    │
└───────────────────────────────────────────────────────────┘
┌───────────────────────────────────────────────────────────┐
│  独立设置进程 taishen_settings.exe（Rust / NSH 自渲染）     │
│  9 页设置中心 · 一键预设 · 窗口拾取器                       │
└───────────────────────────────────────────────────────────┘
```

| 层级 | 技术实现 | 说明 |
|---|---|---|
| 宿主平台壳 | C++17 + TSF / IMM32 | x64 (`0.81 MB`) + x86 (`0.69 MB`) 超薄 DLL，零引擎与渲染耦合；冻结解释器 `classify.bin` 决定吞键 |
| 后台服务 | C++17 + Direct2D / DirectWrite + Rust `runtime` | 承载候选窗、右键菜单、工具栏渲染（支持 `uiAccess` 顶层穿透）；会话、学习与排序统一走 `taishen_step` |
| 设置中心 | Rust + NSH（`taishen_settings.exe`） | 9 页设置界面与自研控件库独立进程，`settings_ui=legacy\|nsh` 可回退 |
| 语义与内核 | Rust workspace（`crates/*`） | `core` 唯一确定性内核（`classify_ref` + `step`）、`dict` 只读词库快照、`rescore` 零浮点定点重排、`interp` 冻结吞键解释器、`protocol` 契约、`compiler` / `classify_dag` 图编译 |
| 词库与模型 | 零拷贝 `mmap` 容器 + SQLite | 词库由 [taishen-dict](https://github.com/EricXu20266/taishen-dict) 独立构建；启动零反序列化秒开 |

---

## 词库职责边界与规模

**本仓库只消费词库，不直接手改词库源文件**——所有词条增补、词频调校、碎片清理与多音字校准统一在独立仓库 **[taishen-dict](https://github.com/EricXu20266/taishen-dict)** 完成，经双向哈希对账脚本同步至 `resources/`：

```
taishen-dict（构建）：curate/ 源维护 → python pipeline.py（构建 + 简繁分流 + 校验阀门 + VERSION.json）
                    → python tools/sync_to_ime.py（前后 SHA256 对账同步）
taishenIME（消费）：  resources/ 下的词库产物 → 部署期生成零拷贝 .bin 索引
```

当前同步词库版本（`2026.12.03.1`）规模：

| 产物 | 规模 | 用途 |
|---|---|---|
| `system_dict.db` | 37.2 万简体词 + 1.87 万原生繁体词 | 基础系统词库（音节边界标注） |
| `domains/domains.db` | **40 个领域** · 17.7 万简体词 + 1.99 万繁体词 | 专业学科、日常口语、现代科技/AI、网络流行语、游戏与专名分级词库 |
| `common.db` | 2,729 条高频词与口语短语 | 第一屏常用单字与日常高频口语优先级保障 |
| `bigram.db` | 38.6 万组精选相邻词搭配 | 上下文智能联想与拆组消歧（已剔除单次偶然共现噪声） |
| `polyphone_misread.txt` | 20,000 条多音字误读映射 | 单字、词组与整句常见读音偏差温和纠偏 |

---

## 配置文件

安装后用户配置与个人词库默认保存在 `%APPDATA%\taishen-ime\`（`config.ini`、`user_dict.db`），修改保存后约 2 秒内热加载生效，无需重启软件。

```ini
candidate_count=7                   # 每页候选数量（1-20）
candidate_vertical=0                # 0=横排候选窗 1=竖排候选窗
sort_mode=0                         # 0=默认 1=单字优先 2=长词优先
context_assoc=1                     # 智能联想与跨句上下文
completion=1                        # 音节前缀补全
correction=1                        # 智能纠错
mix_mode=1                          # 中英混输（中文优先）

key_toggle_ascii=ctrl_space,shift   # 中英切换键
key_toggle_fullwidth=shift_space    # 全/半角切换
key_toggle_punct=ctrl_period        # 中英标点切换
key_toggle_traditional=ctrl_shift_f # 简繁切换
key_page_extra=minus_equal,brackets # 翻页与以词定字附加键

app_ascii=cod.exe,cmd.exe           # 首次进入默认英文的进程
app_cn=notepad.exe                  # 首次进入默认中文的进程
app_vim=nvim-qt.exe                 # Vim 模式（Esc/Ctrl+[ 透传并自动切英文）

voice_enabled=0                     # 本地离线语音输入开关
```

---

## 快速开始（从源码构建）

### 1. 环境要求

- Windows 10 / 11（x64）
- Rust 1.97+（`rustup`），并添加 32 位目标：`rustup target add i686-pc-windows-msvc`
- CMake 3.26+
- Visual Studio 2022 Build Tools（MSVC C++ 工作负载 + Windows SDK）
- Python 3（打包前词库完整性校验）
- NSIS 3（生成安装向导 `.exe`）

### 2. 准备词库资源

词库构建产物不入版本库，可任选其一准备到 `resources/` 目录：

```powershell
# 方式 A：从独立词库仓库构建并同步（推荐本地开发）
git clone https://github.com/EricXu20266/taishen-dict ../taishen-dict
python ../taishen-dict/pipeline.py
python ../taishen-dict/tools/sync_to_ime.py

# 方式 B：下载 GitHub Releases 中的词库资产包解压至 resources/
curl.exe -L -o dict.zip https://github.com/EricXu20266/taishen-dict/releases/download/dict-2026.12.03.1/taishen-dict-asset.zip
Expand-Archive dict.zip -DestinationPath resources -Force
```

### 3. 一键编译与打包

`package.ps1` 会自动定位本机 `vcvars64.bat` / `vcvars32.bat`，依次完成词库校验、Rust 引擎（x64 + x86 Release）、CMake 平台层（x64 + x86）构建与 NSIS 安装包生成：

```powershell
# 本地开发构建（跳过正式证书签名）
.\package.ps1 -SkipSign
```

生成产物位于 `install/TaishenIME-Setup-0.2.7.exe`（约 `110 MB`），默认安装至 `C:\Program Files\TaishenIME`。无需本地编译的用户可直接前往 [Releases](https://github.com/EricXu20266/taishenIME/releases) 下载现成安装包。

### 4. 代码签名与系统顶层窗口穿透

- **官方 CI 流水线**：集成 [SignPath.io](https://about.signpath.io) 开源代码签名流程，签发产物原生具备 `uiAccess="true"` 权限。
- **开发版自签证书支持**：若使用自签构建安装包，安装向导及设置窗体「证书」页均支持可选导入自签证书以启用 Windows 任务栏搜索框、开始菜单等顶层窗口候选穿透（跳过导入同样可在所有常规桌面软件与游戏中正常使用；卸载时自动清理证书残留）。
- **老游戏 IMM32 兼容层**：绝大多数游戏（如魔兽世界等）直接走系统 TSF 桥接，**安装后无需任何额外操作即可输入中文**。仅极少数完全不识别 TSF 的远古 IMM32 应用，可按需以管理员运行 `%ProgramFiles%\TaishenIME\tools\enable-imm32.ps1` 开启（`disable-imm32.ps1` 关闭）。

---

## 质量保障与回归测试

项目内置多维自动化回归门禁，每次引擎或词库迭代均经过基线校验：

```powershell
# Rust 全 workspace 单元测试与集成测试
cargo test --workspace --release -- --test-threads=1

# 契约与结构门禁（codegen 零漂移、α 完备性、C1 结构规则、IPC 版本对账）
cargo run --release -p xtask -- codegen --check
pwsh -NoProfile -File tools/check-structure.ps1
python tools/check_alpha.py

# 冻结解释器 classify.bin 与参考实现全空间穷举等价（约 1.75 亿比对点）
cargo run --release -p compiler -- classify

# 296 条核心候选质量分级考试（当前基线 291/296）
cargo run --release -p runtime --example exam -- --cases tools/eval/exam-cases.tsv

# 语料反演评测（500 句盲测集 + 真实文章逐词回放）
cargo run --release -p corpus_invert -- --baseline tools/baseline/2026-12/corpus_invert.json
```

---

## 项目结构

```
taishenIME/
├── Cargo.toml                      # Workspace 根清单与 [workspace.package] 产品版本号唯一真源
├── crates/                         # 全平台分层 Rust 内核与运行时
│   ├── schema/                     # 设置/键位/规则/协议 TOML 单一真源
│   ├── protocol/                   # #![no_std] 纯数据契约（EditState/InputEvent/KeyIntent/Outcome）
│   ├── dict/                       # 只读知识层 LexiconSnapshot（零拷贝 mmap + 音节/简繁表）
│   ├── rescore/                    # #![no_std] 全链路零浮点定点神经重排（Scalar / AVX2 / NEON）
│   ├── core/                       # #![no_std] 唯一确定性内核（classify_ref + step，无 unsafe）
│   ├── interp/                     # #![no_std] 冻结吞键解释器（classify.bin）
│   ├── classify_dag/               # compiler 与 runtime 共享的 DAG/Mealy/TSCG 编码器
│   ├── compiler/                   # 离线图编译器与 α 空间穷举翻译验证器
│   ├── runtime/                    # 宿主运行时（SessionMap/UserMemory WAL/EventLog/单一 taishen_step FFI）
│   ├── trace/ · eval/ · objective/ · gated/  # 追踪、评测、目标函数与升级门禁
├── xtask/                          # codegen（Rust/C++ 契约头生成）与校验入口
├── tools/                          # 结构/α 门禁、评测语料（eval/）、基线、词库校验、LM 训练、weight_opt
├── platform/
│   ├── windows/                    # Windows C++17 平台层
│   │   ├── src/                    # taishen_server.cpp、tsf_*.cpp、candidate_window.cpp、imm32/ 等
│   │   ├── settings/               # taishen_settings.exe（Rust/NSH 9 页设置中心）
│   │   ├── include/ · test/ · CMakeLists.txt
│   ├── macos/                      # macOS 平台层（nsh，Rust；E2 已收口，未发布）
├── fuzz/                           # 解释器畸形图 fuzz 目标
├── resources/                      # 词库与语言模型产物（gitignore，由 taishen-dict 同步）
├── install/                        # NSIS 安装脚本与本机原子部署脚本
├── package.ps1                     # 双架构一键编译、校验、签名与打包脚本
└── docs/                           # 架构设计、实施计划、模块规格、审计/评审、基线快照与更新日志
```

---

## 后续展望

- **近期收尾**：Windows 真实桌面体验验收（候选窗 / 设置窗 / 语音）；Kani 形式化验证与解释器夜间 fuzz 的远端实跑；V3 反射锁定所需的 4 周本地日志积累。
- **macOS**：E2 平台层收口已通过 CI 实编，下一步完成打包与真机验收后进入发布。
- **S5 平台补齐（规划中）**：
  - **Linux**：`taishen-daemon`（Unix socket）+ IBus / Fcitx5 插件 + `keymaps/linux`
  - **Android**：`InputMethodService` 进程内调用 `runtime`，Compose 渲染，`Touch` 信道
  - **iOS**：键盘扩展 + 容器 App + App Group，裁剪词库，常驻内存上限 48 MB
- **内核演进**：`decode.bin` 静态词典层（V1-B）与投机帧（S4-2）默认开启待产品评估转正。

---

## 文档导航

- [版本更新日志](docs/CHANGELOG)
- [全平台架构蓝图 v1.4.2](docs/ARCHITECTURE-OMNIPLATFORM.md) · [实施计划书](docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md)
- [架构设计文档](docs/ARCHITECT.md) · [V4 进程隔离设计](docs/ARCHITECT-V4.md)
- [开发需求与里程碑跟踪](docs/DEV-TRACKER.md)
- [自建与神经语言模型交付台账](docs/engine/LM-DELIVERY-TRACKER.md)
- [独立词库构建管线（taishen-dict）](https://github.com/EricXu20266/taishen-dict)

---

## 设计参考与致谢

本项目代码完全从零编写，在键位布局、拼写规则与交互体验设计上参考了以下优秀开源项目（仅参考设计思路，未复制其代码或数据）：

- [RIME / librime](https://github.com/rime/librime) — 双拼键位对照、拼写派生（derive）思路（BSD-3-Clause）
- [rime-ice 雾凇拼音](https://github.com/iDvel/rime-ice) — 拼写纠错规则与符号分类参考（GPL-3.0）
- [Weasel 小狼毫](https://github.com/rime/weasel) — 应用级配置、行内预编辑与 IMM32 兼容思路（GPL-3.0）

**词库与语言模型数据来源**

- [jieba](https://github.com/fxsjy/jieba)（MIT）— 基础词条与词频
- [pypinyin](https://github.com/mozillazg/python-pinyin)（MIT）— 汉字注音
- [THUOCL 清华开放中文词库](https://github.com/thunlp/THUOCL)（MIT）— 11 个领域中文词库
- [中文维基百科](https://zh.wikipedia.org)（CC BY-SA 4.0）— 领域分类词条与基础共现统计；词库中维基派生部分按 CC BY-SA 4.0 分发，再分发须保留维基署名并以相同许可共享
- [LCCC large](https://huggingface.co/datasets/thu-coai/lccc)（MIT）— 口语对话语料
- [C4 中文子集](https://huggingface.co/datasets/allenai/c4)（ODC-BY；原始数据由 Common Crawl 抓取、Allen Institute for AI 整理发布）— 网页散文语料
- [google-10000-english](https://github.com/first20hours/google-10000-english)（公共领域）— 英文高频词表，本项目在其基础上补入少量现代技术术语

发行版语言模型 `lm_ours.bin` 与 `neural_lm.bin` 的训练语料仅取上述 MIT 与 ODC-BY 两域；中文维基与社区论坛语料只用于离线隔离对照实验，未进入任何随包分发的权重。

**开发期使用、不随安装包分发**

- [rime-radical-pinyin](https://github.com/mirtlecn/rime-radical-pinyin)（GPL-3.0）— 拆字反查词库 `resources/rime_ice/radical_pinyin.dict.yaml`；该文件仅存在于开发环境，未纳入版本库、未打包进安装包

完整第三方组件与许可清单见 [resources/THIRD-PARTY-NOTICES.txt](resources/THIRD-PARTY-NOTICES.txt)（随安装包分发）。感谢所有开源社区作者与数据贡献者。

---

## Code Signing & Privacy Policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- Committers, reviewers, and approvers: [EricXu20266](https://github.com/EricXu20266)

**隐私承诺（Privacy Policy）**：This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

泰深输入法的所有按键输入、上下文记忆、个人词库（`user_dict.db`）与个性化设置全部严格保存在用户本机，不包含任何遥测统计、云端联想或后台联网代码。可选的语音输入仅在用户主动点击麦克风时采集音频并发送至用户指定的本地语音服务。卸载程序会完整移除系统注册表项与程序目录文件（默认保留 `%APPDATA%\taishen-ime` 下的用户个人词库供重装恢复，可按需手动删除）。

## License

[MIT](LICENSE)
