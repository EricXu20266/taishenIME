# ============================================================
#  泰深输入法 — 一键打包脚本
#  用法：.\package.ps1 [-Version x.y.z] [-NoUiAccess] [-SignThumbprint <sha1>] [-SkipBuild] [-SkipNSIS] [-SkipSign]
#  默认行为：嵌入 uiAccess="true" 清单 + 自动用本机自签证书（CN=Taishen IME Dev）签名。
#    缺少证书时会明确告警（band 停在 ZBID_DESKTOP，任务栏搜索候选窗会被遮挡），不再静默产出。
#    CI 走 SignPath 时可传 -SkipSign 或 -SignThumbprint。
#  流程：DB 构建 → CMake Release → 代码签名 → 收集产物 → NSIS 打包
# ============================================================
param(
    [string]$Version = "",
    [switch]$SkipBuild,
    [switch]$SkipNSIS,
    [switch]$SkipSign,
    [switch]$UiAccess,
    [switch]$NoUiAccess,
    [string]$SignThumbprint = ""
)

# uiAccess 默认开启：V4 打薄后候选窗由 taishen_server.exe 渲染，
# 未嵌 uiAccess 清单或未签名时窗口 band 停在 ZBID_DESKTOP(1)，任务栏搜索等高层窗口会遮挡候选窗。
# 传 -NoUiAccess 显式关闭（仅用于排查）；-UiAccess 保留兼容，已无额外作用。
$UiAccess = -not $NoUiAccess

$ErrorActionPreference = "Stop"
$repoRoot = $PSScriptRoot
$domainsDir = Join-Path $repoRoot "resources\domains"
$commonDb = Join-Path $repoRoot "resources\common.db"

# ---- 版本号 ----
if (-not $Version) {
    $cargoToml = Join-Path $repoRoot "Cargo.toml"
    if (Test-Path $cargoToml) {
        $match = Select-String -Path $cargoToml -Pattern '^version\s*=\s*"(.+)"' | Select-Object -First 1
        if ($match) { $Version = $match.Matches.Groups[1].Value }
    }
    if (-not $Version) { $Version = "0.5.0" }
}
Write-Host "============================================" -ForegroundColor Cyan
Write-Host "  泰深输入法 v${Version} — 打包" -ForegroundColor Cyan
Write-Host "============================================" -ForegroundColor Cyan
Write-Host ""

# ---- 检查环境 ----
$python = (Get-Command python -ErrorAction SilentlyContinue) ?? (Get-Command python3 -ErrorAction SilentlyContinue)
if (-not $python) {
    Write-Host "[ERROR] Python not found" -ForegroundColor Red; exit 1
}
Write-Host "[ENV] Python: $($python.Source)"

# ---- 1/2. 校验词库（构建职责在 taishen-dict，此处只校验存在）----
Write-Host ""
Write-Host "── 1/5 校验词库（来源：taishen-dict 同步）──" -ForegroundColor Yellow
$verFile = Join-Path $repoRoot "resources\VERSION.json"
if (Test-Path $verFile) {
    $ver = (Get-Content $verFile -Raw | ConvertFrom-Json).version
    Write-Host "[OK] 词库版本: $ver" -ForegroundColor Green
} else {
    Write-Host "[WARN] 未找到 resources\VERSION.json——词库可能未同步" -ForegroundColor Yellow
    Write-Host "      运行 taishen-dict: python tools\sync_to_ime.py" -ForegroundColor Yellow
}
$sysDb = Join-Path $repoRoot "resources\system_dict.db"
$domDb = Join-Path $repoRoot "resources\domains\domains.db"
$comDb = Join-Path $repoRoot "resources\common.db"
foreach ($db in @($sysDb, $domDb, $comDb)) {
    if (-not (Test-Path $db)) {
        Write-Host "[ERROR] 词库缺失: $db（先同步 taishen-dict 产物）" -ForegroundColor Red
        exit 1
    }
}
Write-Host "[OK] 三个词库就位: system_dict.db / domains.db / common.db" -ForegroundColor Green
# common_dict.txt 是唯一真源，但引擎运行时优先读 common.db：先由 txt 重建 db，
# 再交给 verify_common_dict 对账，避免同步/解压带来的旧 db 与 txt 不一致。
& $python.Source (Join-Path $repoRoot "tools\build_common_db.py")
if ($LASTEXITCODE -ne 0) { throw "common.db 重建失败（common_dict.txt 格式有误？）" }
if (Test-Path $verFile) {
    & $python.Source (Join-Path $repoRoot "tools\verify_resources.py") $verFile
    if ($LASTEXITCODE -ne 0) { throw "词库与 VERSION.json 对账失败" }
}
# 常用词表结构校验：重复行 / 音节数与字数不符 / 与 common.db 不一致
& $python.Source (Join-Path $repoRoot "tools\verify_common_dict.py")
if ($LASTEXITCODE -ne 0) { throw "常用词表校验失败（详见上面的问题清单）" }

