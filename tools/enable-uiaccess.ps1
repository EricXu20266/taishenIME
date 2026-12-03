# ============================================================
#  泰深输入法 — 开发版自签证书导入 / 任务栏搜索框支持脚本
# ============================================================
#  用途：
#    Windows 要求任务栏搜索框、开始菜单与管理员权限窗口内的输入法候选窗
#    具备受信任代码签名（uiAccess="true"）。
#    本脚本提供透明、可审计的按需启用方式：
#      1. 校验安装包附带的 TaishenIME-Dev-Root.cer 指纹（防篡改）
#      2. 导入至本机「受信任的根证书颁发机构」（Cert:\LocalMachine\Root）
#      3. 校验 taishen_server.exe 签名生效并重启服务，无需重启电脑
#
#  用法（管理员权限）：
#    导入证书：powershell -NoProfile -ExecutionPolicy Bypass -File tools\enable-uiaccess.ps1
#    移除证书：powershell -NoProfile -ExecutionPolicy Bypass -File tools\enable-uiaccess.ps1 -Remove
# ============================================================
param(
    [switch]$Remove,
    [switch]$NoPause
)

$ErrorActionPreference = "Stop"

$kExpectedSha1   = "E940406690BC7898EEAE6889C5486C8AC9B053A6"
$kExpectedSha256 = "F8D74FAEF3C4A510A89EF9509A7984D581AA6D428F2BE0E181903B5B3FB701C0"

function Wait-BeforeExit {
    param([int]$Code = 0)
    if (-not $NoPause) {
        Write-Host ""
        try {
            [void](Read-Host "按回车键关闭窗口")
        } catch {
            # 非交互输入流忽略
        }
    }
    exit $Code
}

function Restart-TaishenServer {
    param([string]$ServerExe)
    if (-not (Test-Path $ServerExe)) { return }
    Stop-Process -Name "taishen_server" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
    # 通过 explorer.exe 以普通交互桌面令牌拉起，确保 uiAccess="true" 生效且不以管理员权限常驻
    Start-Process explorer.exe -ArgumentList ('"' + $ServerExe + '"')
    Write-Host "[OK] 已重启 taishen_server.exe" -ForegroundColor Green
}

