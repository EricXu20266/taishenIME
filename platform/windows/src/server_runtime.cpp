/// 泰深输入法进程外服务端 — 进程环境、安全描述符与崩溃取证
///
/// 职责：
///   1. 路径解析（词库目录 / 配置目录，适配 Program Files uiAccess 部署与开发期仓库目录）；
///   2. 当前用户 SID 与受限 SDDL 构造（命名管道 DACL、单实例互斥体 DACL）；
///   3. 单元完整性等级、限频日志、uiAccess 版本让位；
///   4. 未处理异常兜底：写 Minidump 并留可见日志。

#include "server_state.h"

#include <dbghelp.h>
#include <sddl.h>
#include <shellapi.h>

#include <atomic>
#include <cstdio>
#include <cwctype>
#include <string>
#include <vector>

#include "debug_log.h"
#include "render_ipc.h"
#include "tsf_keyevent.h"

namespace taishen {
namespace server {

namespace {

std::wstring EnsureTrailingSlashW(const std::wstring& s)
{
    if (s.empty()) {
        return L"";
    }
    if (s.back() == L'\\' || s.back() == L'/') {
        return s;
    }
    return s + L"\\";
}

bool IsPathUnderDirInsensitive(const std::wstring& path, const std::wstring& dir)
{
    const std::wstring normDir = EnsureTrailingSlashW(dir);
    if (normDir.empty() || path.size() < normDir.size()) {
        return false;
    }
    for (size_t i = 0; i < normDir.size(); ++i) {
        const wchar_t a = (path[i] == L'/') ? L'\\' : std::towlower(path[i]);
        const wchar_t b = (normDir[i] == L'/') ? L'\\' : std::towlower(normDir[i]);
        if (a != b) {
            return false;
        }
    }
    return true;
}

std::wstring GetCurrentUserSidString()
{
    HANDLE hToken = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &hToken)) {
        return L"";
    }
    DWORD needed = 0;
    GetTokenInformation(hToken, TokenUser, nullptr, 0, &needed);
    if (needed == 0) {
        CloseHandle(hToken);
        return L"";
    }
    std::vector<BYTE> buf(needed);
    if (!GetTokenInformation(hToken, TokenUser, buf.data(), needed, &needed)) {
        CloseHandle(hToken);
        return L"";
    }
    CloseHandle(hToken);
    const auto* tu = reinterpret_cast<const TOKEN_USER*>(buf.data());
    LPWSTR sidStr = nullptr;
    if (!ConvertSidToStringSidW(tu->User.Sid, &sidStr) || sidStr == nullptr) {
        return L"";
    }
    std::wstring out(sidStr);
    LocalFree(sidStr);
    return out;
}

/// 写入 Minidump 至 %LOCALAPPDATA%\TaishenIME\crashes\ 便于事后 WinDbg 还原崩溃栈。
std::wstring WriteServerMiniDump(EXCEPTION_POINTERS* info)
{
    wchar_t localApp[MAX_PATH] = {0};
    const DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", localApp, MAX_PATH);
    std::wstring crashDir = (n > 0 && n < MAX_PATH)
        ? (std::wstring(localApp, n) + L"\\TaishenIME")
        : L".";
    CreateDirectoryW(crashDir.c_str(), nullptr);
    crashDir += L"\\crashes";
    CreateDirectoryW(crashDir.c_str(), nullptr);

    SYSTEMTIME st{};
    GetLocalTime(&st);
    wchar_t fname[128] = {0};
    swprintf_s(
        fname,
        L"taishen_server_%04u%02u%02u_%02u%02u%02u_pid%lu.dmp",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond,
        GetCurrentProcessId());
    const std::wstring dmpPath = crashDir + L"\\" + fname;

    using MiniDumpFn = BOOL(WINAPI*)(
        HANDLE, DWORD, HANDLE, MINIDUMP_TYPE,
        PMINIDUMP_EXCEPTION_INFORMATION,
        PMINIDUMP_USER_STREAM_INFORMATION,
        PMINIDUMP_CALLBACK_INFORMATION);
    HMODULE hDbg = LoadLibraryW(L"dbghelp.dll");
    if (hDbg == nullptr) {
        return L"";
    }
    auto pMiniDump = reinterpret_cast<MiniDumpFn>(
        GetProcAddress(hDbg, "MiniDumpWriteDump"));
    bool ok = false;
    if (pMiniDump != nullptr) {
        HANDLE hFile = CreateFileW(
            dmpPath.c_str(), GENERIC_WRITE, 0, nullptr,
            CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (hFile != INVALID_HANDLE_VALUE) {
            MINIDUMP_EXCEPTION_INFORMATION mei{};
            mei.ThreadId = GetCurrentThreadId();
            mei.ExceptionPointers = info;
            mei.ClientPointers = FALSE;
            const MINIDUMP_TYPE dumpType = static_cast<MINIDUMP_TYPE>(
                MiniDumpNormal | MiniDumpWithThreadInfo);
            ok = pMiniDump(
                     GetCurrentProcess(),
                     GetCurrentProcessId(),
                     hFile,
                     dumpType,
                     info != nullptr ? &mei : nullptr,
                     nullptr,
                     nullptr) != FALSE;
            CloseHandle(hFile);
            if (!ok) {
                DeleteFileW(dmpPath.c_str());
            }
        }
    }
    FreeLibrary(hDbg);
    return ok ? dmpPath : L"";
}

} // namespace

bool FileExistsW(const std::wstring& path)
{
    const DWORD attrs = GetFileAttributesW(path.c_str());
    return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

bool IsCurrentProcessUiAccess()
{
    HANDLE hToken = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &hToken)) {
        return false;
    }
    DWORD uiAccess = 0;
    DWORD retLen = 0;
    const BOOL ok = GetTokenInformation(
        hToken, TokenUIAccess, &uiAccess, sizeof(uiAccess), &retLen);
    CloseHandle(hToken);
    return ok && uiAccess != 0;
}