# ---- 2. Rust 运行时 Release 编译（64 位 taishen_server.exe 单入口 taishen_step）----
# 必须步骤：CMake 只链接 target/release 下现成的静态库，不会触发 cargo。
# 漏掉本步会让新 C++ postcard 帧契约链接到旧 runtime.lib。
Write-Host ""
Write-Host "── 2/5 Rust 运行时 Release 编译 ──" -ForegroundColor Yellow
$runtimeLib = Join-Path $repoRoot "target\release\runtime.lib"
if (-not $SkipBuild) {
    Push-Location $repoRoot
    try {
        & cargo build --release -p runtime 2>&1
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release -p runtime failed" }
        Write-Host "[OK] runtime 静态库编译完成"
    } finally { Pop-Location }

    # 防呆：静态库必须不早于 crates/{runtime,core,dict}/src 下任一 .rs，否则说明 cargo 未真正重建
    if (-not (Test-Path $runtimeLib)) {
        Write-Host "[ERROR] runtime 静态库缺失: $runtimeLib" -ForegroundColor Red
        exit 1
    }
    $libTime = (Get-Item $runtimeLib).LastWriteTimeUtc
    $staleSource = @(
        (Join-Path $repoRoot "crates\runtime\src"),
        (Join-Path $repoRoot "crates\core\src"),
        (Join-Path $repoRoot "crates\dict\src")
    ) | ForEach-Object { Get-ChildItem $_ -Recurse -Filter *.rs } |
        Where-Object { $_.FullName -notmatch '\\src\\bin\\' -and $_.LastWriteTimeUtc -gt $libTime } |
        Select-Object -First 1
    if ($staleSource) {
        Write-Host "[ERROR] runtime 静态库早于源码: $($staleSource.FullName)" -ForegroundColor Red
        Write-Host "        cargo 未真正重建，拒绝打包" -ForegroundColor Red
        exit 1
    }
    Write-Host "[OK] 静态库时间戳校验通过" -ForegroundColor Green
} else {
    Write-Host "[SKIP] -SkipBuild"
}

# ---- 2b. 冻结解释器 standalone no_std 静态库（64 + 32 位，S0.5-5）----
# 宿主 DLL（taishen_ime.dll / taishen_ime_imm32.ime 及 _x86 版）只链接纯 no_std interp.lib，
# 严禁带入 Rust std 符号或 runtime.lib（零依赖门控）。
if (-not $SkipBuild) {
    $prevRustFlags = $env:RUSTFLAGS
    $hadRustFlags = Test-Path Env:RUSTFLAGS
    Push-Location $repoRoot
    try {
        $env:RUSTFLAGS = '-C panic=abort -C target-feature=+crt-static'
        foreach ($triple in @('x86_64-pc-windows-msvc', 'i686-pc-windows-msvc')) {
            & cargo build -p interp --release --features standalone-nostd --target $triple 2>&1
            if ($LASTEXITCODE -ne 0) { throw "cargo build -p interp ($triple) failed" }
            $interpLib = Join-Path $repoRoot "target\$triple\release\interp.lib"
            if (-not (Test-Path $interpLib)) {
                throw "interp standalone 静态库缺失: $interpLib"
            }
            $rawText = [System.Text.Encoding]::Latin1.GetString([System.IO.File]::ReadAllBytes($interpLib))
            if ($rawText.Contains('3std')) {
                throw "interp standalone 静态库不纯（含 std 符号）: $interpLib"
            }
            Write-Host "[OK] 冻结解释器静态库就绪且零 std: $triple" -ForegroundColor Green
        }
    } finally {
        if ($hadRustFlags) {
            $env:RUSTFLAGS = $prevRustFlags
        } else {
            Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
        }
        Pop-Location
    }
} else {
    Write-Host "[SKIP] -SkipBuild (interp standalone)"
}

