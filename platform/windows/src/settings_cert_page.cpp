/// 现代化设置窗体 — 证书页（开发自签证书可选导入）
///
/// 从 settings_window.cpp 拆出，保持主文件不超过架构行数棘轮上限。

#include "settings_window.h"
#include "config_apply.h"
#include "debug_log.h"
#include "settings_ui_helpers.h"
#include "theme.h"
#include "ui_button.h"
#include "ui_combobox.h"
#include "ui_label.h"
#include "ui_render.h"
#include "voice_manager.h"

#include <algorithm>
#include <vector>
#include <windows.h>

namespace taishen {

using settings_ui::ActionRowLayout;
using settings_ui::CardLayout;
using settings_ui::FormRow;
using settings_ui::HintText;

// ===========================================================================
// 证书页（开发自签证书可选导入）
// ===========================================================================
namespace {

// 开发自签证书 SHA-1 指纹，与 certs/TaishenIME-Dev-Root.cer 保持一致
constexpr const char* kDevCertSha1Hex = "E940406690BC7898EEAE6889C5486C8AC9B053A6";

int HexNibble(char c)
{
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

/// 只读查询 LocalMachine\\Root 是否已存在开发自签证书（Windows uiAccess 校验目标库）
bool DevCertInstalledInRoot()
{
    BYTE hash[20] = {};
    for (size_t i = 0; i < sizeof(hash); ++i) {
        const int hi = HexNibble(kDevCertSha1Hex[i * 2]);
        const int lo = HexNibble(kDevCertSha1Hex[i * 2 + 1]);
        if (hi < 0 || lo < 0) {
            return false;
        }
        hash[i] = static_cast<BYTE>((hi << 4) | lo);
    }
    HCERTSTORE store = CertOpenStore(
        CERT_STORE_PROV_SYSTEM_W,
        0,
        0,
        CERT_SYSTEM_STORE_LOCAL_MACHINE | CERT_STORE_READONLY_FLAG,
        L"ROOT");
    if (store == nullptr) {
        return false;
    }
    PCCERT_CONTEXT found = CertFindCertificateInStore(
        store, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, 0, CERT_FIND_SHA1_HASH, hash, nullptr);
    const bool installed = (found != nullptr);
    if (found != nullptr) {
        CertFreeCertificateContext(found);
    }
    CertCloseStore(store, 0);
    return installed;
}

bool FileExistsRegular(const std::wstring& path)
{
    const DWORD attrs = GetFileAttributesW(path.c_str());
    return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

bool DirExistsRegular(const std::wstring& path)
{
    const DWORD attrs = GetFileAttributesW(path.c_str());
    return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
}

std::wstring ParentDirNoSlash(const std::wstring& path)
{
    std::wstring s = path;
    while (!s.empty() && (s.back() == L'\\' || s.back() == L'/')) {
        s.pop_back();
    }
    const size_t pos = s.find_last_of(L"\\/");
    return (pos == std::wstring::npos) ? std::wstring() : s.substr(0, pos);
}

std::wstring CurrentExeDirNoSlash()
{
    wchar_t exe[MAX_PATH] = {};
    if (GetModuleFileNameW(nullptr, exe, MAX_PATH) == 0) {
        return std::wstring();
    }
    return ParentDirNoSlash(exe);
}

std::wstring ProgramFilesInstallDirNoSlash()
{
    wchar_t pf[MAX_PATH] = {};
    if (GetEnvironmentVariableW(L"ProgramFiles", pf, MAX_PATH) == 0) {
        return std::wstring();
    }
    return std::wstring(pf) + L"\\TaishenIME";
}

/// 定位 tools\enable-uiaccess.ps1：优先安装目录（exe 同级），其次 %ProgramFiles%\TaishenIME，
/// 最后兼容开发树（platform\windows\out → 仓库根\tools）与 dllDir 回退。
std::wstring ResolveUiAccessScriptPath(const std::wstring& dllDir)
{
    std::vector<std::wstring> candidates;
    const std::wstring exeDir = CurrentExeDirNoSlash();
    if (!exeDir.empty()) {
        candidates.push_back(exeDir + L"\\tools\\enable-uiaccess.ps1");
    }
    const std::wstring pfDir = ProgramFilesInstallDirNoSlash();
    if (!pfDir.empty()) {
        candidates.push_back(pfDir + L"\\tools\\enable-uiaccess.ps1");
    }
    if (!exeDir.empty()) {
        // 开发态从 platform\windows\out 直接运行时的仓库根回退
        const std::wstring winDir = ParentDirNoSlash(exeDir);
        const std::wstring platDir = ParentDirNoSlash(winDir);
        const std::wstring repoDir = ParentDirNoSlash(platDir);
        if (!repoDir.empty()) {
            candidates.push_back(repoDir + L"\\tools\\enable-uiaccess.ps1");
        }
    }
    if (!dllDir.empty()) {
        std::wstring base = dllDir;
        while (!base.empty() && (base.back() == L'\\' || base.back() == L'/')) {
            base.pop_back();
        }
        if (!base.empty()) {
            candidates.push_back(base + L"\\tools\\enable-uiaccess.ps1");
        }
    }
    for (const auto& p : candidates) {
        if (FileExistsRegular(p)) {
            return p;
        }
    }
    return candidates.empty() ? L"tools\\enable-uiaccess.ps1" : candidates.front();
}

/// 定位 tools 文件夹（优先脚本所在目录，便于用户打开后直接看到 enable-uiaccess.ps1）
std::wstring ResolveToolsDir(const std::wstring& dllDir)
{
    const std::wstring scriptPath = ResolveUiAccessScriptPath(dllDir);
    if (FileExistsRegular(scriptPath)) {
        const std::wstring dir = ParentDirNoSlash(scriptPath);
        if (DirExistsRegular(dir)) {
            return dir;
        }
    }
    const std::wstring exeDir = CurrentExeDirNoSlash();
    if (!exeDir.empty() && DirExistsRegular(exeDir + L"\\tools")) {
        return exeDir + L"\\tools";
    }
    const std::wstring pfDir = ProgramFilesInstallDirNoSlash();
    if (!pfDir.empty() && DirExistsRegular(pfDir + L"\\tools")) {
        return pfDir + L"\\tools";
    }
    return !exeDir.empty() ? exeDir : pfDir;
}

} // namespace

void CSettingsWindow::RefreshCertStatus()
{
    const bool installed = DevCertInstalledInRoot();
    if (m_lblCertStatus != nullptr) {
        m_lblCertStatus->SetText(
            installed ? L"状态：已导入（任务栏搜索框与管理员窗口已支持）"
                      : L"状态：未导入（常规桌面应用与游戏不受影响）");
    }
    if (m_btnImportCert != nullptr) {
        m_btnImportCert->SetText(installed ? L"重新校验证书" : L"一键导入证书");
    }
}

void CSettingsWindow::BuildCertPage()
{
    UILayout* page = m_pageRoots[7];

    // 卡片 1：开发版签名证书与一键脚本导入
    auto* card1 = new CardLayout(L"开发版签名证书（任务栏搜索 / 管理员窗口支持）");

    m_lblCertStatus = new UILabel(L"状态：检测中…");
    m_lblCertStatus->SetBold(true);
    card1->AddChild(m_lblCertStatus);

    card1->AddChild(new HintText(
        L"Windows 要求任务栏搜索框、开始菜单及管理员权限窗口内的输入法候选窗具备受信任代码签名（uiAccess）。"
        L"不导入证书不影响日常桌面软件与游戏中的中文输入；导入后本机会信任该开发者自签证书签名的程序。",
        3));

    card1->AddChild(new HintText(
        L"证书主题：CN=Taishen IME Dev    有效期：2026-11-23 至 2031-11-23", 2));

    card1->AddChild(new HintText(
        L"SHA-256 指纹：F8D7 4FAE F3C4 A510 A89E F950 9A79 84D5\n"
        L"81AA 6D42 8F2B E0E1 8190 3B5B 3FB7 01C0",
        2));

    const std::wstring scriptPath = ResolveUiAccessScriptPath(m_dllDir);
    card1->AddChild(new HintText(L"脚本位置：" + scriptPath, 2));

    auto* actions = new ActionRowLayout();
    m_btnImportCert = new UIButton(L"一键导入证书");
    m_btnImportCert->SetPrimary(true);
    m_btnImportCert->SetOnClick([this]() { OnRunCertScript(); });

    auto* btnOpenTools = new UIButton(L"打开 tools 文件夹");
    btnOpenTools->SetOnClick([this]() { OnOpenToolsFolder(); });

    auto* btnRefresh = new UIButton(L"刷新状态");
    btnRefresh->SetOnClick([this]() { RefreshCertStatus(); });

    actions->AddChild(m_btnImportCert);
    actions->AddChild(btnOpenTools);
    actions->AddChild(btnRefresh);
    card1->AddChild(actions);

    card1->AddChild(new HintText(
        L"点击「一键导入证书」将以可见管理员终端运行 tools\\enable-uiaccess.ps1，全程展示指纹校验与导入结果，"
        L"并在完成后自动重启输入法后台服务（本设置窗会随之关闭，属正常现象）。",
        2));

    page->AddChild(card1);

    // 卡片 2：手动运行与撤销说明
    auto* card2 = new CardLayout(L"自行审查与手动运行（可选）");
    card2->AddChild(new HintText(
        L"如果你希望先审阅脚本内容再自行执行：点击上方「打开 tools 文件夹」，查看 enable-uiaccess.ps1，"
        L"然后以管理员身份运行 PowerShell 执行：\n"
        L"powershell -NoProfile -ExecutionPolicy Bypass -File enable-uiaccess.ps1\n"
        L"如需撤销证书，附加 -Remove 参数运行即可；卸载泰深输入法时也会自动清理该证书。",
        5));
    page->AddChild(card2);

    RefreshCertStatus();
}

void CSettingsWindow::OnRunCertScript()
{
    const std::wstring scriptPath = ResolveUiAccessScriptPath(m_dllDir);
    if (!FileExistsRegular(scriptPath)) {
        const std::wstring msg =
            L"未找到证书导入脚本：\n" + scriptPath +
            L"\n\n请重新运行泰深输入法安装程序，或点击「打开 tools 文件夹」检查目录。";
        MessageBoxW(Hwnd(), msg.c_str(), L"泰深输入法", MB_OK | MB_ICONWARNING);
        return;
    }

    if (DevCertInstalledInRoot()) {
        const int ans = MessageBoxW(
            Hwnd(),
            L"本机受信任根证书库中已存在开发版证书。\n\n"
            L"是否仍要以管理员终端重新运行 enable-uiaccess.ps1 校验签名并重启服务？",
            L"泰深输入法",
            MB_YESNO | MB_ICONQUESTION);
        if (ans != IDYES) {
            return;
        }
    }

    const std::wstring toolsDir = ParentDirNoSlash(scriptPath);
    const std::wstring params =
        L"-NoProfile -ExecutionPolicy Bypass -File \"" + scriptPath + L"\"";

    SHELLEXECUTEINFOW sei{};
    sei.cbSize = sizeof(sei);
    sei.hwnd = Hwnd();
    sei.lpVerb = L"runas";
    sei.lpFile = L"powershell.exe";
    sei.lpParameters = params.c_str();
    sei.lpDirectory = toolsDir.empty() ? nullptr : toolsDir.c_str();
    sei.nShow = SW_SHOWNORMAL;

    if (!ShellExecuteExW(&sei)) {
        const DWORD err = GetLastError();
        if (err != ERROR_CANCELLED) {
            MessageBoxW(
                Hwnd(),
                L"启动管理员 PowerShell 失败。\n\n"
                L"请点击「打开 tools 文件夹」，手动以管理员身份运行 enable-uiaccess.ps1。",
                L"泰深输入法",
                MB_OK | MB_ICONWARNING);
        }
        return;
    }

    RefreshCertStatus();
}

void CSettingsWindow::OnOpenToolsFolder()
{
    const std::wstring toolsDir = ResolveToolsDir(m_dllDir);
    if (toolsDir.empty() || !DirExistsRegular(toolsDir)) {
        const std::wstring msg =
            L"未找到 tools 文件夹：\n" + toolsDir +
            L"\n\n请确认已正确安装泰深输入法。";
        MessageBoxW(Hwnd(), msg.c_str(), L"泰深输入法", MB_OK | MB_ICONWARNING);
        return;
    }
    ShellExecuteW(Hwnd(), L"open", toolsDir.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
}

} // namespace taishen
