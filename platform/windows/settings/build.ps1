# 泰深输入法设置窗构建脚本（WP-S6-2a P1-0 · 构建可复现）
#
# 三个坑的处置（PLAN.md §1.3，Phase 0 实测）：
# - 坑 1 cargo 拉不到依赖：仓库根 .cargo/config.toml 的 [net] git-fetch-with-cli = true 已解。
# - 坑 2 构建失败却显示成功：本脚本显式检查 $LASTEXITCODE，非 0 即 exit 1。
# - 坑 3 长命令被判无输出：输出走 Tee-Object 逐行落盘 build.log，不用 Select-Object -Last N。

$settingsDir = $PSScriptRoot
$exe = Join-Path $settingsDir 'target\release\taishen_settings.exe'
$log = Join-Path $settingsDir 'build.log'

Set-Location $settingsDir

cargo build --release 2>&1 | Tee-Object -FilePath $log
$code = $LASTEXITCODE
if ($code -ne 0) {
    Write-Host "BUILD FAILED: cargo exit code $code"
    exit 1
}

Write-Host "BUILD OK: $exe"
exit 0