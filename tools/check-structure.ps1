# 泰深输入法架构边界自检脚本（对应 docs/ARCHITECT-V4.md §13.2）
# 用法：pwsh -NoProfile -File tools\check-structure.ps1 [-StrictLineLimit]

param(
    [switch]$StrictLineLimit
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path $PSScriptRoot -Parent
$failed = 0

Write-Host "=== 泰深架构边界自检 ===" -ForegroundColor Cyan

# 1. engine/ 禁止依赖 Windows crate
$engineToml = Join-Path $repoRoot "engine\Cargo.toml"
$winDeps = Select-String -Path $engineToml -Pattern '\b(windows|winapi|windows-sys)\b'
if ($winDeps) {
    Write-Host "[FAIL] engine/Cargo.toml 含 Windows 依赖：$winDeps" -ForegroundColor Red
    $failed++
} else {
    Write-Host "[OK]   engine/ 无 Windows crate 依赖" -ForegroundColor Green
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
# V4.2 起已移除 tsf_module.cpp 豁免；其余非 TSF 历史大文件按当前基线行数锁死棘轮上限（不得再增）
$lineLimit = 1200
$legacyRatchetCaps = @{
    "taishen_server.cpp"  = 1744
    "settings_window.cpp" = 1715
    "imm32_ime.cpp"       = 1438
}
$oversized = @()
$blocked = @()
Get-ChildItem (Join-Path $repoRoot "platform\windows\src") -Recurse -Include *.cpp,*.h | ForEach-Object {
    $lines = (Get-Content $_.FullName).Count
    if ($lines -gt 1000) {
        $oversized += [pscustomobject]@{ File = $_.Name; Lines = $lines }
    }
    if ($lines -gt $lineLimit) {
        $cap = $legacyRatchetCaps[$_.Name]
        if ($StrictLineLimit -or $null -eq $cap -or $lines -gt $cap) {
            $blocked += [pscustomobject]@{ File = $_.Name; Lines = $lines }
        }
    }
}
if ($oversized.Count -gt 0) {
    Write-Host "[INFO] 超 1000 行 C++ 文件（非 TSF 历史留存）：" -ForegroundColor Yellow
    $oversized | Sort-Object Lines -Descending | Format-Table -AutoSize | Out-String | Write-Host
} else {
    Write-Host "[OK]   platform/windows/src 单文件均 <= 1000 行" -ForegroundColor Green
}
if ($blocked.Count -gt 0) {
    Write-Host "[FAIL] 超 $lineLimit 行 C++ 文件（非历史棘轮或已突破上限/启用 -StrictLineLimit）：" -ForegroundColor Red
    $blocked | Sort-Object Lines -Descending | Format-Table -AutoSize | Out-String | Write-Host
    $failed++
}

if ($failed -gt 0) {
    Write-Host "`n[FAIL] 共 $failed 项边界检查失败" -ForegroundColor Red
    exit 1
}
Write-Host "[PASS] 架构边界检查通过" -ForegroundColor Green
exit 0