std::wstring GetCurrentExePath()
{
    wchar_t path[MAX_PATH * 2] = {0};
    const DWORD len = GetModuleFileNameW(nullptr, path, MAX_PATH * 2);
    if (len == 0 || len >= MAX_PATH * 2) {
        return L"";
    }
    return std::wstring(path, len);
}

std::wstring BuildUserRestrictedSddl(bool forPipe)
{
    const std::wstring sid = GetCurrentUserSidString();
    if (sid.empty()) {
        return forPipe
            ? std::wstring(taishen::ipc::kRenderPipeSddl)
            : std::wstring(L"D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;OW)S:(ML;;NW;;;LW)");
    }
    if (forPipe) {
        return L"D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;OW)(A;;GRGW;;;" + sid +
               L")(A;;GRGW;;;AC)(A;;GRGW;;;S-1-15-2-2)S:(ML;;NW;;;LW)";
    }
    return L"D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;OW)(A;;0x00100001;;;" + sid +
           L")S:(ML;;NW;;;LW)";
}

std::string GetTokenIntegrityLabel()
{
    HANDLE hToken = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &hToken)) {
        return "unknown";
    }
    DWORD needed = 0;
    GetTokenInformation(hToken, TokenIntegrityLevel, nullptr, 0, &needed);
    if (needed == 0) {
        CloseHandle(hToken);
        return "unknown";
    }
    std::vector<BYTE> buf(needed);
    if (!GetTokenInformation(hToken, TokenIntegrityLevel, buf.data(), needed, &needed)) {
        CloseHandle(hToken);
        return "unknown";
    }
    CloseHandle(hToken);
    const auto* tml = reinterpret_cast<const TOKEN_MANDATORY_LABEL*>(buf.data());
    const PUCHAR cntPtr = GetSidSubAuthorityCount(tml->Label.Sid);
    if (cntPtr == nullptr || *cntPtr == 0) {
        return "unknown";
    }
    const DWORD rid = *GetSidSubAuthority(tml->Label.Sid, static_cast<DWORD>(*cntPtr - 1));
    const char* name = "Untrusted";
    if (rid >= SECURITY_MANDATORY_SYSTEM_RID) {
        name = "System";
    } else if (rid >= SECURITY_MANDATORY_HIGH_RID) {
        name = "High";
    } else if (rid > SECURITY_MANDATORY_MEDIUM_RID) {
        name = "MediumPlus";
    } else if (rid == SECURITY_MANDATORY_MEDIUM_RID) {
        name = "Medium";
    } else if (rid >= SECURITY_MANDATORY_LOW_RID) {
        name = "Low";
    }
    char hex[32] = {0};
    sprintf_s(hex, "%s(0x%04lX)", name, static_cast<unsigned long>(rid));
    return std::string(hex);
}

