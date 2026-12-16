; ============================================================
;  泰深输入法 — NSIS 安装器
;  版本：${VERSION}
;  构建：makensis /DVERSION=0.2.0 install.nsi
;  前置：先执行 CMake Release 构建（platform\windows\out\taishen_ime.dll）
; ============================================================

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "nsDialogs.nsh"
!include "WinMessages.nsh"
!include "x64.nsh"

; ---- 版本（命令行 /DVERSION=x.y.z 传入，默认 0.2.0） ----
!ifndef VERSION
  !define VERSION "0.2.0"
!endif

!searchparse /noerrors "${VERSION}" "" VERSION_MAJOR "." VERSION_MINOR "." VERSION_PATCH
!ifndef VERSION_MAJOR
  !error "VERSION 格式无效：'${VERSION}'（需形如 x.y.z，如 0.1.90）"
!endif
!ifndef VERSION_MINOR
  !error "VERSION 格式无效：'${VERSION}'（需形如 x.y.z，如 0.1.90）"
!endif
!if "${VERSION_MAJOR}" == ""
  !error "VERSION_MAJOR 解析为空：'${VERSION}'"
!endif
!if "${VERSION_MINOR}" == ""
  !error "VERSION_MINOR 解析为空：'${VERSION}'"
!endif
!if ${VERSION_MAJOR} < 0
  !error "VERSION_MAJOR 非法：'${VERSION_MAJOR}'"
!endif
!if ${VERSION_MINOR} < 0
  !error "VERSION_MINOR 非法：'${VERSION_MINOR}'"
!endif
!echo "TaishenIME NSIS version=${VERSION} -> major=${VERSION_MAJOR} minor=${VERSION_MINOR}"

; ---- 基本配置 ----
!ifndef OUT_FILE
  !define OUT_FILE "TaishenIME-Setup-${VERSION}.exe"
!endif
!define SRC_CERT     "..\certs\TaishenIME-Dev-Root.cer"
; 与 platform/windows/include/ime_ids.h 的 CLSID_TAISHEN_IME 保持一致
!define TAISHEN_CLSID "{7D77E4AA-276E-4582-B952-94B6EFAADA28}"
Name "泰深输入法 ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$PROGRAMFILES64\TaishenIME"
RequestExecutionLevel admin    ; TSF 系统注册与 %ProgramFiles% 安装需要管理员权限
Unicode true
BrandingText "泰深输入法"

; ---- 版本资源 ----
; UAC 提权弹窗的程序名取自 FileDescription，不是文件名；
; SignPath 等签名服务也要求安装包带 ProductName / ProductVersion。
; VIProductVersion 必须是四段数字且每段 <= 65535。
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "泰深输入法"
VIAddVersionKey "FileDescription" "泰深输入法 安装程序"
VIAddVersionKey "CompanyName" "Taishen IME"
VIAddVersionKey "FileVersion" "${VERSION}.0"
VIAddVersionKey "ProductVersion" "${VERSION}.0"
VIAddVersionKey "LegalCopyright" "MIT License"

; ---- 编译时来源目录 ----
!define SRC_DLL      "..\platform\windows\out\taishen_ime.dll"
!define SRC_DLL_X86  "..\platform\windows\out\taishen_ime_x86.dll"
!define SRC_IMM32    "..\platform\windows\out\taishen_ime_imm32.ime"
!define SRC_IMM32_X86 "..\platform\windows\out\taishen_ime_imm32_x86.ime"
!define SRC_SERVER   "..\platform\windows\out\taishen_server.exe"
!define SRC_SETTINGS "..\platform\windows\out\taishen_settings.exe"
!define SRC_DICT     "..\resources\system_dict.db"
!define SRC_DICT_BIN "..\resources\system_dict.db.bin"
!define SRC_DOMAINS  "..\resources\domains\domains.db"
!define SRC_DOMAINS_BIN "..\resources\domains\domains.db.bin"
!define SRC_LM_OURS  "..\resources\lm\lm_ours.bin"
!define SRC_NEURAL_LM "..\resources\lm\neural_lm.bin"
!define SRC_COMMON   "..\resources\common.db"
!define SRC_BIGRAM   "..\resources\bigram.db"
!define SRC_POLYPHONE "..\resources\polyphone_misread.txt"
; 第三方组件与数据来源声明：随包分发，安装向导展示并要求确认
!define SRC_NOTICES  "..\resources\THIRD-PARTY-NOTICES.txt"

; ---- 安装状态变量（ISSUE-1 注册校验 / ISSUE-4 自启与改动说明） ----
Var OptAutoStart
Var ChkAutoStart
Var Reg64Ok
Var Reg32Ok
Var Reg64Exit
Var Reg32Exit
Var Reg64Actual
Var Reg32Actual
Var Reg64Reason
Var Reg32Reason
Var Reg64PreMatched
Var Reg32PreMatched
Var RegFailSummary
Var RegFailCmds
Var RegFailMsg
Var EditRepairCmd
Var BtnCopyCmd
Var LblCopyStatus
Var FinishTitle
Var FinishText
Var FinishTextReboot

; ---- 界面 ----
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_LINK "泰深输入法项目主页"
!define MUI_FINISHPAGE_LINK_LOCATION "https://github.com/EricXu20266/taishenIME"
; 完成页标题与正文由 FinishPagePre 按注册校验结果与自启选项动态填入（区分已注册 / 未注册）
!define MUI_FINISHPAGE_TITLE_3LINES
!define MUI_FINISHPAGE_TEXT_LARGE
!define MUI_FINISHPAGE_TITLE "$FinishTitle"
!define MUI_FINISHPAGE_TEXT "$FinishText"
!define MUI_FINISHPAGE_TEXT_REBOOT "$FinishTextReboot"
; 覆盖安装时延迟删除的旧 DLL 需重启清理，默认选中“稍后手动重启”由用户决定
!define MUI_FINISHPAGE_REBOOTLATER_DEFAULT
!insertmacro MUI_PAGE_WELCOME
; 第三方组件与数据来源声明（CC BY-SA 4.0 署名、ODC-BY 归属等）
!insertmacro MUI_PAGE_LICENSE "${SRC_NOTICES}"
!insertmacro MUI_PAGE_DIRECTORY
; 安装前说明页：列出三项系统改动与用途，并允许用户控制是否写入开机自启项
Page custom SystemChangesPageCreate SystemChangesPageLeave
!insertmacro MUI_PAGE_INSTFILES
; 注册失败引导页：仅当 COM 注册校验未通过时显示，提供可复制的手动修复命令
Page custom RegRepairPageCreate RegRepairPageLeave
; 自签证书导入已从安装流程移除（2026-12-03）：安装器写「受信任的根证书颁发机构」
; 会被安全软件判定为木马行为。任务栏搜索/提权窗口支持改为安装后按需手动启用：
; 运行安装目录 tools\enable-uiaccess.ps1（或设置 - 证书 页）。
!define MUI_PAGE_CUSTOMFUNCTION_PRE FinishPagePre
!define MUI_PAGE_CUSTOMFUNCTION_SHOW FinishPageShow
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
    SetRegView 64
    StrCpy $OptAutoStart "1"
    StrCpy $Reg64Ok "0"
    StrCpy $Reg32Ok "1"
    StrCpy $Reg64Exit "0"
    StrCpy $Reg32Exit "0"
    StrCpy $Reg64Actual ""
    StrCpy $Reg32Actual ""
    StrCpy $Reg64Reason ""
    StrCpy $Reg32Reason ""
    StrCpy $RegFailSummary ""
    StrCpy $RegFailCmds ""
    StrCpy $RegFailMsg ""

    ; 静默/命令行参数：/NO_AUTOSTART 关闭开机登录自启动项写入
    ${GetParameters} $R0
    ClearErrors
    ${GetOptions} $R0 "/NO_AUTOSTART" $R1
    ${IfNot} ${Errors}
        StrCpy $OptAutoStart "0"
    ${EndIf}
