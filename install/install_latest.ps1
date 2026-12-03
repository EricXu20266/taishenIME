# ============================================================
#  Taishen IME - Install (0.1.24, non-interactive)
#  Copy artifacts + regsvr32 register
# ============================================================
param(
    [switch]$DisableAppContainerAcl
)

$ErrorActionPreference = "Stop"

# 安装需要写 HKLM：未提权时自提权（非交互脚本，不提权则直接失败）
$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "[..] Elevating for HKLM registration..."
    $elevArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"' + $PSCommandPath + '"'))
    if ($DisableAppContainerAcl) { $elevArgs += '-DisableAppContainerAcl' }
    try {
        Start-Process powershell -Verb RunAs -ArgumentList $elevArgs -Wait
    } catch {
        Write-Host "[ERROR] Elevation declined. Run as administrator." -ForegroundColor Red
        exit 1
    }
    exit 0
}

# 仓库根（脚本位于 install/ 下）
$repoRoot = Split-Path $PSScriptRoot -Parent
$src = Join-Path $repoRoot "platform\windows\out"
$dest = Join-Path $env:ProgramFiles "TaishenIME"

Write-Host "Source: $src"
Write-Host "Target: $dest"

# 1. Install dir
New-Item -ItemType Directory -Path $dest -Force | Out-Null

# 2. Copy DLL
# 覆盖前先改名：DLL 被宿主进程加载时 Copy-Item -Force 会失败；
# 后缀唯一，避免与上次未清理的 .old 撞名
$dllDest = Join-Path $dest "taishen_ime.dll"
if (Test-Path $dllDest) {
    $oldDll = "$dllDest.old.$(Get-Date -Format 'yyyyMMddHHmmss')"
    try { Move-Item $dllDest $oldDll -Force -ErrorAction Stop }
    catch { Write-Warning "旧 DLL 仍被进程占用，改名失败：$($_.Exception.Message)。请重启系统后重装。" }
}
Copy-Item (Join-Path $src "taishen_ime.dll") $dllDest -Force
Write-Host "[OK] DLL copied (旧文件已改名为 .old.时间戳，重启后可删)"

# 2b. 32 位 TSF DLL（32 位宿主进程用）
$dll32Src = Join-Path $src "taishen_ime_x86.dll"
if (Test-Path $dll32Src) {
    $dll32Dest = Join-Path $dest "taishen_ime_x86.dll"
    if (Test-Path $dll32Dest) {
        $oldDll32 = "$dll32Dest.old.$(Get-Date -Format 'yyyyMMddHHmmss')"
        try { Move-Item $dll32Dest $oldDll32 -Force -ErrorAction Stop } catch {}
    }
    Copy-Item $dll32Src $dll32Dest -Force
    Write-Host "[OK] x86 DLL copied"
} else {
    Write-Host "[SKIP] 未找到 taishen_ime_x86.dll"
}

# 2c. IMM32 兼容层（64 + 32 位）：老游戏的 32 位进程只能加载 32 位 .ime
foreach ($ime in @("taishen_ime_imm32.ime", "taishen_ime_imm32_x86.ime")) {
    $imeSrc = Join-Path $src $ime
    if (-not (Test-Path $imeSrc)) {
        $imeSrc = Join-Path $repoRoot "platform\windows\out\$ime"
    }
    if (Test-Path $imeSrc) {
        Copy-Item $imeSrc (Join-Path $dest $ime) -Force
        Write-Host "[OK] $ime copied"
    }
}

# 3. Copy dict files (from out\ or resources\)
# 已 mmap 映射的 .bin 不允许原地覆写，覆盖前先改名 .old.<ts>（与 DLL 同一保护策略）
function Move-Aside-Mapped ($targetPath) {
    Get-Item "$targetPath.old.*" -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
    if (Test-Path $targetPath) {
        $oldPath = "$targetPath.old.$(Get-Date -Format 'yyyyMMddHHmmss')"
        try { Move-Item $targetPath $oldPath -Force -ErrorAction Stop }
        catch { Write-Warning "旧文件 $targetPath 仍被进程占用，改名失败：$($_.Exception.Message)。请重启系统后重装。" }
    }
}

