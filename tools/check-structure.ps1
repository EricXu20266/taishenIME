# 泰深输入法架构边界自检脚本（对应 docs/ARCHITECT-V4.md §13.2 & docs/ARCHITECTURE-OMNIPLATFORM.md §2.3/§9）
# 用法：pwsh -NoProfile -File tools\check-structure.ps1 [-StrictLineLimit]

param(
    [switch]$StrictLineLimit
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path $PSScriptRoot -Parent
$failed = 0

Write-Host "=== 泰深架构边界自检 ===" -ForegroundColor Cyan

# 1. workspace 核心 crates 禁止直接依赖 Windows crate
$crateTomls = @((Join-Path $repoRoot "Cargo.toml")) + @(
    Get-ChildItem (Join-Path $repoRoot "crates") -Filter "Cargo.toml" -Recurse | ForEach-Object { $_.FullName }
)
# 检查项 1 正则修正（WP-S6-2a + 审计补强）：原正则 `[^#]*\bwindows\b` 会误报任何含 windows
# 词的行，包括根 Cargo.toml exclude 里的路径字符串 "platform/windows/settings"（任务单要求的
# 路径，必然含 windows 词）。改为精确匹配三种合法 TOML 依赖写法，同时不误报路径字符串与
# [target.'cfg(windows)'] 段头：
#   1) 行首 key：windows = / winapi = / windows-sys =
#   2) 点号 key：dependencies.windows = （合法 TOML dotted key）
#   3) 段头：[dependencies.windows]
# 缺 2)、3) 会漏检，故一并纳入。
$winDepPattern = '^\s*(windows|winapi|windows-sys)\s*=' +
                 '|^\s*dependencies\.(windows|winapi|windows-sys)\s*=' +
                 '|^\s*\[dependencies\.(windows|winapi|windows-sys)\]'
$winDeps = Select-String -Path $crateTomls -Pattern $winDepPattern
if ($winDeps) {
    Write-Host "[FAIL] 核心 crate Cargo.toml 含 Windows 依赖：$winDeps" -ForegroundColor Red
    $failed++
} else {
    Write-Host "[OK]   workspace 核心 crates 无 Windows crate 依赖" -ForegroundColor Green
}

# 2. 词库清单与常用词表一致性
$python = (Get-Command python -ErrorAction SilentlyContinue) ?? (Get-Command python3 -ErrorAction SilentlyContinue)
$sysDb = Join-Path $repoRoot "resources\system_dict.db"
if (-not (Test-Path $sysDb)) {
    Write-Host "[SKIP] resources/system_dict.db 不存在（未同步词库产物），跳过词库一致性校验" -ForegroundColor Yellow
} elseif ($python) {
    # 失败时必须把脚本明细（哪个 db、清单值 vs 实际值）透出到 CI 日志；
    # 原来 | Out-Null 只留一行 [FAIL]，无法判断是资产不一致还是清单过期。
    $verifyResources = & $python.Source (Join-Path $repoRoot "tools\verify_resources.py") (Join-Path $repoRoot "resources\VERSION.json") 2>&1 | Out-String
    if ($LASTEXITCODE -eq 0) {
        Write-Host "[OK]   resources/VERSION.json 对账通过" -ForegroundColor Green
    } else {
        Write-Host "[FAIL] resources/VERSION.json 对账失败" -ForegroundColor Red
        Write-Host $verifyResources.TrimEnd()
        $failed++
    }
    $verifyCommon = & $python.Source (Join-Path $repoRoot "tools\verify_common_dict.py") 2>&1 | Out-String
    if ($LASTEXITCODE -eq 0) {
        Write-Host "[OK]   common_dict.txt 与 common.db 一致" -ForegroundColor Green
    } else {
        Write-Host "[FAIL] common_dict.txt 校验失败" -ForegroundColor Red
        Write-Host $verifyCommon.TrimEnd()
        $failed++
    }
}

# 3. platform/windows/src 单文件行数检查（V4 目标 <= 1000，硬阻断上限 1200）
# V4.2 起已移除 tsf_module.cpp 豁免；2026-12-05 起历史大文件全部拆分达标，棘轮表清空，统一按硬上限判定。
$lineLimit = 1200
$oversized = @()
$blocked = @()
Get-ChildItem (Join-Path $repoRoot "platform\windows\src") -Recurse -Include *.cpp,*.h | ForEach-Object {
    $lines = (Get-Content $_.FullName).Count
    if ($lines -gt 1000) {
        $oversized += [pscustomobject]@{ File = $_.Name; Lines = $lines }
    }
    if ($lines -gt $lineLimit) {
        $blocked += [pscustomobject]@{ File = $_.Name; Lines = $lines }
    }
}
if ($oversized.Count -gt 0) {
    Write-Host "[INFO] 超 1000 行 C++ 文件：" -ForegroundColor Yellow
    $oversized | Sort-Object Lines -Descending | Format-Table -AutoSize | Out-String | Write-Host
} else {
    Write-Host "[OK]   platform/windows/src 单文件均 <= 1000 行" -ForegroundColor Green
}
if ($blocked.Count -gt 0) {
    Write-Host "[FAIL] 超 $lineLimit 行 C++ 文件：" -ForegroundColor Red
    $blocked | Sort-Object Lines -Descending | Format-Table -AutoSize | Out-String | Write-Host
    $failed++
}

# 4. 全平台 workspace 依赖矩阵、N2、C1 红项、C2、N12（S0-3）
if ($python) {
    $omniCheck = & $python.Source (Join-Path $repoRoot "tools\check_structure.py") 2>&1 | Out-String
    Write-Host $omniCheck.TrimEnd()
    if ($LASTEXITCODE -ne 0) {
        $failed++
    }
}

# 5. α 完备性门禁（FIX-PLAN-OMNIPLATFORM §零）：classify.toml alpha_fields ↔ EditState 双向对账
if ($python) {
    $alphaCheck = & $python.Source (Join-Path $repoRoot "tools\check_alpha.py") 2>&1 | Out-String
    Write-Host $alphaCheck.TrimEnd()
    if ($LASTEXITCODE -ne 0) {
        $failed++
    }
}

if ($failed -gt 0) {
    Write-Host "`n[FAIL] 共 $failed 项边界检查失败" -ForegroundColor Red
    exit 1
}
Write-Host "[PASS] 架构边界检查通过" -ForegroundColor Green
exit 0