FunctionEnd

Function un.onInit
    SetRegView 64
FunctionEnd

; ---- 清理历史版本的系统级 IMM32 注册（BUG-2026-10-31-01） ----
; 只删指向本输入法的布局项。Keyboard Layouts 键删除后，用户 Preload 中的
; e0c00804 因找不到布局而被系统忽略，登录界面不再加载该 IME。
!macro RemoveLegacyImeRegistrationMacro
    ReadRegStr $R0 HKLM "SYSTEM\CurrentControlSet\Control\Keyboard Layouts\E0C00804" "Layout File"
    ${If} $R0 != ""
        System::Call 'shlwapi::StrStrW(w "$R0", w "taishen_ime_imm32") p .R1'
        ${If} $R1 != ""
        ${AndIf} $R1 != "0"
            DeleteRegKey HKLM "SYSTEM\CurrentControlSet\Control\Keyboard Layouts\E0C00804"
            DetailPrint "已清除历史版本的 IMM32 系统级注册"
        ${EndIf}
    ${EndIf}

    ; Substitutes 中的 KLID 映射（存在才删，不存在也无害）
    StrCpy $R2 0
    ${Do}
        EnumRegKey $R3 HKU "" $R2
        ${If} $R3 == ""
            ${ExitDo}
        ${EndIf}
        IntOp $R2 $R2 + 1
        DeleteRegValue HKU "$R3\Keyboard Layout\Substitutes" "e0c00804"
    ${Loop}
!macroend

Function RemoveLegacyImeRegistration
    !insertmacro RemoveLegacyImeRegistrationMacro
FunctionEnd

Function un.RemoveLegacyImeRegistration
    !insertmacro RemoveLegacyImeRegistrationMacro
FunctionEnd