function Copy-Dict ($name, $label) {
    $s = Join-Path $repoRoot "resources\$name"
    if (-not (Test-Path $s)) { $s = Join-Path $src $name }
    if (Test-Path $s) {
        $target = Join-Path $dest $name
        if ($name -like "*.bin") { Move-Aside-Mapped $target }
        Copy-Item $s $target -Force
        $mb = [math]::Round((Get-Item $s).Length/1MB, 1)
        Write-Host "[OK] $label ($mb MB)"
    } else {
        Write-Host "[WARN] $name not found"
    }
}

Copy-Dict "system_dict.db" "System dict"
Copy-Dict "system_dict.db.bin" "Precompiled index"

# Engine resolves the domain database at <install>\domains\domains.db.
$domainSources = @(
    (Join-Path $src "domains\domains.db"),
    (Join-Path $src "domains.db"),
    (Join-Path $repoRoot "resources\domains\domains.db")
)
$domainSource = $domainSources | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($domainSource) {
    $domainDest = Join-Path $dest "domains"
    New-Item -ItemType Directory -Path $domainDest -Force | Out-Null
    Move-Aside-Mapped (Join-Path $domainDest "domains.db.bin")
    Copy-Item $domainSource (Join-Path $domainDest "domains.db") -Force
    $domainBinSource = @(
        (Join-Path $src "domains\domains.db.bin"),
        (Join-Path $repoRoot "resources\domains\domains.db.bin")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($domainBinSource) {
        Copy-Item $domainBinSource (Join-Path $domainDest "domains.db.bin") -Force
    }
    Write-Host "[OK] Domain dict"
} else {
    Write-Host "[WARN] Domain dict not found"
}
$lmDest = Join-Path $dest "lm"
New-Item -ItemType Directory -Path $lmDest -Force | Out-Null
foreach ($mappedLm in @("lm_cache.bin", "lm_ours.bin", "neural_lm.bin")) {
    Move-Aside-Mapped (Join-Path $lmDest $mappedLm)
}
# 清理旧版本遗留的废弃旧 LM 文件（不再随包分发）
foreach ($legacyLm in @("lm_data.bin", "lm_words.json")) {
    $stale = Join-Path $lmDest $legacyLm
    if (Test-Path $stale) { Remove-Item $stale -Force -ErrorAction SilentlyContinue }
}
foreach ($f in @("lm_ours.bin", "neural_lm.bin")) {
    $lmSrc = @(
        (Join-Path $src "lm\$f"),
        (Join-Path $repoRoot "resources\lm\$f")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($lmSrc) {
        Copy-Item $lmSrc (Join-Path $lmDest $f) -Force
        $mb = [math]::Round((Get-Item $lmSrc).Length/1MB, 2)
        Write-Host "[OK] lm\$f ($mb MB)"
    }
}
Copy-Dict "common.db" "Common dict"
Copy-Dict "polyphone_misread.txt" "Polyphone misread table"
Copy-Dict "bigram.db" "Bigram table"
# 第三方组件与数据来源声明（含 CC BY-SA 4.0 署名义务）
$noticesSrc = Join-Path $repoRoot "resources\THIRD-PARTY-NOTICES.txt"
if (Test-Path $noticesSrc) {
    Copy-Item $noticesSrc (Join-Path $dest "THIRD-PARTY-NOTICES.txt") -Force
    Write-Host "[OK] Third-party notices"
}
# 旧 .bin 缓存必须失效：覆盖 db 不一定更新 mtime
$bigramBinDest = Join-Path $dest "bigram.db.bin"
if (Test-Path $bigramBinDest) { Remove-Item $bigramBinDest -Force -ErrorAction SilentlyContinue }

# 4. Migrate / initialize user config (%APPDATA%\taishen-ime\config.ini) + readonly template
$userCfgDir = Join-Path $env:APPDATA "taishen-ime"
New-Item -ItemType Directory -Path $userCfgDir -Force | Out-Null
$userCfg = Join-Path $userCfgDir "config.ini"
$legacyCfg = Join-Path $env:LOCALAPPDATA "TaishenIME\config.ini"
if (-not (Test-Path $userCfg) -and (Test-Path $legacyCfg)) {
    Copy-Item $legacyCfg $userCfg -Force
    Write-Host "[OK] Migrated user config -> $userCfg"
}
$cfgPath = Join-Path $dest "config.ini"
if (-not (Test-Path $cfgPath)) {
    @(
        "# Taishen IME config template (%APPDATA%\taishen-ime\config.ini)",
        "candidate_count=7",
        "dict_path=system_dict.db",
        "# user_dict_path=",
        "fuzzy=0",
        "correction=1",
        "mix_mode=1",
        "# traditional=0",
        "phrase=1",
        "# phrase_path="
    ) | Set-Content -Path $cfgPath -Encoding UTF8
    Write-Host "[OK] config.ini template generated"
} else {
    Write-Host "[SKIP] config.ini template exists"
}
if (-not (Test-Path $userCfg) -and (Test-Path $cfgPath)) {
    Copy-Item $cfgPath $userCfg -Force
    Write-Host "[OK] Initialized user config -> $userCfg"
}

# 4a. 安装并注册 V4 D2 进程外渲染服务 + AppContainer/LPAC 最小白名单权限
$serverSrc = Join-Path $src "taishen_server.exe"
if (Test-Path $serverSrc) {
    Stop-Process -Name "taishen_server" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 150
    Copy-Item $serverSrc (Join-Path $dest "taishen_server.exe") -Force
    Set-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" `
        -Name "TaishenIMEServer" -Value ('"' + (Join-Path $dest "taishen_server.exe") + '"')
    foreach ($legacyName in @("taishen_server.exe", "TaishenIME-Dev-Root.cer")) {
        $legacyFile = Join-Path (Join-Path $env:LOCALAPPDATA "TaishenIME") $legacyName
        if (Test-Path $legacyFile) { Remove-Item $legacyFile -Force -ErrorAction SilentlyContinue }
    }
    Write-Host "[OK] taishen_server.exe installed & registered"
    # 签名 = uiAccess 生效的另一半条件；未签名时 band 停在 ZBID_DESKTOP，任务栏搜索候选窗会被遮挡
    $srvSig = Get-AuthenticodeSignature (Join-Path $dest "taishen_server.exe")
    if ($srvSig.Status -ne 'Valid') {
        Write-Host "[WARN] taishen_server.exe 未签名（$($srvSig.Status)）：uiAccess 不会生效" -ForegroundColor Yellow
        Write-Host "       任务栏搜索等高层窗口会遮挡候选窗。请用 .\package.ps1 重新构建（默认签名），或运行 tools\enable-uiaccess.ps1。" -ForegroundColor Yellow
    } else {
        Write-Host "[OK] taishen_server.exe 签名有效 ($($srvSig.SignerCertificate.Subject))"
    }
}

# 开发版自签证书：安装包由 NSIS 释放到 $INSTDIR；本脚本直连 out 目录部署时需显式复制，
# 否则设置页「导入证书」会因找不到文件而失败。
$certSrc = Join-Path $repoRoot "certs\TaishenIME-Dev-Root.cer"
if (Test-Path $certSrc) {
    Copy-Item $certSrc (Join-Path $dest "TaishenIME-Dev-Root.cer") -Force
    Write-Host "[OK] TaishenIME-Dev-Root.cer 已释放（供设置页导入证书）"
} else {
    Write-Host "[WARN] 未找到 certs\TaishenIME-Dev-Root.cer，设置页导入证书将不可用" -ForegroundColor Yellow
}
$uiAccessScriptSrc = Join-Path $repoRoot "tools\enable-uiaccess.ps1"
if (Test-Path $uiAccessScriptSrc) {
    $destToolsDir = Join-Path $dest "tools"
    New-Item -ItemType Directory -Force -Path $destToolsDir | Out-Null
    Copy-Item $uiAccessScriptSrc (Join-Path $destToolsDir "enable-uiaccess.ps1") -Force
    Write-Host "[OK] tools\enable-uiaccess.ps1 已释放（供设置页一键导入与手动运行）"
}
if (-not $DisableAppContainerAcl) {
    Write-Host "[..] Granting AppContainer/LPAC minimal read/execute access..."
    $rxTargets = @('taishen_ime.dll', 'taishen_ime_x86.dll')
    $rTargets = @(
        'system_dict.db', 'system_dict.db.bin',
        'domains\domains.db', 'domains\domains.db.bin',
        'lm\lm_ours.bin', 'lm\neural_lm.bin',
        'common.db',
        'polyphone_misread.txt',
        'bigram.db', 'bigram.db.bin',
        'context_prior.db'
    )
    $granted = 0
    foreach ($name in $rxTargets) {
        $p = Join-Path $dest $name
        if (Test-Path $p) {
            icacls $p /grant '*S-1-15-2-1:(RX)' /grant '*S-1-15-2-2:(RX)' /Q | Out-Null
            if ($LASTEXITCODE -eq 0) { $granted++ }
        }
    }
    foreach ($name in $rTargets) {
        $p = Join-Path $dest $name
        if (Test-Path $p) {
            icacls $p /grant '*S-1-15-2-1:(R)' /grant '*S-1-15-2-2:(R)' /Q | Out-Null
            if ($LASTEXITCODE -eq 0) { $granted++ }
        }
    }
    Write-Host "[OK] AppContainer/LPAC minimal ACL granted ($granted files)"
} else {
    Write-Host "[SKIP] AppContainer ACL disabled (-DisableAppContainerAcl)"
}
if (Test-Path (Join-Path $dest "taishen_server.exe")) {
    Start-Process explorer.exe -ArgumentList ('"' + (Join-Path $dest "taishen_server.exe") + '"')
}

# 4b. 清理历史版本的系统级 IMM32 注册（BUG-2026-10-31-01）
#     旧版把 .ime 注册进 HKLM Keyboard Layouts，登录界面会加载并导致 winlogon 崩溃。
#     0.1.70 起默认不注册；老游戏需要时手动运行 install\enable-imm32.ps1。
$legacyLayout = "HKLM:\SYSTEM\CurrentControlSet\Control\Keyboard Layouts\E0C00804"
if (Test-Path $legacyLayout) {
    $legacyFile = (Get-ItemProperty -Path $legacyLayout -Name "Layout File" -ErrorAction SilentlyContinue)."Layout File"
    if ($legacyFile -and $legacyFile -like "*taishen_ime_imm32*") {
        Remove-Item -Path $legacyLayout -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path $legacyLayout) {
            Write-Host "[WARN] Legacy IMM32 registration could not be removed (need admin)" -ForegroundColor Yellow
        } else {
            Write-Host "[OK] Removed legacy IMM32 system registration"
        }
    }
}

# 4c. 拷贝兼容层开关 / 登录循环救援脚本
$toolsDir = Join-Path $dest "tools"
New-Item -ItemType Directory -Path $toolsDir -Force | Out-Null
foreach ($n in @('enable-imm32.ps1', 'disable-imm32.ps1', 'fix-login-loop.ps1')) {
    $p = Join-Path $PSScriptRoot $n
    if (Test-Path $p) { Copy-Item $p (Join-Path $toolsDir $n) -Force }
}

# 5. Register (HKCU first, then HKLM elevated)
# 注意：Program Files 路径含空格，Start-Process 的 ArgumentList 不会自动加引号，
# 必须手动用 "`"$path`"" 包裹，否则 regsvr32 收到 "C:\Program" + "Files\..." 两段，静默失败。
$dllPath = Join-Path $dest "taishen_ime.dll"
Write-Host "[..] Registering TSF (HKCU)..."
& regsvr32 /s $dllPath
Start-Sleep -Milliseconds 500

Write-Host "[..] Registering TSF (HKLM elevated)..."
try {
    Start-Process regsvr32 -ArgumentList '/s', "`"$dllPath`"" -Verb RunAs -Wait -ErrorAction Stop
    Start-Sleep -Milliseconds 800
    Write-Host "[OK] HKLM registered"
} catch {
    Write-Host "[WARN] HKLM registration skipped (elevation declined)"
}

# 5b. 注册 32 位 TSF（WOW6432Node 视图）
# 32 位宿主（战网等）只认这一步写进去的注册项；
# 缺它是「输入法在 32 位应用里完全不出现」的根因。
$dll32 = Join-Path $dest "taishen_ime_x86.dll"
if (Test-Path $dll32) {
    $regsvr32x86 = Join-Path $env:WINDIR "SysWOW64\regsvr32.exe"
    Write-Host "[..] Registering TSF x86 (WOW6432Node)..."
    & $regsvr32x86 /s $dll32
    Start-Sleep -Milliseconds 500
    try {
        Start-Process $regsvr32x86 -ArgumentList '/s', "`"$dll32`"" -Verb RunAs -Wait -ErrorAction Stop
        Write-Host "[OK] TSF x86 registered"
    } catch {
        Write-Host "[WARN] TSF x86 elevation declined"
    }
} else {
    Write-Host "[SKIP] taishen_ime_x86.dll 不存在（未构建 32 位版本）"
}