# ---- 2c. 设置窗 Release 编译（S6-2/S6-3：九页 UI）----
# settings 是独立 crate（根 Cargo.toml 已 exclude，独立 platform\windows\settings\target），
# 不在 workspace members 内，必须用 --manifest-path 单独构建。
# install.nsi 的 SRC_* 全部指向 platform\windows\out\，故产物必须复制到该目录。
Write-Host ""
Write-Host "── 2c. 设置窗 Release 编译 ──" -ForegroundColor Yellow
$settingsManifest = Join-Path $repoRoot "platform\windows\settings\Cargo.toml"
$settingsExeBuilt = Join-Path $repoRoot "platform\windows\settings\target\release\taishen_settings.exe"
$winOutDir = Join-Path $repoRoot "platform\windows\out"
New-Item -ItemType Directory -Path $winOutDir -Force | Out-Null
if (-not $SkipBuild) {
    Push-Location $repoRoot
    try {
        & cargo build --release --manifest-path $settingsManifest 2>&1
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release --manifest-path platform\windows\settings\Cargo.toml failed" }
    } finally { Pop-Location }
} else {
    Write-Host "[SKIP] -SkipBuild (settings)"
}
if (-not (Test-Path $settingsExeBuilt)) {
    Write-Host "[ERROR] taishen_settings.exe 缺失: $settingsExeBuilt" -ForegroundColor Red
    exit 1
}
Copy-Item $settingsExeBuilt (Join-Path $winOutDir "taishen_settings.exe") -Force
Write-Host "[OK] taishen_settings.exe -> out\" -ForegroundColor Green