; ---- 安装段 ----
Section "Install"
    SetRegView 64
    SetOutPath "$INSTDIR"

    ; 保留用户已导入的证书：本版本恢复证书导入页，安装阶段不再删除 Root 中的证书
    ; （仅在卸载段清理，见 un.onUninstall）
    Delete "$INSTDIR\TaishenIME-Dev-Root.cer"
    Delete "$LOCALAPPDATA\TaishenIME\TaishenIME-Dev-Root.cer"

    ; === 0. 先清理历史版本的系统级 IMM32 注册（BUG-2026-10-31-01） ===
    ; 0.1.51–0.1.69 会把 taishen_ime_imm32.ime 注册进
    ; HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layouts\E0C00804。
    ; 该注册对登录界面（winlogon/LogonUI）同样生效，而旧版 DLL 在模块被卸载后
    ; 仍有词库加载线程和 IME 窗口类指向已卸载代码 → 0xc0000005 → 登录无限循环。
    ; 0.1.70 起默认不做系统级注册；升级时先摘掉旧注册，重启后登录界面不再加载它。
    Call RemoveLegacyImeRegistration

    ; === 0. 让出被占用的旧文件 ===
    ; TSF DLL 会被注入到 explorer / ctfmon / 所有用过输入法的进程，IMM32 兼容层
    ; 也会被 ImmInstallIME 加载。这些文件处于「正在使用」状态时直接覆盖会中止安装
    ; （NSIS 报 "Error opening file for writing: ...taishen_ime.dll"）。
    ; Windows 允许重命名已加载的文件 → 先改名腾出原文件名，再写新文件。
    ; 关键：后缀必须唯一。上一次安装留下的 .old 在重启前仍被映射、删不掉，
    ; 用固定名改名会撞名失败，下次覆盖安装又回到原始报错。
    System::Call 'kernel32::GetTickCount() i .r0'
    ${If} ${FileExists} "$INSTDIR\taishen_ime.dll"
        Delete /REBOOTOK "$INSTDIR\taishen_ime.dll.old.*"
        Rename "$INSTDIR\taishen_ime.dll" "$INSTDIR\taishen_ime.dll.old.$0"
        ; 刚改名出的 .old 仍被旧进程映射，删不掉 → 登记 PendingFileRenameOperations，
        ; 由系统在下次重启时清理
        Delete /REBOOTOK "$INSTDIR\taishen_ime.dll.old.$0"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\taishen_ime_x86.dll"
        Delete /REBOOTOK "$INSTDIR\taishen_ime_x86.dll.old.*"
        Rename "$INSTDIR\taishen_ime_x86.dll" "$INSTDIR\taishen_ime_x86.dll.old.$0"
        Delete /REBOOTOK "$INSTDIR\taishen_ime_x86.dll.old.$0"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\taishen_ime_imm32.ime"
        Delete /REBOOTOK "$INSTDIR\taishen_ime_imm32.ime.old.*"
        Rename "$INSTDIR\taishen_ime_imm32.ime" "$INSTDIR\taishen_ime_imm32.ime.old.$0"
        ; Rename 失败（文件仍被独占）→ 后面的 File /nonfatal 会静默跳过，这里显式提示
        IfErrors 0 +2
        DetailPrint "警告：IMM32 兼容层改名失败，本次未更新（重启系统后重装即可）"
        Delete /REBOOTOK "$INSTDIR\taishen_ime_imm32.ime.old.$0"
    ${EndIf}
    ; 已 mmap 映射的预编译索引允许改名但禁止原地覆写，先改名腾出原路径
    ${If} ${FileExists} "$INSTDIR\system_dict.db.bin"
        Delete /REBOOTOK "$INSTDIR\system_dict.db.bin.old.*"
        Rename "$INSTDIR\system_dict.db.bin" "$INSTDIR\system_dict.db.bin.old.$0"
        Delete /REBOOTOK "$INSTDIR\system_dict.db.bin.old.$0"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\domains\domains.db.bin"
        Delete /REBOOTOK "$INSTDIR\domains\domains.db.bin.old.*"
        Rename "$INSTDIR\domains\domains.db.bin" "$INSTDIR\domains\domains.db.bin.old.$0"
        Delete /REBOOTOK "$INSTDIR\domains\domains.db.bin.old.$0"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\lm\lm_cache.bin"
        Delete /REBOOTOK "$INSTDIR\lm\lm_cache.bin.old.*"
        Rename "$INSTDIR\lm\lm_cache.bin" "$INSTDIR\lm\lm_cache.bin.old.$0"
        Delete /REBOOTOK "$INSTDIR\lm\lm_cache.bin.old.$0"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\lm\lm_ours.bin"
        Delete /REBOOTOK "$INSTDIR\lm\lm_ours.bin.old.*"
        Rename "$INSTDIR\lm\lm_ours.bin" "$INSTDIR\lm\lm_ours.bin.old.$0"
        Delete /REBOOTOK "$INSTDIR\lm\lm_ours.bin.old.$0"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\lm\neural_lm.bin"
        Delete /REBOOTOK "$INSTDIR\lm\neural_lm.bin.old.*"
        Rename "$INSTDIR\lm\neural_lm.bin" "$INSTDIR\lm\neural_lm.bin.old.$0"
        Delete /REBOOTOK "$INSTDIR\lm\neural_lm.bin.old.$0"
    ${EndIf}

    ; 先停掉旧版进程外渲染服务，确保覆盖写入不被占用
    ExecWait 'taskkill /F /IM taishen_server.exe'
    ; 设置窗（S6-2/S6-3）同为独立进程，升级时一并停掉避免文件占用
    ExecWait 'taskkill /F /IM taishen_settings.exe'
    Sleep 200

    ; === 1. 复制核心文件 ===
    DetailPrint "安装 DLL..."
    File "${SRC_DLL}"

    ; 32 位 TSF DLL：32 位宿主（战网等）从 WOW6432Node 查注册并加载这一份
    DetailPrint "安装 32 位 DLL..."
    File "${SRC_DLL_X86}"

    ; V4 D2 进程外渲染服务（供 AppContainer / 任务栏搜索 / 跨宿主候选窗渲染）
    DetailPrint "安装进程外渲染服务..."
    File "${SRC_SERVER}"

    ; NSH 设置窗（S6-2/S6-3）：taishen_settings.exe 独立 Rust 进程，与 server 同目录
    DetailPrint "安装设置窗..."
    File "${SRC_SETTINGS}"

    ; IMM32 兼容层（老游戏/老应用）：缺此文件时只有 TSF 层可用
    DetailPrint "安装 IMM32 兼容层..."
    File /nonfatal "${SRC_IMM32}"
    ; 32 位老游戏进程只能加载 32 位 .ime（LOL 等）
    File /nonfatal "${SRC_IMM32_X86}"

    ; 开发版自签证书（仅公钥）：安装器只复制文件，不写入受信任根；
    ; 需要 uiAccess 的用户在设置页或运行 tools\enable-uiaccess.ps1 主动导入
    DetailPrint "安装开发版证书..."
    File "${SRC_CERT}"

    DetailPrint "安装系统词库..."
    File "${SRC_DICT}"
    File /nonfatal "${SRC_DICT_BIN}"

    ; 引擎从 system_dict.db 同级的 domains\domains.db 读取领域库。
    ; 单独切换输出目录，避免把 domains.db 错装到安装根目录。
    SetOutPath "$INSTDIR\domains"
    File /nonfatal "${SRC_DOMAINS}"
    ; 领域零拷贝容器：缺失时首启会从 domains.db 重建，加载时间与内存峰值都会退化
    File /nonfatal "${SRC_DOMAINS_BIN}"

    ; 语言模型：现网仅分发自建多域 n-gram (lm_ours.bin) + 字级神经 LM (neural_lm.bin)；
    ; 覆盖升级时顺手回收旧版本残留的 51.4 MB 废弃旧 LM 文件。
    SetOutPath "$INSTDIR\lm"
    Delete "$INSTDIR\lm\lm_data.bin"
    Delete "$INSTDIR\lm\lm_words.json"
    File /nonfatal "${SRC_LM_OURS}"
    File /nonfatal "${SRC_NEURAL_LM}"

    SetOutPath "$INSTDIR"
    File /nonfatal "${SRC_COMMON}"

    ; 多音字误读表（P2-1）：引擎同目录精确键查询，缺失时纠错通道整体关闭
    File /nonfatal "${SRC_POLYPHONE}"

    ; 第三方组件与数据来源声明（CC BY-SA 4.0 署名、ODC-BY 归属、公共领域词表）
    File "${SRC_NOTICES}"

    ; bigram 搭配表（拆组内相邻词打分，可选）：DLL 同目录，缺失时引擎按无表降级
    ; 旧 .bin 缓存先删：缓存有效性按 mtime 判断，覆盖 db 不一定更新 mtime
    Delete "$INSTDIR\bigram.db.bin"
    File /nonfatal "${SRC_BIGRAM}"

    ; === 2b. 兼容层手动开关 / 登录循环救援脚本 ===
    ; IMM32 默认不注册；老游戏用户手动运行 enable-imm32.ps1
    SetOutPath "$INSTDIR\tools"
    File /nonfatal "enable-imm32.ps1"
    File /nonfatal "disable-imm32.ps1"
    File /nonfatal "fix-login-loop.ps1"
    ; 任务栏搜索/提权窗口支持：安装后按需运行（会导入自签证书，故不放在安装流程里）
    File /nonfatal "..\tools\enable-uiaccess.ps1"
    SetOutPath "$INSTDIR"

    ; === 2. 迁移与生成配置（用户可写配置落 %APPDATA%\taishen-ime\config.ini；$INSTDIR 保留只读模板） ===
    CreateDirectory "$APPDATA\taishen-ime"
    ${IfNot} ${FileExists} "$APPDATA\taishen-ime\config.ini"
        ${If} ${FileExists} "$LOCALAPPDATA\TaishenIME\config.ini"
            DetailPrint "迁移用户配置到 %APPDATA%\taishen-ime\config.ini..."
            CopyFiles /SILENT "$LOCALAPPDATA\TaishenIME\config.ini" "$APPDATA\taishen-ime\config.ini"
        ${EndIf}
    ${EndIf}

    ${IfNot} ${FileExists} "$INSTDIR\config.ini"
        DetailPrint "生成默认配置模板..."
        FileOpen $0 "$INSTDIR\config.ini" w
        FileWrite $0 "# 泰深输入法配置（默认只读模板；用户修改保存在 %APPDATA%\taishen-ime\config.ini）$\r$\n"
        FileWrite $0 "# 修改后 2 秒内自动生效，无需重启$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 候选词数量（1-20，默认 5）$\r$\n"
        FileWrite $0 "candidate_count=5$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 系统词库路径（相对 DLL 目录；留空 = 内置词库）$\r$\n"
        FileWrite $0 "dict_path=system_dict.db$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 用户词库路径（留空 = %APPDATA%/taishen-ime/user_dict.db）$\r$\n"
        FileWrite $0 "# user_dict_path=$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 模糊音总开关（9 组独立开关，默认关）$\r$\n"
        FileWrite $0 "# fuzzy=0$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 智能纠错（键盘相邻键容错，默认开）$\r$\n"
        FileWrite $0 "# correction=1$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 中英混输（中文模式候选末尾加英文，默认开）$\r$\n"
        FileWrite $0 "# mix_mode=1$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 简繁转换（开启后候选/上屏为繁体，默认关）$\r$\n"
        FileWrite $0 "# traditional=0$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 快捷短语（简码→常用文本，默认开）$\r$\n"
        FileWrite $0 "# phrase=1$\r$\n"
        FileWrite $0 "# phrase_path=phrases.txt$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 候选窗口主题色（HEX RRGGBB）$\r$\n"
        FileWrite $0 "# 深色默认：2E2E2E/E8E8E8/1E6FFF/9A9A9A$\r$\n"
        FileWrite $0 "# 浅色示例：$\r$\n"
        FileWrite $0 "# theme_bg=F5F5F5$\r$\n"
        FileWrite $0 "# theme_text=333333$\r$\n"
        FileWrite $0 "# theme_highlight=0078D4$\r$\n"
        FileWrite $0 "# theme_dim=999999$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 双拼模式（微软双拼方案，默认关）$\r$\n"
        FileWrite $0 "# shuangpin=0$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 候选窗字体（默认 Microsoft YaHei）$\r$\n"
        FileWrite $0 "# font_face=Microsoft YaHei$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 候选窗字号（px，12-32，默认 16）$\r$\n"
        FileWrite $0 "# font_size=16$\r$\n"
        FileWrite $0 "$\r$\n"
        FileWrite $0 "# 行内预编辑（拼音写光标处，候选窗不重复，默认开）$\r$\n"
        FileWrite $0 "# inline_preedit=1$\r$\n"
        FileClose $0
    ${EndIf}

    ${IfNot} ${FileExists} "$APPDATA\taishen-ime\config.ini"
        ${If} ${FileExists} "$INSTDIR\config.ini"
            CopyFiles /SILENT "$INSTDIR\config.ini" "$APPDATA\taishen-ime\config.ini"
        ${EndIf}
    ${EndIf}

    ; === 2c. 清理历史 %LOCALAPPDATA%\TaishenIME 安装残留（保留日志与 crashes\） ===
    ${If} $INSTDIR != "$LOCALAPPDATA\TaishenIME"
        ${If} ${FileExists} "$LOCALAPPDATA\TaishenIME\taishen_ime.dll"
        ${OrIf} ${FileExists} "$LOCALAPPDATA\TaishenIME\taishen_server.exe"
            DetailPrint "清理历史 %LOCALAPPDATA%\TaishenIME 旧程序文件（保留日志）..."
            System::Call 'kernel32::GetTickCount() i .r0'
            ${If} ${FileExists} "$LOCALAPPDATA\TaishenIME\taishen_ime.dll"
                Rename "$LOCALAPPDATA\TaishenIME\taishen_ime.dll" "$LOCALAPPDATA\TaishenIME\taishen_ime.dll.old.$0"
                Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_ime.dll"
                Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_ime.dll.old.$0"
            ${EndIf}
            ${If} ${FileExists} "$LOCALAPPDATA\TaishenIME\taishen_ime_x86.dll"
                Rename "$LOCALAPPDATA\TaishenIME\taishen_ime_x86.dll" "$LOCALAPPDATA\TaishenIME\taishen_ime_x86.dll.old.$0"
                Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_ime_x86.dll"
                Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_ime_x86.dll.old.$0"
            ${EndIf}
            ${If} ${FileExists} "$LOCALAPPDATA\TaishenIME\taishen_ime_imm32.ime"
                Rename "$LOCALAPPDATA\TaishenIME\taishen_ime_imm32.ime" "$LOCALAPPDATA\TaishenIME\taishen_ime_imm32.ime.old.$0"
                Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_ime_imm32.ime"
                Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_ime_imm32.ime.old.$0"
            ${EndIf}
            Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_ime_imm32_x86.ime"
            Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\taishen_server.exe"
            Delete "$LOCALAPPDATA\TaishenIME\system_dict.db"
            Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\system_dict.db.bin"
            Delete "$LOCALAPPDATA\TaishenIME\domains\domains.db"
            Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\domains\domains.db.bin"
            RMDir "$LOCALAPPDATA\TaishenIME\domains"
            Delete /REBOOTOK "$LOCALAPPDATA\TaishenIME\lm\lm_cache.bin"
            Delete "$LOCALAPPDATA\TaishenIME\lm\lm_data.bin"
            Delete "$LOCALAPPDATA\TaishenIME\lm\lm_words.json"
            RMDir "$LOCALAPPDATA\TaishenIME\lm"
            Delete "$LOCALAPPDATA\TaishenIME\common.db"
            Delete "$LOCALAPPDATA\TaishenIME\bigram.db"
            Delete "$LOCALAPPDATA\TaishenIME\bigram.db.bin"
            Delete "$LOCALAPPDATA\TaishenIME\config.ini"
            Delete "$LOCALAPPDATA\TaishenIME\uninstall.exe"
            Delete "$LOCALAPPDATA\TaishenIME\tools\enable-imm32.ps1"
            Delete "$LOCALAPPDATA\TaishenIME\tools\disable-imm32.ps1"
            Delete "$LOCALAPPDATA\TaishenIME\tools\fix-login-loop.ps1"
            RMDir "$LOCALAPPDATA\TaishenIME\tools"
        ${EndIf}
    ${EndIf}

    ; === 2d. V4 D1+D2 AppContainer 最小白名单权限（默认开启；/NO_APPCONTAINER_ACL 可关）===
    ; 同时授权 ALL APPLICATION PACKAGES (S-1-15-2-1) 与 LPAC (S-1-15-2-2)：
    ;   - TSF DLL：RX（让任务栏搜索与商店应用能够加载薄 DLL）
    ;   - 只读词库与语言模型：R（不授权 ime_debug.log、config.ini 与 %APPDATA% 用户词库）
    ${GetParameters} $R0
    ClearErrors
    ${GetOptions} $R0 "/NO_APPCONTAINER_ACL" $R1
    ${If} ${Errors}
        DetailPrint "设置 AppContainer/LPAC 最小只读权限..."
        IfFileExists "$INSTDIR\taishen_ime.dll" 0 +2
          ExecWait 'icacls "$INSTDIR\taishen_ime.dll" /grant "*S-1-15-2-1:(RX)" /grant "*S-1-15-2-2:(RX)" /Q'
        IfFileExists "$INSTDIR\taishen_ime_x86.dll" 0 +2
          ExecWait 'icacls "$INSTDIR\taishen_ime_x86.dll" /grant "*S-1-15-2-1:(RX)" /grant "*S-1-15-2-2:(RX)" /Q'
        IfFileExists "$INSTDIR\system_dict.db" 0 +2
          ExecWait 'icacls "$INSTDIR\system_dict.db" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\system_dict.db.bin" 0 +2
          ExecWait 'icacls "$INSTDIR\system_dict.db.bin" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\domains\domains.db" 0 +2
          ExecWait 'icacls "$INSTDIR\domains\domains.db" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\domains\domains.db.bin" 0 +2
          ExecWait 'icacls "$INSTDIR\domains\domains.db.bin" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\lm\lm_ours.bin" 0 +2
          ExecWait 'icacls "$INSTDIR\lm\lm_ours.bin" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\lm\neural_lm.bin" 0 +2
          ExecWait 'icacls "$INSTDIR\lm\neural_lm.bin" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\common.db" 0 +2
          ExecWait 'icacls "$INSTDIR\common.db" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\polyphone_misread.txt" 0 +2
          ExecWait 'icacls "$INSTDIR\polyphone_misread.txt" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
        IfFileExists "$INSTDIR\bigram.db" 0 +2
          ExecWait 'icacls "$INSTDIR\bigram.db" /grant "*S-1-15-2-1:(R)" /grant "*S-1-15-2-2:(R)" /Q'
    ${Else}
        DetailPrint "已跳过 AppContainer ACL（/NO_APPCONTAINER_ACL）"
    ${EndIf}

    ; === 2e. 按用户选择写入开机自启，并启动 taishen_server.exe（ISSUE-4）===
    ; 开启登录自启时，登录后任务栏搜索等受限窗口可直接连接已在线的渲染服务；
    ; 关闭自启（取消勾选或传 /NO_AUTOSTART）时，常规桌面应用打字仍会自动拉起渲染服务，功能不受损。
    ; 通过 explorer.exe 拉起可确保在提权安装器下仍以普通用户 Medium Integrity 运行。
    ${If} $OptAutoStart == "1"
        DetailPrint "写入登录自启动项（TaishenIMEServer）..."
        ClearErrors
        WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaishenIMEServer" '"$INSTDIR\taishen_server.exe"'
        ${If} ${Errors}
            DetailPrint "警告：登录自启动项写入失败（可能被安全软件拦截），常规应用打字时仍会自动拉起渲染服务"
            ClearErrors
        ${EndIf}
    ${Else}
        ClearErrors
        ReadRegStr $R0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaishenIMEServer"
        ${If} $R0 != ""
            DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaishenIMEServer"
        ${EndIf}
        ClearErrors
        DetailPrint "已跳过登录自启动项（用户取消或指定 /NO_AUTOSTART）"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\taishen_server.exe"
        Exec 'explorer.exe "$INSTDIR\taishen_server.exe"'
    ${Else}
        DetailPrint "警告：未找到 taishen_server.exe（可能已被安全软件隔离）"
    ${EndIf}

    ; === 3. 注册 64 位 TSF COM 组件并回读校验（ISSUE-1）===
    SetRegView 64
    StrCpy $Reg64Ok "0"
    StrCpy $Reg64Exit "0"
    StrCpy $Reg64Actual ""
    StrCpy $Reg64Reason ""
    StrCpy $Reg64PreMatched "0"
    ${IfNot} ${FileExists} "$INSTDIR\taishen_ime.dll"
        StrCpy $Reg64Reason "组件文件缺失（可能已被安全软件隔离）"
        DetailPrint "错误：64 位输入法组件缺失：$INSTDIR\taishen_ime.dll"
    ${Else}
        ClearErrors
        ReadRegStr $R2 HKLM "SOFTWARE\Classes\CLSID\${TAISHEN_CLSID}\InprocServer32" ""
        ${If} $R2 == "$INSTDIR\taishen_ime.dll"
            StrCpy $Reg64PreMatched "1"
        ${EndIf}
        ClearErrors

        DetailPrint "注册 64 位输入法组件..."
        ${If} ${FileExists} "$WINDIR\Sysnative\regsvr32.exe"
            ExecWait '"$WINDIR\Sysnative\regsvr32.exe" /s "$INSTDIR\taishen_ime.dll"' $Reg64Exit
        ${Else}
            ExecWait '"$WINDIR\System32\regsvr32.exe" /s "$INSTDIR\taishen_ime.dll"' $Reg64Exit
        ${EndIf}
        Sleep 500

        ClearErrors
        ReadRegStr $Reg64Actual HKLM "SOFTWARE\Classes\CLSID\${TAISHEN_CLSID}\InprocServer32" ""
        ClearErrors
        ReadRegStr $R3 HKLM "SOFTWARE\Classes\CLSID\${TAISHEN_CLSID}\InprocServer32" "ThreadingModel"
        ClearErrors
        ReadRegStr $R7 HKLM "SOFTWARE\Microsoft\CTF\TIP\${TAISHEN_CLSID}" "Description"
        ClearErrors

        ${If} $Reg64Exit != 0
            StrCpy $Reg64Reason "regsvr32 返回非零退出码（$Reg64Exit）"
        ${ElseIf} $Reg64Actual != "$INSTDIR\taishen_ime.dll"
            ${If} $Reg64Actual == ""
                StrCpy $Reg64Reason "注册表键未写入（可能被安全软件拦截或缺少写权限）"
            ${Else}
                StrCpy $Reg64Reason "注册表回读路径不匹配（实际值：$Reg64Actual）"
            ${EndIf}
        ${ElseIf} $R3 != "Apartment"
            StrCpy $Reg64Reason "注册表 ThreadingModel 缺失或异常（实际值：$R3）"
        ${ElseIf} $R7 == ""
            StrCpy $Reg64Reason "TSF TIP 注册项缺失"
        ${ElseIf} $Reg64PreMatched == "1"
            ; 覆盖安装时键值已与期望一致，而 DllRegisterServer 会忽略写失败并返回 S_OK；
            ; 检查 KEY_WRITE(0x20006)|KEY_WOW64_64KEY(0x0100) 确认目标键可写。
            StrCpy $R5 "SOFTWARE\Classes\CLSID\${TAISHEN_CLSID}\InprocServer32"
            System::Call 'advapi32::RegOpenKeyExW(p 0x80000002, w "$R5", i 0, i 0x20106, *p .R6) i .R4'
            ${If} $R4 == 0
                System::Call 'advapi32::RegCloseKey(p $R6)'
                StrCpy $Reg64Ok "1"
            ${Else}
                StrCpy $Reg64Reason "目标注册表键无写入权限（错误码 $R4）"
            ${EndIf}
        ${Else}
            StrCpy $Reg64Ok "1"
        ${EndIf}

        ${If} $Reg64Ok == "1"
            DetailPrint "64 位输入法组件注册校验通过：$Reg64Actual"
        ${Else}
            DetailPrint "错误：64 位输入法组件注册校验失败 — $Reg64Reason"
        ${EndIf}
    ${EndIf}

    ; === 3a. 注册 32 位 TSF（WOW6432Node 视图）并回读校验（ISSUE-1）===
    ; 必须用 SysWOW64 下的 regsvr32，否则写进 64 位视图，32 位宿主依然看不到。
    StrCpy $Reg32Ok "1"
    StrCpy $Reg32Exit "0"
    StrCpy $Reg32Actual ""
    StrCpy $Reg32Reason ""
    StrCpy $Reg32PreMatched "0"
    ${If} ${RunningX64}
        StrCpy $Reg32Ok "0"
        ${IfNot} ${FileExists} "$INSTDIR\taishen_ime_x86.dll"
            StrCpy $Reg32Reason "32 位组件文件缺失（可能已被安全软件隔离）"
            DetailPrint "错误：32 位输入法组件缺失：$INSTDIR\taishen_ime_x86.dll"
        ${Else}
            ClearErrors
            ReadRegStr $R2 HKLM "SOFTWARE\Classes\WOW6432Node\CLSID\${TAISHEN_CLSID}\InprocServer32" ""
            ${If} $R2 == "$INSTDIR\taishen_ime_x86.dll"
                StrCpy $Reg32PreMatched "1"
            ${EndIf}
            ClearErrors

            DetailPrint "注册 32 位输入法组件..."
            ExecWait '"$WINDIR\SysWOW64\regsvr32.exe" /s "$INSTDIR\taishen_ime_x86.dll"' $Reg32Exit
            Sleep 500

            ClearErrors
            ReadRegStr $Reg32Actual HKLM "SOFTWARE\Classes\WOW6432Node\CLSID\${TAISHEN_CLSID}\InprocServer32" ""
            ClearErrors
            ReadRegStr $R3 HKLM "SOFTWARE\Classes\WOW6432Node\CLSID\${TAISHEN_CLSID}\InprocServer32" "ThreadingModel"
            ClearErrors

            ${If} $Reg32Exit != 0
                StrCpy $Reg32Reason "regsvr32 返回非零退出码（$Reg32Exit）"
            ${ElseIf} $Reg32Actual != "$INSTDIR\taishen_ime_x86.dll"
                ${If} $Reg32Actual == ""
                    StrCpy $Reg32Reason "注册表键未写入（可能被安全软件拦截或缺少写权限）"
                ${Else}
                    StrCpy $Reg32Reason "注册表回读路径不匹配（实际值：$Reg32Actual）"
                ${EndIf}
            ${ElseIf} $R3 != "Apartment"
                StrCpy $Reg32Reason "注册表 ThreadingModel 缺失或异常（实际值：$R3）"
            ${ElseIf} $Reg32PreMatched == "1"
                StrCpy $R5 "SOFTWARE\Classes\WOW6432Node\CLSID\${TAISHEN_CLSID}\InprocServer32"
                System::Call 'advapi32::RegOpenKeyExW(p 0x80000002, w "$R5", i 0, i 0x20106, *p .R6) i .R4'
                ${If} $R4 == 0
                    System::Call 'advapi32::RegCloseKey(p $R6)'
                    StrCpy $Reg32Ok "1"
                ${Else}
                    StrCpy $Reg32Reason "目标注册表键无写入权限（错误码 $R4）"
                ${EndIf}
            ${Else}
                StrCpy $Reg32Ok "1"
            ${EndIf}

            ${If} $Reg32Ok == "1"
                DetailPrint "32 位输入法组件注册校验通过：$Reg32Actual"
            ${Else}
                DetailPrint "错误：32 位输入法组件注册校验失败 — $Reg32Reason"
            ${EndIf}
        ${EndIf}
    ${EndIf}

    ; === 3a-verify. 汇总 COM 注册校验结果；任一失败则弹窗告知并给出可执行的手动修复命令 ===
    StrCpy $RegFailSummary ""
    StrCpy $RegFailCmds ""
    ${If} $Reg64Ok == "0"
        StrCpy $RegFailSummary "• 64 位组件（CLSID）：$Reg64Reason$\r$\n"
        StrCpy $RegFailCmds '"$WINDIR\System32\regsvr32.exe" /s "$INSTDIR\taishen_ime.dll"'
    ${EndIf}
    ${If} $Reg32Ok == "0"
        StrCpy $RegFailSummary "$RegFailSummary• 32 位组件（WOW6432Node）：$Reg32Reason$\r$\n"
        ${If} $RegFailCmds != ""
            StrCpy $RegFailCmds "$RegFailCmds$\r$\n"
        ${EndIf}
        StrCpy $RegFailCmds '$RegFailCmds"$WINDIR\SysWOW64\regsvr32.exe" /s "$INSTDIR\taishen_ime_x86.dll"'
    ${EndIf}
    ${If} $Reg64Ok == "0"
    ${OrIf} $Reg32Ok == "0"
        DetailPrint "手动修复命令（请以管理员身份运行命令提示符执行）："
        DetailPrint "$RegFailCmds"
        StrCpy $RegFailMsg "以下输入法组件注册校验未通过：$\r$\n$RegFailSummary$\r$\n可能原因：安全软件的注册表防护拦截了写入，或当前账号对目标注册表键缺少写权限。$\r$\n$\r$\n请先在安全软件中恢复/放行后，以管理员身份打开命令提示符执行：$\r$\n$RegFailCmds$\r$\n$\r$\n点击「确定」后，下一页支持一键复制上述修复命令。"
        ${IfNot} ${Silent}
            MessageBox MB_ICONEXCLAMATION|MB_OK "$RegFailMsg" /SD IDOK
        ${EndIf}
        SetErrorLevel 2
    ${EndIf}

    ; === 3b. IMM32 兼容层（老游戏/老应用）：默认不注册 ===
    ; 历史版本在这里执行 regsvr32 + ImmInstallIME，把 .ime 写进
    ; HKLM\Keyboard Layouts\E0C00804；登录界面也会加载，卸载残留导致 winlogon 崩溃
    ; （BUG-2026-10-31-01）。0.1.70 起只安装文件，不写系统级注册。
    ; 需要老游戏适配的用户，手动运行 $INSTDIR\tools\enable-imm32.ps1（管理员）。
    ${If} ${FileExists} "$INSTDIR\taishen_ime_imm32.ime"
        DetailPrint "IMM32 兼容层已安装（未注册，仅作兼容备用）"
    ${EndIf}

    ; === 4. 写入卸载器 ===
    WriteUninstaller "$INSTDIR\uninstall.exe"

    ; === 5. 开始菜单 ===
    CreateDirectory "$SMPROGRAMS\泰深输入法"
    CreateShortcut "$SMPROGRAMS\泰深输入法\卸载泰深输入法.lnk" \
        "$INSTDIR\uninstall.exe"

    ; 清理历史上落在 32 位注册表视图的卸载项，避免控制面板出现重复条目
    SetRegView 32
    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME"
    SetRegView 64

    ; === 6. 控制面板卸载信息 ===
    ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
    IntFmt $0 "0x%08X" $0
    WriteRegStr HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "DisplayName" "泰深输入法 ${VERSION}"
    WriteRegStr HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "DisplayVersion" "${VERSION}"
    WriteRegStr HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "Publisher" "泰深"
    WriteRegStr HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "UninstallString" '"$INSTDIR\uninstall.exe"'
    WriteRegStr HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "InstallLocation" "$INSTDIR"
    WriteRegStr HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "DisplayIcon" "$INSTDIR\taishen_ime.dll"
    WriteRegDWORD HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "NoModify" 1
    WriteRegDWORD HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "NoRepair" 1
    WriteRegDWORD HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "EstimatedSize" $0
    WriteRegDWORD HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "VersionMajor" ${VERSION_MAJOR}
    WriteRegDWORD HKLM \
        "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME" \
        "VersionMinor" ${VERSION_MINOR}

