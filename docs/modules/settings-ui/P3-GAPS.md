# 设置窗 UI 迁移 · P3 待补清单（S6-3 收官）

> 生成时间：2026-12-11（WP-S6-3i 收官包）
> 范围：`platform/windows/settings`（Rust + NSH 设置窗）九页全部完成后的占位项汇总。
> 本清单是 S6-4（打包部署）与 P3 实机验证阶段的输入。

## 约定

- 占位按钮统一行为：点击只打 `[settings] action=<name> (deferred to P3)` 并在 footer 提示，**不改任何配置、不写盘**。
- 已由 `Control::Editable` 解决的自由输入不在本清单内（基础页字体 / 标签格式 / 高级页进程名 / 词库页两个路径）。

## 一 · 按页清单

### 基础页

| 占位项 | 缺什么能力 | 建议实现方式 |
|---|---|---|
| 无 | 字体与标签格式已由 `Control::Editable` 解决 | — |

### 外观页

| 占位项 | 缺什么能力 | 建议实现方式 |
|---|---|---|
| 颜色编辑仅 14 项预设 Select | 自由 hex 输入（NSH 在 Windows 无 alert 文本输入；`alert_dialog.rs:34-38` 说明 `value` 返回 null） | 用 `Control::Editable` 承接 hex 文本，提交时走已有的 `config::keys::normalize_hex_color`；或等 NSH 提供文本弹窗 |

### 语音页

| 占位项 | 缺什么能力 | 建议实现方式 |
|---|---|---|
| 引擎状态固定「未检测」 | `VoiceManager::DetectTaishen(port)` 真实探测（进程 / 端口 / 模型文件） | 在 model 层调用 runtime 的语音探测接口，结果作为行 detail；失败回落「未检测」 |
| 模型下载管理、server 自启（C++ v0.5.5 / v0.5.6 规划） | 下载器与进程管理 | 独立任务包，不并入设置窗 |

### 高级页

| 占位项 | 缺什么能力 | 建议实现方式 |
|---|---|---|
| 「拾取进程…」 | `EnumWindows` 枚举当前前台/可见窗口并取进程名；隔离桌面无法验证 | `model` 层提供拾取命令（`EnumWindows` + `GetWindowThreadProcessId` + 进程名），结果追加为一条规则；点击后走真实实现替换 `pick_process (deferred to P3)` |

### 词库页

| 占位项 | 缺什么能力 | 建议实现方式 |
|---|---|---|
| 系统词库信息 | 读 `resources/system_dict.db`（SQLite）条目数 / 词条规模 / 版本 | `rusqlite` 只读打开，`count(*)` 与 `VERSION.json` 组合成 detail |
| 扩展词库信息 | 读 `resources/domains/domains.db`（35 领域） | 同上，按领域聚合 |
| 学习数据统计 | 读用户词库 `user_dict.db` 的学习条目数 / 最近更新时间 | `rusqlite` 只读查询；文件不存在显示「无学习数据」 |
| 「打开用户数据目录」×1 | `ShellExecute("open", dir)` | 按 `user_dict_path`（或默认 `%APPDATA%\\taishen-ime`）解析目录后 `ShellExecuteW` |
| 「打开词库目录」×1 | `ShellExecute("open", dllDir)` | 复用主程序的 `dllDir` 语义 |
| 「刷新统计」×1 | 重跑上述三项查询并刷新行文案 | 与统计读取同一实现，点击后重新装配模型 |
| 「导出用户词库…」 | 文件保存对话框 + runtime FFI 导出 | `GetSaveFileNameW` + runtime `export_user_dict`（UTF-8，每行「词条<Tab>拼音<Tab>词频」） |
| 「导入用户词库…」 | 文件打开对话框 + runtime FFI 导入 | `GetOpenFileNameW` + runtime `import_user_dict`，导入后热重载 |
| 「清空学习记录」 | runtime FFI 清空 | runtime `clear_user_dict`，二次确认后执行 |
| 「打开短语文件」 | `ShellExecute("open", phrasePath)` | 解析 `phrase_path`，文件不存在时提示（照 C++ 的 MessageBox 文案） |

### 证书页

| 占位项 | 缺什么能力 | 建议实现方式 |
|---|---|---|
| 状态行「未检测」 | 查 `LocalMachine\Root`（以及 `CurrentUser\Root`）里是否存在 CN=Taishen IME Dev、指纹匹配 | 注册表只读查询 + 证书指纹比对；结果映射「已导入 / 未导入」两种文案 |
| 「一键导入证书」 | `ShellExecute("runas")` 提权运行 `tools\enable-uiaccess.ps1` + UAC + 指纹校验输出 | 提权启动可见 PowerShell 终端；完成后提示重启输入法服务 |
| 「打开 tools 文件夹」 | `ShellExecute("open", toolsDir)` | 按安装目录解析 `tools`，不存在则提示 |
| 「刷新状态」 | 重跑证书查询 | 与状态行同一实现 |
| 脚本位置固定「P3 接入」 | 解析 `tools\enable-uiaccess.ps1` 的实际路径 | 安装目录 + 版本目录拼路径，存在则显示绝对路径 |

## 二 · 占位命令常量对照

| 常量 | 值 | 页 | 动作名（日志） |
|---|---|---|---|
| `OPEN_USER_DIR_COMMAND` | 10 | 词库 | `open_user_dir (deferred to P3)` |
| `OPEN_DICT_DIR_COMMAND` | 11 | 词库 | `open_dict_dir (deferred to P3)` |
| `REFRESH_DICT_COMMAND` | 12 | 词库 | `refresh_dict_stats (deferred to P3)` |
| `EXPORT_DICT_COMMAND` | 13 | 词库 | `export_user_dict (deferred to P3)` |
| `IMPORT_DICT_COMMAND` | 14 | 词库 | `import_user_dict (deferred to P3)` |
| `CLEAR_DICT_COMMAND` | 15 | 词库 | `clear_user_dict (deferred to P3)` |
| `OPEN_PHRASE_COMMAND` | 16 | 词库 | `open_phrase_file (deferred to P3)` |
| `IMPORT_CERT_COMMAND` | 17 | 证书 | `import_cert (deferred to P3)` |
| `OPEN_TOOLS_COMMAND` | 18 | 证书 | `open_tools_folder (deferred to P3)` |
| `REFRESH_CERT_COMMAND` | 19 | 证书 | `refresh_cert_status (deferred to P3)` |
| `PICK_PROCESS_COMMAND` | 8 | 高级 | `pick_process (deferred to P3)` |

## 三 · 非占位项（本包已闭环，勿误列）

- 词库页「用户词库路径」`user_dict_path` / 「自定义短语文件」`phrase_path`：`Control::Editable` + `ConfigStore` 真实落盘，保存后重新加载可读回。
- 高级页应用级规则（7 列表）：合并 / 拆分 / 保存均为真实实现。
- 基础页字体 `font_face` 与标签格式 `label_format`：真实落盘。

## 四 · 进入 P3 前的前置

1. 五份二进制部署（x64/x86 × TSF/IMM32）与 `DEPLOY-VERSION.json` 一致。
2. 真机上验证 `ShellExecute` 与提权脚本（隔离桌面无法验证）。
3. 证书脚本 `tools\enable-uiaccess.ps1` 随安装包分发，路径解析与安装器一致。