# ---- 3. CMake Release 编译 DLL ----
Write-Host ""
Write-Host "── 3/5 CMake Release 编译 ──" -ForegroundColor Yellow
$buildDir = Join-Path $repoRoot "platform\windows"
$uiAccessFlag = if ($UiAccess) { "ON" } else { "OFF" }
# PM: NMake generator 需要 MSVC 环境变量。普通 PowerShell 里 nmake 不在 PATH，
# 直接 cmake --build 会报 "Generator: execution of make failed"。
# 策略：PATH 里没有 nmake 时，定位 vcvars64.bat 并在同一 cmd 进程内完成构建。
if (-not $SkipBuild) {
    if (Get-Command nmake -ErrorAction SilentlyContinue) {
        Push-Location $buildDir
        try {
            & cmake -S . -B build -G "NMake Makefiles" "-DTAISHEN_ENABLE_UIACCESS=$uiAccessFlag" 2>&1
            if ($LASTEXITCODE -ne 0) { throw "CMake configure failed" }
            & cmake --build build --config Release 2>&1
            if ($LASTEXITCODE -ne 0) { throw "CMake build failed" }
            Write-Host "[OK] DLL 编译完成 (TAISHEN_ENABLE_UIACCESS=$uiAccessFlag)"
        } finally { Pop-Location }
    } else {
        $vcvars = $null
        # 1) 从 CMakeCache 记录的 cl.exe 反推 VS 根目录（最准，即配置生成时的真实工具链）
        $cacheFile = Join-Path $buildDir "build\CMakeCache.txt"
        if (Test-Path $cacheFile) {
            $m = Select-String -Path $cacheFile -Pattern '^CMAKE_CXX_COMPILER:FILEPATH=(.+)$' | Select-Object -First 1
            if ($m) {
                $clPath = $m.Matches.Groups[1].Value -replace '/', '\'
                if ($clPath -match '^(.*?)\\VC\\Tools\\MSVC\\[^\\]+\\bin\\Host[^\\]+\\') {
                    $cand = Join-Path $Matches[1] "VC\Auxiliary\Build\vcvars64.bat"
                    if (Test-Path $cand) { $vcvars = $cand }
                }
            }
        }
        # 2) vswhere（部分 BuildTools 独立安装不登记，可能查不到）
        if (-not $vcvars) {
            $vswhere = "C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe"
            if (Test-Path $vswhere) {
                $vsRoot = @(& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null) | Select-Object -First 1
                if ($vsRoot) {
                    $cand = Join-Path $vsRoot.Trim() "VC\Auxiliary\Build\vcvars64.bat"
                    if (Test-Path $cand) { $vcvars = $cand }
                }
            }
        }
        # 3) 兜底扫描安装目录，取最近修改的一个
        if (-not $vcvars) {
            # GitHub runner 的 VS 装在 C:\Program Files；本地 Build Tools 在 Program Files (x86)
            $scanned = @(
                "C:\Program Files\Microsoft Visual Studio\*\*\VC\Auxiliary\Build\vcvars64.bat",
                "C:\Program Files (x86)\Microsoft Visual Studio\*\*\VC\Auxiliary\Build\vcvars64.bat"
            ) | ForEach-Object { Get-ChildItem $_ -ErrorAction SilentlyContinue } |
                Sort-Object LastWriteTime -Descending | Select-Object -First 1
            if ($scanned) { $vcvars = $scanned.FullName }
        }
        if (-not $vcvars) {
            Write-Host "[ERROR] 未找到 vcvars64.bat，无法加载 MSVC 环境" -ForegroundColor Red
            Write-Host "        请在 Developer PowerShell 中执行，或先安装 VS Build Tools" -ForegroundColor Red
            exit 1
        }
        Write-Host "[ENV] MSVC: $vcvars"
        $cmdFile = Join-Path $env:TEMP "taishen-cmake-build.cmd"
        $lines = @(
            "@echo off"
            "call ""$vcvars"" >nul || exit /b 1"
            "cd /d ""$buildDir"" || exit /b 1"
            "cmake -S . -B build -G ""NMake Makefiles"" -DTAISHEN_ENABLE_UIACCESS=$uiAccessFlag || exit /b 1"
            "cmake --build build --config Release"
            "exit /b %ERRORLEVEL%"
        )
        Set-Content -Path $cmdFile -Value $lines -Encoding ascii
        & cmd /c $cmdFile 2>&1
        $buildCode = $LASTEXITCODE
        Remove-Item $cmdFile -Force -ErrorAction SilentlyContinue
        if ($buildCode -ne 0) { throw "CMake build failed (exit $buildCode)" }
        Write-Host "[OK] DLL 编译完成（MSVC 环境自动加载，TAISHEN_ENABLE_UIACCESS=$uiAccessFlag）" -ForegroundColor Green
    }

    if ($UiAccess) {
        $mtExe = (Get-Command mt.exe -ErrorAction SilentlyContinue)?.Source
        if (-not $mtExe) {
            $mtItem = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\mt.exe" -ErrorAction SilentlyContinue |
                Sort-Object FullName -Descending | Select-Object -First 1
            if ($mtItem) { $mtExe = $mtItem.FullName }
        }
        if (-not $mtExe -or -not (Test-Path $mtExe)) {
            throw "启用 -UiAccess 时未找到 mt.exe，无法校验 taishen_server.exe 内嵌清单"
        }
        $serverBuilt = Join-Path $buildDir "out\taishen_server.exe"
        $tmpManifest = Join-Path $env:TEMP ("taishen_server_manifest_" + $PID + ".xml")
        Remove-Item $tmpManifest -Force -ErrorAction SilentlyContinue
        & $mtExe -nologo "-inputresource:$serverBuilt;#1" "-out:$tmpManifest" 2>&1
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path $tmpManifest)) {
            throw "mt.exe 导出 taishen_server.exe 清单失败"
        }
        $manifestXml = Get-Content $tmpManifest -Raw -Encoding UTF8
        Remove-Item $tmpManifest -Force -ErrorAction SilentlyContinue
        if ($manifestXml -notmatch 'uiAccess\s*=\s*"true"') {
            throw "taishen_server.exe 清单校验失败：未包含 uiAccess=`"true`""
        }
        Write-Host "[OK] taishen_server.exe 清单已嵌入 uiAccess=`"true`"" -ForegroundColor Green
    }
} else {
    Write-Host "[SKIP] -SkipBuild"
}