SectionEnd

; ---- 卸载段 ----
Section "Uninstall"
    SetRegView 64
    ; === 0. 停止进程外渲染服务并移除自启项 ===
    ExecWait 'taskkill /F /IM taishen_server.exe'
    ExecWait 'taskkill /F /IM taishen_settings.exe'
    Sleep 200
    ; 卸载不再静默修改本机受信任根证书库（写/删 Root 都是安全软件的高危特征）。
    ; 需要撤销证书时，由用户在设置页或运行 tools\enable-uiaccess.ps1 -Remove 主动完成。
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaishenIMEServer"

    ; === 1. 注销 TSF COM ===
    ExecWait 'regsvr32 /s /u "$INSTDIR\taishen_ime.dll"'
    Sleep 500

    ; === 1a. 注销 32 位 TSF（WOW6432Node）===
    ${If} ${FileExists} "$INSTDIR\taishen_ime_x86.dll"
        ExecWait '"$WINDIR\SysWOW64\regsvr32.exe" /s /u "$INSTDIR\taishen_ime_x86.dll"'
        Sleep 300
    ${EndIf}

    ; === 1b. 注销 IMM32 兼容层（先注销注册表，再删文件） ===
    ${If} ${FileExists} "$INSTDIR\taishen_ime_imm32.ime"
        ExecWait 'regsvr32 /s /u "$INSTDIR\taishen_ime_imm32.ime"'
        Sleep 300
    ${EndIf}
    ; regsvr32 在文件已被占用/缺失时会静默失败，这里兜底清一次（只删自己的）
    Call un.RemoveLegacyImeRegistration

    ; === 2. 删除安装文件 ===
    ; 卸载时 DLL/IME 也可能仍被加载：改名 + 重启后删除，避免「文件正在使用」中止卸载
    ${If} ${FileExists} "$INSTDIR\taishen_ime.dll"
        Rename "$INSTDIR\taishen_ime.dll" "$INSTDIR\taishen_ime.dll.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\taishen_ime.dll"
    Delete /REBOOTOK "$INSTDIR\taishen_ime.dll.old"
    ${If} ${FileExists} "$INSTDIR\taishen_ime_x86.dll"
        Rename "$INSTDIR\taishen_ime_x86.dll" "$INSTDIR\taishen_ime_x86.dll.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\taishen_ime_x86.dll"
    Delete /REBOOTOK "$INSTDIR\taishen_ime_x86.dll.old"
    ${If} ${FileExists} "$INSTDIR\taishen_ime_imm32.ime"
        Rename "$INSTDIR\taishen_ime_imm32.ime" "$INSTDIR\taishen_ime_imm32.ime.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\taishen_ime_imm32.ime"
    Delete /REBOOTOK "$INSTDIR\taishen_ime_imm32.ime.old"
    ${If} ${FileExists} "$INSTDIR\taishen_ime_imm32_x86.ime"
        Rename "$INSTDIR\taishen_ime_imm32_x86.ime" "$INSTDIR\taishen_ime_imm32_x86.ime.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\taishen_ime_imm32_x86.ime"
    Delete /REBOOTOK "$INSTDIR\taishen_ime_imm32_x86.ime.old"
    Delete /REBOOTOK "$INSTDIR\taishen_server.exe"
    Delete /REBOOTOK "$INSTDIR\taishen_settings.exe"
    Delete "$INSTDIR\TaishenIME-Dev-Root.cer"
    Delete "$INSTDIR\system_dict.db"
    ${If} ${FileExists} "$INSTDIR\system_dict.db.bin"
        Rename "$INSTDIR\system_dict.db.bin" "$INSTDIR\system_dict.db.bin.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\system_dict.db.bin"
    Delete /REBOOTOK "$INSTDIR\system_dict.db.bin.old"
    Delete /REBOOTOK "$INSTDIR\system_dict.db.bin.old.*"
    Delete "$INSTDIR\domains\domains.db"
    ${If} ${FileExists} "$INSTDIR\domains\domains.db.bin"
        Rename "$INSTDIR\domains\domains.db.bin" "$INSTDIR\domains\domains.db.bin.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\domains\domains.db.bin"
    Delete /REBOOTOK "$INSTDIR\domains\domains.db.bin.old"
    Delete /REBOOTOK "$INSTDIR\domains\domains.db.bin.old.*"
    RMDir "$INSTDIR\domains"
    ${If} ${FileExists} "$INSTDIR\lm\lm_cache.bin"
        Rename "$INSTDIR\lm\lm_cache.bin" "$INSTDIR\lm\lm_cache.bin.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\lm\lm_cache.bin"
    Delete /REBOOTOK "$INSTDIR\lm\lm_cache.bin.old"
    Delete /REBOOTOK "$INSTDIR\lm\lm_cache.bin.old.*"
    Delete "$INSTDIR\lm\lm_data.bin"
    Delete "$INSTDIR\lm\lm_words.json"
    ${If} ${FileExists} "$INSTDIR\lm\lm_ours.bin"
        Rename "$INSTDIR\lm\lm_ours.bin" "$INSTDIR\lm\lm_ours.bin.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\lm\lm_ours.bin"
    Delete /REBOOTOK "$INSTDIR\lm\lm_ours.bin.old"
    Delete /REBOOTOK "$INSTDIR\lm\lm_ours.bin.old.*"
    ${If} ${FileExists} "$INSTDIR\lm\neural_lm.bin"
        Rename "$INSTDIR\lm\neural_lm.bin" "$INSTDIR\lm\neural_lm.bin.old"
    ${EndIf}
    Delete /REBOOTOK "$INSTDIR\lm\neural_lm.bin"
    Delete /REBOOTOK "$INSTDIR\lm\neural_lm.bin.old"
    Delete /REBOOTOK "$INSTDIR\lm\neural_lm.bin.old.*"
    RMDir "$INSTDIR\lm"
    Delete "$INSTDIR\common.db"
    Delete "$INSTDIR\polyphone_misread.txt"
    Delete "$INSTDIR\bigram.db"
    Delete "$INSTDIR\bigram.db.bin"
    Delete "$INSTDIR\config.ini"
    Delete "$INSTDIR\tools\enable-imm32.ps1"
    Delete "$INSTDIR\tools\disable-imm32.ps1"
    Delete "$INSTDIR\tools\fix-login-loop.ps1"
    Delete "$INSTDIR\tools\enable-uiaccess.ps1"
    RMDir "$INSTDIR\tools"
    Delete "$INSTDIR\uninstall.exe"
    RMDir "$INSTDIR"

    ; === 3. 清理开始菜单 ===
    RMDir /r "$SMPROGRAMS\泰深输入法"

    ; === 4. 清理注册表 ===
    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME"
    SetRegView 32
    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaishenIME"
    SetRegView 64

    ; 注意：用户数据 (%APPDATA%\taishen-ime) 保留不删，包含 user_dict.db、config.ini 和日志
