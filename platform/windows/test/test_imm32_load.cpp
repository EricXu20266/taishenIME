/// IMM32 兼容层加载冒烟测试（V0.6）
///
/// 验证：
/// 1. DLL 可加载 + 全部 IMM32 导出符号存在
/// 2. ImeInquire 能力声明正确
/// 3. ImeProcessKey + ImeToAsciiEx 完整输入链（组合 → 候选 → 上屏）
/// 使用 ImmCreateContext 创建虚拟 HIMC（无需真实窗口）。

#include <windows.h>
#include <imm.h>
#include <immdev.h>  // IMEINFO / TRANSMSGLIST 等 IME 开发者类型
#include <cstdio>
#include <string>
#include <vector>

#pragma comment(lib, "imm32.lib")

// IMM32 IME 导出函数原型（immdev.h 声明，测试中直接声明避免依赖）
typedef BOOL  (WINAPI* PFN_ImeInquire)(LPIMEINFO, LPWSTR, DWORD);
typedef BOOL  (WINAPI* PFN_ImeProcessKey)(HIMC, UINT, LPARAM, CONST LPBYTE);
typedef UINT  (WINAPI* PFN_ImeToAsciiEx)(UINT, UINT, CONST LPBYTE, LPTRANSMSGLIST, UINT, HIMC);
typedef BOOL  (WINAPI* PFN_ImeSelect)(HIMC, BOOL);
typedef BOOL  (WINAPI* PFN_ImeSetActiveContext)(HIMC, BOOL);
typedef DWORD (WINAPI* PFN_ImeConversionList)(HIMC, LPCWSTR, LPCANDIDATELIST, DWORD, UINT);
typedef LONG  (WINAPI* PFN_ImeGetCompositionStringW)(HIMC, DWORD, LPVOID, DWORD);

static int g_fail = 0;

static void Check(bool ok, const char* name)
{
    printf("%s %s\n", ok ? "[PASS]" : "[FAIL]", name);
    if (!ok) { ++g_fail; }
}

#if defined(_WIN64)
static constexpr const wchar_t* kImm32DllNameW = L"taishen_ime_imm32.ime";
static constexpr const char* kImm32LoadLabel = "LoadLibrary taishen_ime_imm32.ime";
#else
static constexpr const wchar_t* kImm32DllNameW = L"taishen_ime_imm32_x86.ime";
static constexpr const char* kImm32LoadLabel = "LoadLibrary taishen_ime_imm32_x86.ime";
#endif

static std::wstring GetExeDir()
{
    wchar_t dllPath[MAX_PATH] = {0};
    GetModuleFileNameW(nullptr, dllPath, MAX_PATH);
    std::wstring dir(dllPath);
    const size_t slash = dir.find_last_of(L"\\/");
    return (slash != std::wstring::npos) ? dir.substr(0, slash + 1) : L"";
}

static HMODULE LoadIme()
{
    const std::wstring full = GetExeDir() + kImm32DllNameW;
    return LoadLibraryW(full.c_str());
}