# ---- 3b. CMake 32 位 DLL（32 位宿主用）----
# 32 位宿主进程的 TSF 从 WOW6432Node 读注册、加载 32 位 InprocServer；
# 缺这一步打出来的包在战网等 32 位应用里完全不出现输入法。
if (-not $SkipBuild) {
    $vcvars32 = $null
    if ($vcvars) { $vcvars32 = $vcvars -replace 'vcvars64\.bat$', 'vcvars32.bat' }
    if (-not $vcvars32 -or -not (Test-Path $vcvars32)) {
        $scanned32 = @(
            "C:\Program Files\Microsoft Visual Studio\*\*\VC\Auxiliary\Build\vcvars32.bat",
            "C:\Program Files (x86)\Microsoft Visual Studio\*\*\VC\Auxiliary\Build\vcvars32.bat"
        ) | ForEach-Object { Get-ChildItem $_ -ErrorAction SilentlyContinue } |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if ($scanned32) { $vcvars32 = $scanned32.FullName }
    }
    if (-not $vcvars32) {
        Write-Host "[ERROR] 未找到 vcvars32.bat，无法构建 32 位 DLL" -ForegroundColor Red
        exit 1
    }
    Write-Host "[ENV] MSVC x86: $vcvars32"
    $cmd32 = Join-Path $env:TEMP "taishen-cmake-build-x86.cmd"
    $lines32 = @(
        "@echo off"
        "call ""$vcvars32"" >nul || exit /b 1"
        "cd /d ""$buildDir"" || exit /b 1"
        "cmake -S . -B build_x86 -G ""NMake Makefiles"" || exit /b 1"
        "cmake --build build_x86 || exit /b 1"
        "exit /b %ERRORLEVEL%"
    )
    Set-Content -Path $cmd32 -Value $lines32 -Encoding ascii
    & cmd /c $cmd32 2>&1
    $buildCode32 = $LASTEXITCODE
    Remove-Item $cmd32 -Force -ErrorAction SilentlyContinue
    if ($buildCode32 -ne 0) { throw "CMake x86 build failed (exit $buildCode32)" }
    Write-Host "[OK] 32 位 DLL 编译完成" -ForegroundColor Green
} else {
    Write-Host "[SKIP] -SkipBuild (32 位 DLL)"
}

# ---- 3c. 代码签名（可选 -SignThumbprint；正式签名由 CI SignPath 流水线完成）----
# 签名必须在 Step 4 与 NSIS 之前直接签在 platform\windows\out\ 上：
# install.nsi 从该目录取二进制打包，保证安装包内外及 install\out\ 产物全部带签。
$signCert = $null
function Find-TaishenSignCert([string]$thumbprint) {
    $norm = $thumbprint.Trim().Replace(' ', '').ToUpperInvariant()
    if (-not $norm) { return $null }
    foreach ($store in @("Cert:\CurrentUser\My", "Cert:\LocalMachine\My")) {
        $found = Get-ChildItem $store -ErrorAction SilentlyContinue |
            Where-Object { $_.Thumbprint -and ($_.Thumbprint.ToUpperInvariant() -eq $norm) -and $_.HasPrivateKey } |
            Select-Object -First 1
        if ($found) { return $found }
    }
    return $null
}

function Sign-TaishenFile([object]$cert, [string]$filePath) {
    if (-not (Test-Path $filePath)) { return }
    $sig = Set-AuthenticodeSignature -FilePath $filePath -Certificate $cert -HashAlgorithm SHA256
    if (-not $sig -or $sig.Status -ne 'Valid') {
        $st = if ($sig) { "$($sig.Status): $($sig.StatusMessage)" } else { "null" }
        throw "代码签名失败: $filePath ($st)"
    }
    Write-Host "[SIGN] $([System.IO.Path]::GetFileName($filePath)) -> Valid" -ForegroundColor Green
}

# 未显式指定指纹时，自动套用本机自签证书（开发/自用场景）；CI 请用 -SignThumbprint 或 SignPath
if (-not $SkipSign -and -not $SignThumbprint) {
    $autoCert = Get-ChildItem "Cert:\CurrentUser\My", "Cert:\LocalMachine\My" -ErrorAction SilentlyContinue |
        Where-Object { $_.Subject -eq "CN=Taishen IME Dev" -and $_.HasPrivateKey } |
        Select-Object -First 1
    if ($autoCert) {
        $SignThumbprint = $autoCert.Thumbprint
        Write-Host "[OK] 自动检测到本机签名证书: $($autoCert.Subject) ($($autoCert.Thumbprint))" -ForegroundColor Green
    }
}