SectionEnd
; ============================================================
;  安装前系统改动说明与自启选项页（ISSUE-4）
;  位置：选择安装目录之后、执行文件复制与注册之前
; ============================================================
Function SystemChangesPageCreate
    !insertmacro MUI_HEADER_TEXT "系统改动说明与安装选项" "以下系统配置将在安装过程中执行，请确认后继续"

    nsDialogs::Create 1018
    Pop $0
    ${If} $0 == error
        Abort
    ${EndIf}

    ${NSD_CreateLabel} 0 0 100% 10u "本次安装将在本机执行以下三项系统改动，请确认后点击「安装」："
    Pop $0

    nsDialogs::CreateControl EDIT ${DEFAULT_STYLES}|${WS_TABSTOP}|${ES_MULTILINE}|${ES_READONLY}|${WS_VSCROLL} ${WS_EX_WINDOWEDGE}|${WS_EX_CLIENTEDGE} 0 12u 100% 78u "1. 全局 COM / TSF 注册（64 位与 32 位）$\r$\n   位置：HKLM\SOFTWARE\Classes\CLSID\${TAISHEN_CLSID} 及 WOW6432Node$\r$\n   用途：向 Windows 注册泰深输入法，使 64 位与 32 位应用均可切换使用。$\r$\n2. 启动候选窗渲染服务（taishen_server.exe）$\r$\n   位置：$INSTDIR\taishen_server.exe（普通用户权限）$\r$\n   用途：负责候选窗与设置界面渲染；常规应用打字时也会按需自动拉起。$\r$\n3. 登录自启动项（下方可取消）$\r$\n   位置：HKCU\Software\Microsoft\Windows\CurrentVersion\Run\TaishenIMEServer$\r$\n   用途：登录后预先启动渲染服务，使任务栏搜索框等受限窗口立即可用。"
    Pop $0

    ${NSD_CreateCheckbox} 0 93u 100% 13u "开机登录时自动启动候选窗渲染服务（推荐；静默参数 /NO_AUTOSTART 可关闭）"
    Pop $ChkAutoStart
    ${If} $OptAutoStart == "1"
        ${NSD_Check} $ChkAutoStart
    ${EndIf}
    ${NSD_OnClick} $ChkAutoStart OnAutoStartToggle

    ${NSD_CreateLabel} 0 108u 100% 29u "说明：取消自启后安装仍可正常完成，常规桌面应用打字时会自动拉起渲染服务，功能不受损。若安装期间安全软件弹出注册表防护或自启提示，建议选择「允许」；如被拦截，完成页将提供手动修复指引。"
    Pop $0

    nsDialogs::Show