int main()
{
    // 无缓冲输出：崩溃时也能定位到崩溃点
    setvbuf(stdout, nullptr, _IONBF, 0);
    setvbuf(stderr, nullptr, _IONBF, 0);

    // 启动隔离管道上的临时 taishen_server.exe，避免干扰用户桌面常驻服务端
    const std::wstring dir = GetExeDir();
    const std::wstring serverExe = dir + L"taishen_server.exe";
    const std::wstring testPipe =
        L"\\\\.\\pipe\\taishen-ime-test-imm32-" + std::to_wstring(GetCurrentProcessId());
    SetEnvironmentVariableW(L"TAISHEN_TEST_PIPE_NAME", testPipe.c_str());

    HANDLE spawnedServer = nullptr;
    if (GetFileAttributesW(serverExe.c_str()) != INVALID_FILE_ATTRIBUTES) {
        STARTUPINFOW si{};
        si.cb = sizeof(si);
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_HIDE;
        PROCESS_INFORMATION pi{};
        std::wstring cmd = L"\"" + serverExe + L"\" --test-pipe \"" + testPipe + L"\"";
        if (CreateProcessW(serverExe.c_str(), &cmd[0], nullptr, nullptr, FALSE,
                           CREATE_NO_WINDOW, nullptr, dir.c_str(), &si, &pi)) {
            CloseHandle(pi.hThread);
            spawnedServer = pi.hProcess;
            Sleep(150);
        }
    }

    const HMODULE h = LoadIme();
    Check(h != nullptr, kImm32LoadLabel);
    if (h == nullptr) {
        printf("GetLastError=%lu\n", GetLastError());
        if (spawnedServer != nullptr) {
            TerminateProcess(spawnedServer, 0);
            WaitForSingleObject(spawnedServer, 2000);
            CloseHandle(spawnedServer);
        }
        return 1;
    }

    // 1. 导出符号检查
    const char* names[] = {
        "ImeInquire", "ImeConversionList", "ImeConfigure", "ImeDestroy",
        "ImeEscape", "ImeProcessKey", "ImeSelect", "ImeSetActiveContext",
        "ImeToAsciiEx", "ImeGetImeMenuItems", "ImeRegisterWord",
        "ImeUnregisterWord", "ImeGetRegisterWordStyle", "ImeEnumRegisterWord",
        "ImeGetCompositionStringW", "ImeGetCompositionStringA",
        "ImeSetCompositionString", "ImeSetCompositionFont",
        "ImeSetCompositionWindow", "ImeNotify", "UIWndProc", "ImeUIWndProc",
        "NotifyIME", "DllRegisterServer", "DllUnregisterServer",
    };
    bool allExports = true;
    for (const char* n : names) {
        if (GetProcAddress(h, n) == nullptr) {
            printf("  缺失导出: %s\n", n);
            allExports = false;
        }
    }
    Check(allExports, "全部 25 个 IMM32 导出符号");

    const auto pImeInquire = reinterpret_cast<PFN_ImeInquire>(
        GetProcAddress(h, "ImeInquire"));
    const auto pImeProcessKey = reinterpret_cast<PFN_ImeProcessKey>(
        GetProcAddress(h, "ImeProcessKey"));
    const auto pImeToAsciiEx = reinterpret_cast<PFN_ImeToAsciiEx>(
        GetProcAddress(h, "ImeToAsciiEx"));
    const auto pImeSelect = reinterpret_cast<PFN_ImeSelect>(
        GetProcAddress(h, "ImeSelect"));
    const auto pImeSetActiveContext = reinterpret_cast<PFN_ImeSetActiveContext>(
        GetProcAddress(h, "ImeSetActiveContext"));
    const auto pImeConversionList = reinterpret_cast<PFN_ImeConversionList>(
        GetProcAddress(h, "ImeConversionList"));
    const auto pImeGetCompStr = reinterpret_cast<PFN_ImeGetCompositionStringW>(
        GetProcAddress(h, "ImeGetCompositionStringW"));

    // 2. ImeInquire 能力声明
    IMEINFO info = {};
    wchar_t wndClass[16] = {0};
    const BOOL inqOk = pImeInquire(&info, wndClass, 0);
    Check(inqOk != FALSE && wndClass[0] != L'\0', "ImeInquire 能力声明");
    if (inqOk) {
        printf("  fdwProperty=0x%lX (期望含 AT_CARET/UNICODE/SPECIAL_UI), wndClass=%ls\n",
               info.fdwProperty, wndClass);
        Check((info.fdwProperty & IME_PROP_AT_CARET) != 0, "  AT_CARET 声明");
        Check((info.fdwProperty & IME_PROP_UNICODE) != 0, "  UNICODE 声明");
    }

    // 3. 虚拟 HIMC + 完整输入链
    const HIMC himc = ImmCreateContext();
    Check(himc != nullptr, "ImmCreateContext 虚拟 HIMC");
    if (himc == nullptr) {
        return 1;
    }

    pImeSelect(himc, TRUE);
    pImeSetActiveContext(himc, TRUE);

    BYTE keyState[256] = {0};
    constexpr UINT kMsgCapacity = 16;
    std::vector<BYTE> msgStorage(
        sizeof(TRANSMSGLIST) + (kMsgCapacity - 1) * sizeof(TRANSMSG));
    auto* msgList = reinterpret_cast<LPTRANSMSGLIST>(msgStorage.data());
    msgList->uMsgCount = kMsgCapacity;

    // 'n' → 组合开始（若上一步测试刚关闭临时 server，等待异步拉起 + 词库冷启动就绪）
    BOOL eatN = FALSE;
    UINT n1 = 0;
    for (int attempt = 0; attempt < 80; ++attempt) {
        eatN = pImeProcessKey(himc, 'N', 0, keyState);
        if (eatN != FALSE) {
            msgList->uMsgCount = kMsgCapacity;
            n1 = pImeToAsciiEx('N', 0, keyState, msgList, 0, himc);
            if (n1 > 0) {
                break;
            }
        }
        Sleep(50);
    }
    Check(eatN != FALSE, "ImeProcessKey('n') 应消费");
    Check(n1 > 0, "ImeToAsciiEx('n') 产生消息（组合开始）");

    // 'i' → 组合更新
    msgList->uMsgCount = kMsgCapacity;
    const UINT n2 = pImeToAsciiEx('I', 0, keyState, msgList, 0, himc);
    Check(n2 > 0, "ImeToAsciiEx('i') 产生消息（组合更新）");

    // 候选列表应可用
    BYTE candBuf[4096] = {0};
    auto* candList = reinterpret_cast<LPCANDIDATELIST>(candBuf);
    const DWORD candRet = pImeConversionList(himc, L"ni", candList,
                                             sizeof(candBuf), 0);
    Check(candRet != 0 && candList->dwCount > 0,
          "ImeConversionList 返回候选");
    if (candRet != 0) {
        printf("  候选数=%lu 首个=", candList->dwCount);
        if (candList->dwCount > 0) {
            const wchar_t* first = reinterpret_cast<const wchar_t*>(
                reinterpret_cast<const BYTE*>(candList) + candList->dwOffset[0]);
            wprintf(L"%ls\n", first);
        }
    }

    // 空格 → 选默认候选上屏（0.1.58：标准结果串通道；0.1.67：带 GCS_RESULTCLAUSE + 清空组合串）
    msgList->uMsgCount = kMsgCapacity;
    const UINT n3 = pImeToAsciiEx(VK_SPACE, 0, keyState, msgList, 0, himc);
    bool hasResultMsg = false;
    bool hasResultClause = false;
    for (UINT i = 0; i < n3 && i < 8; ++i) {
        if (msgList->TransMsg[i].message == WM_IME_COMPOSITION) {
            if ((msgList->TransMsg[i].lParam & GCS_RESULTSTR) != 0) {
                hasResultMsg = true;
            }
            if ((msgList->TransMsg[i].lParam & GCS_RESULTCLAUSE) != 0) {
                hasResultClause = true;
            }
        }
    }
    Check(hasResultMsg, "空格选词产生 WM_IME_COMPOSITION(GCS_RESULTSTR)");
    Check(hasResultClause, "选词 WM_IME_COMPOSITION 包含 GCS_RESULTCLAUSE");

    wchar_t resultBuf[64] = {0};
    const LONG resultLen = pImeGetCompStr(
        himc, GCS_RESULTSTR, resultBuf,
        static_cast<DWORD>(sizeof(resultBuf) - sizeof(wchar_t)));
    Check(resultLen > 0 && resultBuf[0] != 0,
          "ImeGetCompositionString(GCS_RESULTSTR) 返回上屏文本");
    if (resultLen > 0) {
        wprintf(L"  上屏文本: %ls\n", resultBuf);
    }

    // 0.1.67 选词上屏后，组合串必须已被清空（否则游戏/应用认为仍有组合串导致文本维持选中状态）
    wchar_t compBuf[64] = {0};
    const LONG compLenAfterCommit = pImeGetCompStr(
        himc, GCS_COMPSTR, compBuf,
        static_cast<DWORD>(sizeof(compBuf) - sizeof(wchar_t)));
    Check(compLenAfterCommit == 0, "选词上屏后 ImeGetCompositionString(GCS_COMPSTR) 应清空为 0");

    // 0.1.67 GCS_RESULTCLAUSE 查询应返回单子句 [0, len]
    DWORD clauseBuf[4] = {0};
    const LONG clauseLen = pImeGetCompStr(himc, GCS_RESULTCLAUSE, clauseBuf, sizeof(clauseBuf));
    const size_t charCount = wcslen(resultBuf);
    Check(clauseLen == sizeof(DWORD) * 2 && clauseBuf[0] == 0 && clauseBuf[1] == charCount,
          "ImeGetCompositionString(GCS_RESULTCLAUSE) 返回 [0, len]");

    // 0.1.67 选词后光标归零
    const LONG cursorPos = pImeGetCompStr(himc, GCS_CURSORPOS, nullptr, 0);
    Check(cursorPos == 0, "选词上屏后 GCS_CURSORPOS 应为 0");

    // 宿主候选关闭通知（GFxIME 靠它隐藏自绘候选列表）
    bool hasCloseCand = false;
    for (UINT i = 0; i < n3 && i < 8; ++i) {
        if (msgList->TransMsg[i].message == WM_IME_NOTIFY &&
            msgList->TransMsg[i].wParam == IMN_CLOSECANDIDATE) {
            hasCloseCand = true;
        }
    }
    Check(hasCloseCand, "选词后 IMN_CLOSECANDIDATE");

    // 组合结束（选词后拼音清空 → ENDCOMPOSITION）
    bool hasEnd = false;
    for (UINT i = 0; i < n3 && i < 8; ++i) {
        if (msgList->TransMsg[i].message == WM_IME_ENDCOMPOSITION) {
            hasEnd = true;
        }
    }
    Check(hasEnd, "选词后 ENDCOMPOSITION");

    // 0.1.71：组合结束前必须有一条「GCS_COMPSTR 为空」的刷新消息，
    // 顺序为 RESULT → 空 COMPSTR → ENDCOMPOSITION。
    // GFxIME（LOL 游戏内聊天）自绘组合串，只靠这条空串刷新抹掉组合高亮；
    // 缺它时上屏文字会被继续当作组合串显示（上屏后保持选中）。
    int resultIdx = -1;
    int clearIdx = -1;
    int endIdx = -1;
    for (UINT i = 0; i < n3 && i < 8; ++i) {
        const TRANSMSG& t = msgList->TransMsg[i];
        if (t.message == WM_IME_COMPOSITION && (t.lParam & GCS_RESULTSTR) != 0) {
            resultIdx = static_cast<int>(i);
        } else if (t.message == WM_IME_COMPOSITION &&
                   (t.lParam & GCS_COMPSTR) != 0) {
            clearIdx = static_cast<int>(i);
        } else if (t.message == WM_IME_ENDCOMPOSITION) {
            endIdx = static_cast<int>(i);
        }
    }
    Check(clearIdx >= 0, "选词后产生空组合串刷新消息（GCS_COMPSTR）");
    Check(resultIdx >= 0 && clearIdx > resultIdx && endIdx > clearIdx,
          "消息顺序 RESULT → 空 COMPSTR → ENDCOMPOSITION");

    pImeSetActiveContext(himc, FALSE);
    pImeSelect(himc, FALSE);
    ImmDestroyContext(himc);

    if (spawnedServer != nullptr) {
        TerminateProcess(spawnedServer, 0);
        WaitForSingleObject(spawnedServer, 2000);
        CloseHandle(spawnedServer);
    }

    printf("\n%s\n", g_fail == 0 ? "全部通过" : "存在失败项");
    return g_fail == 0 ? 0 : 1;
}