if (-not $SkipSign -and $SignThumbprint) {
    $signCert = Find-TaishenSignCert $SignThumbprint
    if (-not $signCert) {
        throw "未找到匹配指纹且含私钥的受信任签名证书: $SignThumbprint"
    }
    Write-Host ""
    Write-Host "── 3c. 代码签名 ($($signCert.Subject)) ──" -ForegroundColor Yellow
    $signTargets = @(
        "taishen_ime.dll",
        "taishen_ime_x86.dll",
        "taishen_server.exe",
        "taishen_ime_imm32.ime",
        "taishen_ime_imm32_x86.ime",
        "taishen_settings.exe"
    )
    foreach ($name in $signTargets) {
        Sign-TaishenFile $signCert (Join-Path $buildDir "out\$name")
    }
} else {
    if ($UiAccess) {
        Write-Host "[WARN] 未签名：uiAccess 不会生效，band 将停在 ZBID_DESKTOP(1)" -ForegroundColor Yellow
        Write-Host "       后果：任务栏搜索等高层窗口会遮挡候选窗。本地请先运行 tools/enable-uiaccess.ps1 生成证书，CI 请走 SignPath。" -ForegroundColor Yellow
        Write-Host "       如确实需要无签名的 uiAccess 产物（仅提交 SignPath 用），请加 -NoUiAccess 消除本告警。" -ForegroundColor Yellow
    } else {
        Write-Host "[INFO] 已按 -NoUiAccess 构建：无 uiAccess 清单，无需签名" -ForegroundColor Yellow
    }
}

# ---- 4. 收集产物到 out/ ----
Write-Host ""
Write-Host "── 4/5 收集产物 ──" -ForegroundColor Yellow
$outDir = Join-Path $repoRoot "install\out"
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

# DLL
$dllSrc = Join-Path $buildDir "out\taishen_ime.dll"
if (-not (Test-Path $dllSrc)) {
    # 尝试 build/Release
    $dllSrc = Join-Path $buildDir "build\Release\taishen_ime.dll"
}
if (Test-Path $dllSrc) {
    Copy-Item $dllSrc (Join-Path $outDir "taishen_ime.dll") -Force
    Write-Host "[OK] taishen_ime.dll"
} else {
    Write-Host "[ERROR] taishen_ime.dll not found at $dllSrc" -ForegroundColor Red
    Write-Host "  Build first: cd platform\windows && cmake --build build --config Release"
    exit 1
}

# IMM32 兼容层（V0.6：老游戏/老应用适配）。
# 缺这个文件时安装包只装 TSF 层，老应用里无法输入。
$imm32Src = Join-Path $buildDir "out\taishen_ime_imm32.ime"
if (-not (Test-Path $imm32Src)) {
    $imm32Src = Join-Path $buildDir "build\Release\taishen_ime_imm32.ime"
}
if (Test-Path $imm32Src) {
    Copy-Item $imm32Src (Join-Path $outDir "taishen_ime_imm32.ime") -Force
    Write-Host "[OK] taishen_ime_imm32.ime ($([math]::Round((Get-Item $imm32Src).Length/1KB,0)) KB)"
} else {
    Write-Host "[WARN] taishen_ime_imm32.ime 未找到——安装包将不含 IMM32 兼容层" -ForegroundColor Yellow
}

# 32 位 IMM32：32 位老游戏进程只能加载 32 位 .ime
$imm32X86Src = Join-Path $buildDir "out\taishen_ime_imm32_x86.ime"
if (Test-Path $imm32X86Src) {
    Copy-Item $imm32X86Src (Join-Path $outDir "taishen_ime_imm32_x86.ime") -Force
    Write-Host "[OK] taishen_ime_imm32_x86.ime ($([math]::Round((Get-Item $imm32X86Src).Length/1KB,0)) KB)"
} else {
    Write-Host "[WARN] taishen_ime_imm32_x86.ime 未找到——install\out 将缺少 32 位 IMM32" -ForegroundColor Yellow
}

# System dict DB
$sysDict = Join-Path $repoRoot "resources\system_dict.db"
if (Test-Path $sysDict) {
    Copy-Item $sysDict (Join-Path $outDir "system_dict.db") -Force
    Write-Host "[OK] system_dict.db ($([math]::Round((Get-Item $sysDict).Length/1MB,1)) MB)"
} else {
    Write-Host "[WARN] system_dict.db not found"
}