void LogRateLimited(std::atomic<ULONGLONG>& lastTick, const std::string& msg)
{
    const ULONGLONG now = GetTickCount64();
    ULONGLONG prev = lastTick.load();
    if (prev != 0 && (now - prev) < kRateLimitLogMs) {
        return;
    }
    if (lastTick.compare_exchange_strong(prev, now)) {
        taishen::ForceLog(msg);
    }
}

/// F3：若当前从 %LOCALAPPDATA%\TaishenIME 启动，且 %ProgramFiles%\TaishenIME\taishen_server.exe
/// 存在，则主动让位（已有实例运行直接退出，否则 ShellExecute 拉起 uiAccess 版后退出）。
/// 不影响 dev 目录（platform\windows\out）直接启动调试/测试。
bool TryDeferToProgramFilesServer()
{
    const std::wstring curExe = GetCurrentExePath();
    if (curExe.empty()) {
        return false;
    }
    wchar_t localBuf[MAX_PATH] = {0};
    const DWORD localLen = GetEnvironmentVariableW(L"LOCALAPPDATA", localBuf, MAX_PATH);
    if (localLen == 0 || localLen >= MAX_PATH) {
        return false;
    }
    const std::wstring localInstallDir = std::wstring(localBuf, localLen) + L"\\TaishenIME\\";
    if (!IsPathUnderDirInsensitive(curExe, localInstallDir)) {
        return false;
    }

    wchar_t pfBuf[MAX_PATH] = {0};
    DWORD pfLen = GetEnvironmentVariableW(L"ProgramW6432", pfBuf, MAX_PATH);
    if (pfLen == 0 || pfLen >= MAX_PATH) {
        pfLen = GetEnvironmentVariableW(L"ProgramFiles", pfBuf, MAX_PATH);
    }
    if (pfLen == 0 || pfLen >= MAX_PATH) {
        return false;
    }
    const std::wstring pfDir = std::wstring(pfBuf, pfLen) + L"\\TaishenIME\\";
    const std::wstring pfExe = pfDir + L"taishen_server.exe";
    if (!FileExistsW(pfExe)) {
        return false;
    }

    HANDLE hExisting = OpenMutexW(SYNCHRONIZE, FALSE, taishen::ipc::kServerMutexName);
    if (hExisting != nullptr) {
        CloseHandle(hExisting);
        taishen::ForceLog(
            "taishen_server: non-ProgramFiles instance deferring to running server");
        return true;
    }

    const HINSTANCE hInst = ShellExecuteW(
        nullptr, L"open", pfExe.c_str(), nullptr, pfDir.c_str(), SW_HIDE);
    const INT_PTR ret = reinterpret_cast<INT_PTR>(hInst);
    if (ret > 32) {
        taishen::ForceLog(
            "taishen_server: non-ProgramFiles instance launched Program Files uiAccess server (ret=" +
            std::to_string(ret) + "), exiting");
        return true;
    }
    taishen::ForceLog(
        "taishen_server: failed to defer to Program Files server ret=" +
        std::to_string(ret) + ", continuing with self");
    return false;
}