# 6. Verify
$regKey = "HKLM:\SOFTWARE\Microsoft\CTF\TIP\{7D77E4AA-276E-4582-B952-94B6EFAADA28}"
if (Test-Path $regKey) {
    Write-Host "[OK] TSF registered (system-level)"
} elseif (Test-Path "HKCU:\Software\Microsoft\CTF\TIP\{7D77E4AA-276E-4582-B952-94B6EFAADA28}") {
    Write-Host "[OK] TSF registered (user-level)"
} else {
    Write-Host "[ERROR] registration failed" -ForegroundColor Red
    exit 1
}

# 6b. 校验注册表实际指向的 DLL 是否为本目录（防止 regsvr32 静默失败）
$clsidKey = "HKLM:\SOFTWARE\Classes\CLSID\{7D77E4AA-276E-4582-B952-94B6EFAADA28}\InprocServer32"
$regPath = $null
if (Test-Path $clsidKey) { $regPath = (Get-ItemProperty $clsidKey).'(default)' }
if (-not $regPath) {
    $clsidKey = "HKCU:\Software\Classes\CLSID\{7D77E4AA-276E-4582-B952-94B6EFAADA28}\InprocServer32"
    if (Test-Path $clsidKey) { $regPath = (Get-ItemProperty $clsidKey).'(default)' }
}
if ($regPath -and ($regPath -ne $dllPath)) {
    Write-Host "[ERROR] 注册表仍指向旧路径：$regPath" -ForegroundColor Red
    Write-Host "        期望：$dllPath（regsvr32 可能静默失败，请以管理员重跑本脚本）" -ForegroundColor Red
    exit 1
}
if ($regPath) { Write-Host "[OK] 注册路径校验通过：$regPath" }

Write-Host ""
Write-Host "  Install SUCCESS ($dest)"
Write-Host "  Add keyboard: Settings > Time & Language > Language > Chinese > Keyboard > Taishen Pinyin"
Write-Host "  Uninstall: run $dest\uninstall.ps1"