# System dict .bin (precompiled index)
# V0.5.13 P3：缺失、早于 .db 或魔数非当前容器格式（TSDICT06）→ 部署期预生成（build_index），
# 保证安装包自带最新 .bin，用户首启秒开（不再走 SQLite 全量重建 6-7s）
$sysBin = Join-Path $repoRoot "resources\system_dict.db.bin"
$needRebuildSysBin = -not (Test-Path $sysBin) -or
    ((Get-Item $sysBin).LastWriteTime -lt (Get-Item $sysDict).LastWriteTime)
if (-not $needRebuildSysBin) {
    $fs = [System.IO.File]::OpenRead($sysBin)
    try {
        $magicBuf = New-Object byte[] 8
        $readBytes = $fs.Read($magicBuf, 0, 8)
        $magicStr = if ($readBytes -eq 8) { [System.Text.Encoding]::ASCII.GetString($magicBuf) } else { "" }
        if ($magicStr -ne "TSDICT06") {
            Write-Host "[..] system_dict.db.bin 魔数 '$magicStr' != 'TSDICT06'，触发重建..." -ForegroundColor Yellow
            $needRebuildSysBin = $true
        }
    } finally { $fs.Dispose() }
}
if ($needRebuildSysBin) {
    Write-Host "[..] system_dict.db.bin 缺失/过期，部署期预生成（build_index）..." -ForegroundColor Yellow
    Push-Location $repoRoot
    try {
        & cargo run --release -p runtime --bin build_index -- $sysDict $sysBin 2>&1
        if ($LASTEXITCODE -ne 0) { throw "build_index failed" }
        Write-Host "[OK] build_index 完成"
    } finally { Pop-Location }
}
if (Test-Path $sysBin) {
    Copy-Item $sysBin (Join-Path $outDir "system_dict.db.bin") -Force
    Write-Host "[OK] system_dict.db.bin ($([math]::Round((Get-Item $sysBin).Length/1MB,1)) MB)"
} else {
    Write-Host "[WARN] system_dict.db.bin not found — first activation will build it (~6s)"
}

# Domains DB
$domainsDb = Join-Path $domainsDir "domains.db"
if (Test-Path $domainsDb) {
    $outDomainsDir = Join-Path $outDir "domains"
    New-Item -ItemType Directory -Path $outDomainsDir -Force | Out-Null
    Copy-Item $domainsDb (Join-Path $outDomainsDir "domains.db") -Force
    Write-Host "[OK] domains\domains.db ($([math]::Round((Get-Item $domainsDb).Length/1MB,1)) MB)"
} else {
    Write-Host "[WARN] domains.db not found — run tools/build_domains_db.py first"
}

# Common DB
if (Test-Path $commonDb) {
    Copy-Item $commonDb (Join-Path $outDir "common.db") -Force
    Write-Host "[OK] common.db ($([math]::Round((Get-Item $commonDb).Length/1KB,0)) KB)"
} else {
    Write-Host "[WARN] common.db not found — run tools/build_common_db.py first"
}

# bigram 搭配表（拆组/主排序打分用）
$bigramDb = Join-Path $repoRoot "resources\bigram.db"
if (Test-Path $bigramDb) {
    Copy-Item $bigramDb (Join-Path $outDir "bigram.db") -Force
    Write-Host "[OK] bigram.db ($([math]::Round((Get-Item $bigramDb).Length/1MB,1)) MB)"
    # 旧 .bin 缓存不得随包发布：缓存有效性按 mtime 判断，
    # 源库 mtime 比缓存旧时会被误用
    $staleBin = Join-Path $outDir "bigram.db.bin"
    if (Test-Path $staleBin) { Remove-Item $staleBin -Force -ErrorAction SilentlyContinue }
} else {
    Write-Host "[WARN] bigram.db not found — 拆组搭配排序将降级" -ForegroundColor Yellow
}

# 语言模型（自建多域 n-gram lm_ours.bin + 字级神经 LM neural_lm.bin；已移除 51.4 MB 废弃旧 LM）
$lmSrcDir = Join-Path $repoRoot "resources\lm"
if (Test-Path $lmSrcDir) {
    $outLmDir = Join-Path $outDir "lm"
    New-Item -ItemType Directory -Path $outLmDir -Force | Out-Null
    foreach ($legacyLm in @("lm_cache.bin", "lm_data.bin", "lm_words.json")) {
        $staleLm = Join-Path $outLmDir $legacyLm
        if (Test-Path $staleLm) { Remove-Item $staleLm -Force -ErrorAction SilentlyContinue }
    }
    foreach ($lmFile in @("lm_ours.bin", "neural_lm.bin")) {
        $fp = Join-Path $lmSrcDir $lmFile
        if (Test-Path $fp) {
            Copy-Item $fp (Join-Path $outLmDir $lmFile) -Force
            Write-Host "[OK] lm\$lmFile ($([math]::Round((Get-Item $fp).Length/1MB,2)) MB)"
        }
    }
}