try {
    Write-Host "============================================" -ForegroundColor Cyan
    if ($Remove) {
        Write-Host "  泰深输入法 — 移除开发版自签证书" -ForegroundColor Cyan
    } else {
        Write-Host "  泰深输入法 — 导入开发版自签证书 (uiAccess)" -ForegroundColor Cyan
    }
    Write-Host "============================================" -ForegroundColor Cyan
    Write-Host ""

    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        Write-Host "[ERROR] 需要管理员权限才能操作本机受信任根证书（LocalMachine\Root）。" -ForegroundColor Red
        Write-Host "        请右键「以管理员身份运行」PowerShell 后执行本脚本，" -ForegroundColor Yellow
        Write-Host "        或在「泰深设置 -> 证书」页面点击「一键导入证书」。" -ForegroundColor Yellow
        Wait-BeforeExit 1
    }

    $scriptParent = Split-Path $PSScriptRoot -Parent
    $pfDir = Join-Path $env:ProgramFiles "TaishenIME"

    # 定位安装目录（优先脚本上级目录，回退 %ProgramFiles%\TaishenIME）
    $installDir = $pfDir
    if ((Test-Path (Join-Path $scriptParent "TaishenIME-Dev-Root.cer")) -or
        (Test-Path (Join-Path $scriptParent "taishen_server.exe"))) {
        $installDir = $scriptParent
    }

    # ── 分支 A：移除已导入的开发版自签证书 ──
    if ($Remove) {
        $removed = 0
        foreach ($storePath in @("Cert:\LocalMachine\Root", "Cert:\CurrentUser\Root")) {
            $foundCerts = Get-ChildItem $storePath -ErrorAction SilentlyContinue |
                Where-Object { $_.Thumbprint -eq $kExpectedSha1 }
            foreach ($m in $foundCerts) {
                Remove-Item -Path $m.PSPath -Force
                $removed++
                Write-Host "[OK] 已从 $storePath 移除证书 ($($m.Subject))" -ForegroundColor Green
            }
        }
        if ($removed -eq 0) {
            Write-Host "[INFO] 本机受信任根证书库中未找到泰深开发版证书，无需清理。" -ForegroundColor Yellow
        }
        $installedServer = Join-Path $installDir "taishen_server.exe"
        if (Test-Path $installedServer) {
            Restart-TaishenServer $installedServer
        }
        Write-Host ""
        Write-Host "[完成] 证书已移除。常规桌面应用不受影响。" -ForegroundColor Green
        Wait-BeforeExit 0
    }

    # ── 分支 B：标准安装用户路径（导入安装包附带的 TaishenIME-Dev-Root.cer，零 SDK 依赖）──
    $cerCandidates = @(
        (Join-Path $installDir "TaishenIME-Dev-Root.cer"),
        (Join-Path $pfDir "TaishenIME-Dev-Root.cer"),
        (Join-Path $scriptParent "certs\TaishenIME-Dev-Root.cer")
    )
    $cerPath = $cerCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1

    if ($cerPath) {
        Write-Host "[1/4] 校验开发版证书文件: $cerPath"
        $actualSha256 = (Get-FileHash -Path $cerPath -Algorithm SHA256).Hash.ToUpperInvariant()
        if ($actualSha256 -ne $kExpectedSha256) {
            throw "证书文件 SHA-256 校验不匹配！预期=$kExpectedSha256 实际=$actualSha256"
        }
        $cerObj = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2 $cerPath
        if ($cerObj.Thumbprint.ToUpperInvariant() -ne $kExpectedSha1) {
            throw "证书 SHA-1 指纹不匹配！预期=$kExpectedSha1 实际=$($cerObj.Thumbprint)"
        }
        Write-Host "[OK] 证书指纹核验通过: $($cerObj.Subject) (SHA-256 匹配)" -ForegroundColor Green

        Write-Host "[2/4] 检查并导入至本机受信任根证书库 (Cert:\LocalMachine\Root)..."
        $inRoot = Get-ChildItem Cert:\LocalMachine\Root -ErrorAction SilentlyContinue |
            Where-Object { $_.Thumbprint -eq $kExpectedSha1 } |
            Select-Object -First 1
        if ($inRoot) {
            Write-Host "[OK] 证书已存在于 LocalMachine\Root，无需重复导入。" -ForegroundColor Green
        } else {
            Import-Certificate -FilePath $cerPath -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
            Write-Host "[OK] 证书已导入至 Cert:\LocalMachine\Root" -ForegroundColor Green
        }

        Write-Host "[3/4] 校验已安装程序签名状态..."
        $dstServer = Join-Path $installDir "taishen_server.exe"
        if (-not (Test-Path $dstServer)) {
            $dstServer = Join-Path $pfDir "taishen_server.exe"
        }
        if (Test-Path $dstServer) {
            $sig = Get-AuthenticodeSignature -FilePath $dstServer
            Write-Host "[INFO] taishen_server.exe 签名状态: $($sig.Status)"
            if ($sig.Status -eq 'Valid') {
                Write-Host "[OK] 签名链已受本机信任，uiAccess=`"true`" 条件就绪。" -ForegroundColor Green
            } else {
                Write-Host "[WARN] taishen_server.exe 当前签名状态为 $($sig.Status)（若为未签名开发版，需先用 .\package.ps1 构建签名）。" -ForegroundColor Yellow
            }

            Write-Host "[4/4] 重启泰深后台服务使任务栏搜索框支持立即生效..."
            Write-Host "      （若设置窗口正打开，服务重启时会自动关闭，属正常现象）" -ForegroundColor DarkGray
            Restart-TaishenServer $dstServer
        } else {
            Write-Host "[WARN] 未在 $installDir 找到 taishen_server.exe，证书已导入完成。" -ForegroundColor Yellow
        }

        Write-Host ""
        Write-Host "[完成] 任务栏搜索框与管理员权限窗口候选窗支持已就绪。" -ForegroundColor Green
        Write-Host "       提示：重新打开一次任务栏搜索框或重启正在打字的程序即可生效；" -ForegroundColor Gray
        Write-Host "       如需撤销本证书，可运行本脚本并附加 -Remove 参数（卸载输入法时也会自动清理）。" -ForegroundColor Gray
        Wait-BeforeExit 0
    }

    # ── 分支 C：源码开发树兜底路径（本地无预签证书，使用 Windows SDK 重嵌清单并自签）──
    # 安全门：标准安装环境（%ProgramFiles% 下已有 taishen_server.exe）缺失证书时，
    # 不进入自签/改 exe/写自启的重签流程——宁可报错让用户重装，也不做高危动作。
    $pfServer = Join-Path $pfDir "taishen_server.exe"
    if ((Test-Path $pfServer) -and -not (Test-Path (Join-Path $scriptParent "platform\windows\out\taishen_server.exe"))) {
        throw "未找到 TaishenIME-Dev-Root.cer：安装目录中的证书文件可能被安全软件删除。请重新运行安装程序修复，或手动运行 tools\enable-uiaccess.ps1 -Remove 清理后重装。"
    }

    $srcServer = Join-Path $scriptParent "platform\windows\out\taishen_server.exe"
    if (-not (Test-Path $srcServer)) {
        $srcServer = Join-Path $scriptParent "install\out\taishen_server.exe"
    }
    if (-not (Test-Path $srcServer)) {
        throw "未找到 TaishenIME-Dev-Root.cer 或 taishen_server.exe，请先通过官方安装程序安装泰深输入法。"
    }

    Write-Host "[DEV] 未找到预签证书文件，进入本地开发重签模式..." -ForegroundColor Yellow
    $cert = Get-ChildItem Cert:\CurrentUser\My, Cert:\LocalMachine\My -ErrorAction SilentlyContinue |
        Where-Object { $_.Subject -eq "CN=Taishen IME Dev" -and $_.HasPrivateKey } |
        Select-Object -First 1
    if (-not $cert) {
        $subject = "CN=TaishenIME Local uiAccess"
        $cert = Get-ChildItem Cert:\LocalMachine\My -ErrorAction SilentlyContinue |
            Where-Object { $_.Subject -eq $subject -and $_.HasPrivateKey } |
            Select-Object -First 1
        if (-not $cert) {
            Write-Host "[..] 创建本机开发自签代码签名证书..."
            $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject `
                -CertStoreLocation Cert:\LocalMachine\My -NotAfter (Get-Date).AddYears(5)
        }
    }

    $inRoot = Get-ChildItem Cert:\LocalMachine\Root -ErrorAction SilentlyContinue |
        Where-Object { $_.Thumbprint -eq $cert.Thumbprint } |
        Select-Object -First 1
    if (-not $inRoot) {
        $tmpCer = Join-Path $env:TEMP "taishen_uiaccess.cer"
        Export-Certificate -Cert $cert -FilePath $tmpCer -Force | Out-Null
        Import-Certificate -FilePath $tmpCer -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
        Remove-Item $tmpCer -Force -ErrorAction SilentlyContinue
    }

    New-Item -ItemType Directory -Force -Path $pfDir | Out-Null
    Stop-Process -Name "taishen_server" -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 200
    $dstServer = Join-Path $pfDir "taishen_server.exe"
    Copy-Item $srcServer $dstServer -Force

    $mt = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\mt.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1
    if (-not $mt) {
        throw "未找到 Windows SDK mt.exe，无法在本地开发模式下重写 uiAccess manifest"
    }
    $signtool = Join-Path (Split-Path $mt.FullName -Parent) "signtool.exe"
    if ((Get-AuthenticodeSignature $dstServer).Status -ne 'NotSigned' -and (Test-Path $signtool)) {
        & $signtool remove /s $dstServer | Out-Null
    }

    $manifestPath = Join-Path $env:TEMP "taishen_server_uiaccess.manifest"
    @"
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="true" />
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"@ | Set-Content -Path $manifestPath -Encoding UTF8
    & $mt.FullName -manifest $manifestPath -outputresource:"$dstServer;#1" | Out-Null
    Remove-Item $manifestPath -Force -ErrorAction SilentlyContinue
    if ($LASTEXITCODE -ne 0) { throw "mt.exe 嵌入 manifest 失败" }

    $sig = Set-AuthenticodeSignature -FilePath $dstServer -Certificate $cert -HashAlgorithm SHA256
    if ($sig.Status -ne 'Valid') {
        throw "代码签名失败: $($sig.Status) $($sig.StatusMessage)"
    }
    Set-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" `
        -Name "TaishenIMEServer" -Value ('"' + $dstServer + '"')
    Restart-TaishenServer $dstServer
    Write-Host "[完成] 本地开发版 taishen_server.exe (uiAccess=true) 已签名并启动。" -ForegroundColor Green
    Wait-BeforeExit 0
} catch {
    Write-Host ""
    Write-Host "[ERROR] 执行失败: $($_.Exception.Message)" -ForegroundColor Red
    Wait-BeforeExit 1
}