FunctionEnd

Function OnAutoStartToggle
    ${NSD_GetState} $ChkAutoStart $0
    ${If} $0 == ${BST_CHECKED}
        StrCpy $OptAutoStart "1"
    ${Else}
        StrCpy $OptAutoStart "0"
    ${EndIf}
FunctionEnd

Function SystemChangesPageLeave
    Call OnAutoStartToggle
FunctionEnd

; ============================================================
;  COM 注册失败修复引导页（ISSUE-1）
;  位置：InstFiles 之后、Finish 之前；仅在 64 位或 32 位校验失败时显示
; ============================================================
Function RegRepairPageCreate
    ${If} $Reg64Ok == "1"
    ${AndIf} $Reg32Ok == "1"
        Abort
    ${EndIf}

    !insertmacro MUI_HEADER_TEXT "组件注册未完成" "部分输入法组件未能成功写入注册表，请复制下方命令手动修复"

    nsDialogs::Create 1018
    Pop $0
    ${If} $0 == error
        Abort
    ${EndIf}

    ${NSD_CreateLabel} 0 0 100% 32u "以下输入法组件注册校验未通过（可能被安全软件拦截或缺少写入权限）：$\r$\n$RegFailSummary"
    Pop $0

    ${NSD_CreateLabel} 0 34u 100% 10u "请以「管理员身份」打开命令提示符（cmd），粘贴并执行以下命令："
    Pop $0

    nsDialogs::CreateControl EDIT ${DEFAULT_STYLES}|${WS_TABSTOP}|${ES_MULTILINE}|${ES_READONLY}|${ES_AUTOHSCROLL}|${WS_HSCROLL}|${WS_VSCROLL} ${WS_EX_WINDOWEDGE}|${WS_EX_CLIENTEDGE} 0 46u 100% 30u "$RegFailCmds"
    Pop $EditRepairCmd

    ${NSD_CreateButton} 0 80u 96u 15u "复制修复命令"
    Pop $BtnCopyCmd
    ${NSD_OnClick} $BtnCopyCmd OnCopyRepairCmd

    ${NSD_CreateLabel} 102u 83u 196u 12u ""
    Pop $LblCopyStatus

    ${NSD_CreateLabel} 0 99u 100% 39u "排查步骤：1) 检查安全软件恢复区，如隔离了 taishen_ime_x86.dll 或 taishen_server.exe 请先恢复并加入信任；2) 临时放行注册表防护后，以管理员身份运行上方命令；3) 完成后可用 reg query 核验对应 CLSID\InprocServer32 注册表项。"
    Pop $0

    ; 文件已复制完毕：禁用“上一步”和“取消”，避免误退回安装页
    GetDlgItem $0 $HWNDPARENT 3
    EnableWindow $0 0
    GetDlgItem $0 $HWNDPARENT 2
    EnableWindow $0 0

    nsDialogs::Show