# 32 位 TSF DLL（32 位宿主进程用）：缺它则战网等 32 位应用里完全不出现输入法
$dllX86Src = Join-Path $buildDir "out\taishen_ime_x86.dll"
if (Test-Path $dllX86Src) {
    Copy-Item $dllX86Src (Join-Path $outDir "taishen_ime_x86.dll") -Force
    Write-Host "[OK] taishen_ime_x86.dll ($([math]::Round((Get-Item $dllX86Src).Length/1KB,0)) KB)"
} else {
    Write-Host "[ERROR] taishen_ime_x86.dll 未找到：32 位构建失败，拒绝打包" -ForegroundColor Red
    exit 1
}

# V4 D2 进程外渲染服务（taishen_server.exe）：供 AppContainer / 任务栏搜索及跨宿主候选窗渲染
$serverSrc = Join-Path $buildDir "out\taishen_server.exe"
if (Test-Path $serverSrc) {
    Copy-Item $serverSrc (Join-Path $outDir "taishen_server.exe") -Force
    Write-Host "[OK] taishen_server.exe ($([math]::Round((Get-Item $serverSrc).Length/1KB,0)) KB)"
} else {
    Write-Host "[ERROR] taishen_server.exe 未找到：V4 D2 服务未构建，拒绝打包" -ForegroundColor Red
    exit 1
}

# 设置窗（S6-2/S6-3）：独立 Rust 进程，与 server 同目录
$settingsSrc = Join-Path $buildDir "out\taishen_settings.exe"
if (Test-Path $settingsSrc) {
    Copy-Item $settingsSrc (Join-Path $outDir "taishen_settings.exe") -Force
    Write-Host "[OK] taishen_settings.exe ($([math]::Round((Get-Item $settingsSrc).Length/1KB,0)) KB)"
} else {
    Write-Host "[ERROR] taishen_settings.exe 未找到：设置窗未构建，拒绝打包" -ForegroundColor Red
    exit 1
}

# ---- 5. NSIS 打包 ----
Write-Host ""
Write-Host "── 5/5 NSIS 打包 ──" -ForegroundColor Yellow
if (-not $SkipNSIS) {
    $nsisExe = (Get-Command makensis -ErrorAction SilentlyContinue)?.Source
    if (-not $nsisExe) {
        $nsisExe = "C:\Program Files (x86)\NSIS\makensis.exe"
    }
    $nsiScript = Join-Path $repoRoot "install\install.nsi"
    if (Test-Path $nsisExe -PathType Leaf) {
        Push-Location (Join-Path $repoRoot "install")
        try {
            & $nsisExe "/DVERSION=$Version" $nsiScript 2>&1
            if ($LASTEXITCODE -ne 0) { throw "NSIS failed" }
            $setupFile = Join-Path $repoRoot "install\TaishenIME-Setup-${Version}.exe"
            if (Test-Path $setupFile) {
                $size = [math]::Round((Get-Item $setupFile).Length/1MB, 1)
                Write-Host "[OK] $setupFile ($size MB)" -ForegroundColor Green
                if ($signCert -and -not $SkipSign) {
                    Sign-TaishenFile $signCert $setupFile
                }
            }
        } finally { Pop-Location }
    } else {
        Write-Host "[WARN] makensis not found — skipping NSIS. Install manually with install.ps1"
    }
} else {
    Write-Host "[SKIP] -SkipNSIS"
}

# ---- 完成 ----
Write-Host ""
Write-Host "============================================" -ForegroundColor Green
Write-Host "  打包完成 v${Version}" -ForegroundColor Green
Write-Host "  产物: install\out\ (直接安装: .\install\install.ps1)" -ForegroundColor Green
if (-not $SkipNSIS -and (Test-Path (Join-Path $repoRoot "install\TaishenIME-Setup-${Version}.exe"))) {
    Write-Host "  安装包: install\TaishenIME-Setup-${Version}.exe" -ForegroundColor Green
}
Write-Host "============================================" -ForegroundColor Green