std::wstring GetExeDirectory()
{
    wchar_t path[MAX_PATH] = {0};
    const DWORD len = GetModuleFileNameW(nullptr, path, MAX_PATH);
    if (len == 0 || len >= MAX_PATH) {
        return L"";
    }
    std::wstring s(path, len);
    const size_t slash = s.find_last_of(L"\\/");
    return (slash != std::wstring::npos) ? s.substr(0, slash + 1) : L"";
}

/// 解析词库目录：优先同目录；缺失时回退 %LOCALAPPDATA%\TaishenIME\（适配 uiAccess 部署到 Program Files）
/// 或开发期仓库 resources\ 目录。
std::wstring ResolveServerDictDir(const std::wstring& exeDir)
{
    if (FileExistsW(exeDir + L"system_dict.db")) {
        return exeDir;
    }
    wchar_t localBuf[MAX_PATH] = {0};
    const DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", localBuf, MAX_PATH);
    if (n > 0 && n < MAX_PATH) {
        const std::wstring installed = std::wstring(localBuf) + L"\\TaishenIME\\";
        if (FileExistsW(installed + L"system_dict.db")) {
            return installed;
        }
    }
    const std::wstring devResources = exeDir + L"..\\..\\..\\resources\\";
    if (FileExistsW(devResources + L"system_dict.db")) {
        return devResources;
    }
    return exeDir;
}

std::wstring ResolveServerConfigDir(const std::wstring& exeDir, const std::wstring& dictDir)
{
    if (FileExistsW(dictDir + L"config.ini")) {
        return dictDir;
    }
    // Program Files (uiAccess) 启动时配置与 DLL 共同落在 %LOCALAPPDATA%\TaishenIME
    if (!dictDir.empty() && exeDir != dictDir &&
        FileExistsW(dictDir + L"taishen_ime.dll")) {
        return dictDir;
    }
    return exeDir;
}

void SendVirtualKey(WORD vk)
{
    INPUT inputs[2]{};
    inputs[0].type = INPUT_KEYBOARD;
    inputs[0].ki.wVk = vk;
    inputs[1].type = INPUT_KEYBOARD;
    inputs[1].ki.wVk = vk;
    inputs[1].ki.dwFlags = KEYEVENTF_KEYUP;
    const UINT sent = SendInput(2, inputs, sizeof(INPUT));
    if (sent != 2) {
        taishen::ForceLog("taishen_server: SendInput failed vk=" + std::to_string(vk) +
                          " sent=" + std::to_string(sent) +
                          " err=" + std::to_string(GetLastError()));
    }
}

LONG WINAPI ServerCrashFilter(EXCEPTION_POINTERS* info)
{
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    DWORD code = 0;
    const void* addr = nullptr;
    if (info != nullptr && info->ExceptionRecord != nullptr) {
        code = info->ExceptionRecord->ExceptionCode;
        addr = info->ExceptionRecord->ExceptionAddress;
    }
    const std::wstring dmpPath = WriteServerMiniDump(info);
    char buf[128] = {0};
    sprintf_s(buf, "taishen_server: FATAL unhandled exception code=0x%08lX addr=%p",
              static_cast<unsigned long>(code), addr);
    taishen::ForceLog(buf);
    if (!dmpPath.empty()) {
        taishen::ForceLog("taishen_server: minidump saved to " + taishen::WideToUtf8(dmpPath));
    } else {
        taishen::ForceLog("taishen_server: minidump write failed");
    }
    taishen::ForceLog("taishen_server: terminated by crash filter, will be relaunched on next activation");
    return EXCEPTION_EXECUTE_HANDLER;
}

} // namespace server
} // namespace taishen