FunctionEnd

Function OnCopyRepairCmd
    SendMessage $EditRepairCmd ${EM_SETSEL} 0 -1
    SendMessage $EditRepairCmd ${WM_COPY} 0 0
    ${NSD_SetText} $LblCopyStatus "已复制到剪贴板，请粘贴到管理员命令提示符执行。"
FunctionEnd

Function RegRepairPageLeave
FunctionEnd

; ============================================================
;  完成页动态内容（ISSUE-1 状态区分 / ISSUE-4 拦截引导）
; ============================================================
Function FinishPagePre
    ${If} $OptAutoStart == "1"
        StrCpy $R1 "登录自启动：已开启。"
    ${Else}
        StrCpy $R1 "登录自启动：未开启（常规应用打字时仍会自动拉起渲染服务）。"
    ${EndIf}

    ${If} $Reg64Ok == "1"
    ${AndIf} $Reg32Ok == "1"
        StrCpy $FinishTitle "泰深输入法 ${VERSION} 安装完成"
        StrCpy $FinishText "注册状态：已注册（64 位与 32 位输入法组件均校验通过）。$\r$\n$R1$\r$\n$\r$\n如安装前正在其他程序中使用输入法，请重启那些程序（或重启系统）以加载新版本。$\r$\n$\r$\n任务栏搜索框/提权窗口支持：按需以管理员身份运行 tools\enable-uiaccess.ps1。若安全软件后续误隔离文件，请在恢复区恢复并加入信任。"
        StrCpy $FinishTextReboot "注册状态：已注册（64 位与 32 位组件均校验通过）。$R1$\r$\n$\r$\n检测到旧版本文件正被占用，建议重启计算机以完成清理并使新版本完全生效。"
    ${Else}
        ${If} $Reg64Ok == "0"
        ${AndIf} $Reg32Ok == "0"
            StrCpy $R0 "64 位与 32 位组件均未注册"
        ${ElseIf} $Reg32Ok == "0"
            StrCpy $R0 "32 位组件未注册；64 位应用可用，32 位应用不可见"
        ${Else}
            StrCpy $R0 "64 位组件未注册"
        ${EndIf}

        StrCpy $FinishTitle "安装完成 — 组件未注册（可能被安全软件拦截）"
        StrCpy $FinishText "注册状态：未注册（$R0）。可能被安全软件注册表防护拦截或缺少写入权限。$\r$\n$\r$\n修复引导：$\r$\n1. 检查安全软件恢复区，如隔离了安装文件请恢复并加入信任。$\r$\n2. 临时放行注册表防护。$\r$\n3. 点击「上一步」一键复制修复命令，以管理员身份运行命令提示符执行。$\r$\n$R1"
        StrCpy $FinishTextReboot "注册状态：未注册（$R0），可能被安全软件拦截。$\r$\n请点击「上一步」复制修复命令，放行防护后以管理员 cmd 执行；建议重启完成旧文件清理。"
    ${EndIf}
FunctionEnd

Function FinishPageShow
    ${If} $Reg64Ok == "1"
    ${AndIf} $Reg32Ok == "1"
        EnableWindow $mui.Button.Back 0
    ${Else}
        SetCtlColors $mui.FinishPage.Title "B00020" "${MUI_BGCOLOR}"
        ShowWindow $mui.Button.Back ${SW_SHOW}
        EnableWindow $mui.Button.Back 1
    ${EndIf}
FunctionEnd

; ============================================================
;  证书导入页已移除（2026-12-03）
;  原因：安装器写入「受信任的根证书颁发机构」是安全软件判定木马的行为特征。
;  替代：安装后按需运行 tools\enable-uiaccess.ps1（完成页有提示）。
; ============================================================
