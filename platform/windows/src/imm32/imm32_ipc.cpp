/// 泰深输入法 IMM32 兼容层 — 全局运行态与 Server IPC 工具层（V3.2）
///
/// 从 imm32_ime.cpp 拆出：DLL 目录解析、登录会话宿主拦截、配置热重载、
/// 服务端请求/响应桥接、组合串与 TRANSMSGLIST 消息队列。
/// 导出函数与 DllMain 仍留在 imm32_ime.cpp。

#include "imm32_ipc.h"

#include <algorithm>
#include <cwctype>
#include <string>
#include <utility>
#include <vector>

#include "app_state.h"
#include "config_reader.h"
#include "debug_log.h"
#include "ipc_render_client.h"
#include "render_ipc.h"
#include "tsf_keyevent.h"

HMODULE g_hModule = nullptr;

/// IPC 客户端（堆上单例、进程退出由 OS 回收，避免 loader lock 内析构）
std::mutex g_clientPtrMutex;
taishen::CRenderIpcClient* g_clientPtr = nullptr;

taishen::CRenderIpcClient& Client()
{
    std::lock_guard<std::mutex> lock(g_clientPtrMutex);
    if (g_clientPtr == nullptr) {
        std::wstring pipeName = taishen::ipc::kRenderPipeName;
        wchar_t envPipe[256] = {0};
        const DWORD n = GetEnvironmentVariableW(
            L"TAISHEN_TEST_PIPE_NAME", envPipe,
            static_cast<DWORD>(sizeof(envPipe) / sizeof(envPipe[0])));
        if (n > 0 && n < 256) {
            const std::wstring cand(envPipe, n);
            if (cand.rfind(L"\\\\.\\pipe\\taishen-ime-test-", 0) == 0) {
                pipeName = cand;
            }
        }
        g_clientPtr = new taishen::CRenderIpcClient(pipeName);
    }
    return *g_clientPtr;
}

/// 初始化锁 + 全局运行态（受 g_ipcMutex 保护）
std::mutex g_initMutex;
bool g_clientInitialized = false;

std::mutex g_ipcMutex;
uint64_t g_renderSessionId = 0;
uint64_t g_keySeq = 0;
ULONGLONG g_configStamp = 0;
taishen::ImeConfig g_appCfg;
taishen::EditStateCache g_editState;
taishen::PresentationViewCache g_viewCache;
bool g_inlinePreedit = true;
bool g_multiRowExpanded = false;

/// 组合与消息状态
HIMC g_activeHimc = nullptr;
bool g_composing = false;
bool g_candidateOpen = false;
bool g_candidateNotified = false;

/// GCS_COMPSTR / GCS_RESULTSTR（GFxIME 通过 ImmGetCompositionString 读取）
std::mutex g_strMutex;
std::wstring g_compString;
std::wstring g_resultString;

/// TRANSMSGLIST 待投递队列
std::mutex g_messageMutex;
std::unordered_map<HIMC, std::deque<TRANSMSG>> g_pendingMessages;

void ClearPendingMessages(HIMC hIMC)
{
    std::lock_guard<std::mutex> lock(g_messageMutex);
    g_pendingMessages.erase(hIMC);
}

std::wstring GetDllDir()
{
    wchar_t path[MAX_PATH] = {0};
    const DWORD len = GetModuleFileNameW(g_hModule, path, MAX_PATH);
    if (len == 0) {
        return std::wstring();
    }
    std::wstring p(path, len);
    const size_t slash = p.find_last_of(L"\\/");
    if (slash == std::wstring::npos) {
        return std::wstring();
    }
    return p.substr(0, slash + 1);
}

std::wstring GetSelfProcessName()
{
    wchar_t path[MAX_PATH] = {0};
    const DWORD len = GetModuleFileNameW(nullptr, path, MAX_PATH);
    if (len == 0) {
        return std::wstring();
    }
    std::wstring p(path, len);
    const size_t slash = p.find_last_of(L"\\/");
    std::wstring file = (slash == std::wstring::npos) ? p : p.substr(slash + 1);
    for (wchar_t& c : file) {
        c = static_cast<wchar_t>(std::towlower(c));
    }
    return file;
}

/// 登录/系统会话宿主拒绝服务（BUG-2026-10-31-01）
bool IsSystemLogonHost()
{
    static const bool isLogonHost = []() {
        const std::wstring exe = GetSelfProcessName();
        return exe == L"winlogon.exe" || exe == L"logonui.exe" ||
               exe == L"consent.exe" || exe == L"csrss.exe" ||
               exe == L"smss.exe" || exe == L"services.exe";
    }();
    return isLogonHost;
}

void EnsureImeWndClass()
{
    static bool registered = false;
    if (registered || IsSystemLogonHost()) {
        return;
    }
    WNDCLASSW wc = {0};
    wc.style = CS_IME;
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = g_hModule;
    wc.lpszClassName = kImeWndClass;
    if (RegisterClassW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS) {
        registered = true;
    }
}

bool KeyDownInState(int vk, CONST LPBYTE lpbKeyState)
{
    if (lpbKeyState != nullptr) {
        return (lpbKeyState[vk & 0xFF] & 0x80) != 0;
    }
    return (GetKeyState(vk) & 0x8000) != 0;
}

bool CapsLockInState(CONST LPBYTE lpbKeyState)
{
    if (lpbKeyState != nullptr) {
        return (lpbKeyState[VK_CAPITAL] & 0x01) != 0;
    }
    return (GetKeyState(VK_CAPITAL) & 0x0001) != 0;
}

namespace {

/// 仅本单元使用：把配置应用到本地镜像与全局按键绑定（调用方须持 g_ipcMutex）
void ApplyConfigToLocalStateLocked(const taishen::ImeConfig& cfg)
{
    g_appCfg = cfg;
    g_inlinePreedit =
        taishen::AppStateInlinePreeditForProcess(cfg, GetSelfProcessName());
    taishen::SetDebugLogEnabled(cfg.debug_log);

    taishen::KeyBindingState kb;
    kb.toggleAsciiCtrlSpace = cfg.keys.toggle_ascii_ctrl_space;
    kb.toggleAsciiShift = cfg.keys.toggle_ascii_shift;
    kb.toggleFullwidth = cfg.keys.toggle_fullwidth;
    kb.togglePunct = cfg.keys.toggle_punct;
    kb.toggleTraditionalKey = cfg.keys.toggle_traditional_key;
    kb.pageCommaPeriod = cfg.keys.page_comma_period;
    kb.pageMinusEqual = cfg.keys.page_minus_equal;
    kb.pageBrackets = cfg.keys.page_brackets;
    kb.pageNumpad = cfg.keys.page_numpad;
    taishen::SetKeyBindings(kb);

    g_editState.SetAsciiPunct(cfg.ascii_punct);
    g_editState.SetTraditional(cfg.traditional_enabled);
    g_viewCache.pageSize = (std::max)(1, cfg.candidate_count);
}

ULONGLONG ReadConfigStamp(const std::wstring& dllDir)
{
    if (dllDir.empty()) {
        return 0;
    }
    const std::wstring cfgPath = taishen::ResolveConfigPath(dllDir);
    WIN32_FILE_ATTRIBUTE_DATA attrs = {};
    if (GetFileAttributesExW(cfgPath.c_str(), GetFileExInfoStandard, &attrs) == 0) {
        return 0;
    }
    return (static_cast<ULONGLONG>(attrs.ftLastWriteTime.dwHighDateTime) << 32) |
           attrs.ftLastWriteTime.dwLowDateTime;
}

} // namespace

bool EnsureClientReady()
{
    if (IsSystemLogonHost()) {
        return false;
    }
    std::lock_guard<std::mutex> initLock(g_initMutex);
    if (g_clientInitialized) {
        return true;
    }

    const std::wstring dllDir = GetDllDir();
    const taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
    const ULONGLONG stamp = ReadConfigStamp(dllDir);

    {
        std::lock_guard<std::mutex> ipcLock(g_ipcMutex);
        if (g_renderSessionId == 0) {
            g_renderSessionId =
                (static_cast<uint64_t>(GetCurrentProcessId()) << 32) ^
                GetTickCount64();
            if (g_renderSessionId == 0) {
                g_renderSessionId = 1;
            }
        }
        g_configStamp = stamp;
        ApplyConfigToLocalStateLocked(cfg);
        bool ascii = g_editState.IsAscii();
        taishen::AppStateApplyRemote(g_appCfg, ascii);
        g_editState.SetAscii(ascii);
        Client().EnsureServerRunning(dllDir);
    }

    g_clientInitialized = true;
    taishen::DebugLog("imm32: thin IPC client ready, inline_preedit=" +
                      std::to_string(g_inlinePreedit ? 1 : 0));
    return true;
}

void ReloadConfigIfChangedLocked()
{
    const std::wstring dllDir = GetDllDir();
    const ULONGLONG stamp = ReadConfigStamp(dllDir);
    if (stamp == 0 || stamp == g_configStamp) {
        return;
    }
    g_configStamp = stamp;
    const taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
    ApplyConfigToLocalStateLocked(cfg);
    bool ascii = g_editState.IsAscii();
    taishen::AppStateApplyRemote(g_appCfg, ascii);
    g_editState.SetAscii(ascii);
    if (Client().SendReloadConfig()) {
        Client().RefreshClassifyGraph(50);
    }
    taishen::DebugLog("imm32: config.ini changed, reloaded");
}

void SendRemoteResetCommitLocked()
{
    taishen::ipc::CommitRequest req;
    req.sessionId = g_renderSessionId;
    req.hostPid = GetCurrentProcessId();
    req.index = -1;
    Client().SendCommit(req);
}

void SendRemoteCommitLocked(const std::string& pinyin,
                            const std::string& word,
                            int32_t index)
{
    taishen::ipc::CommitRequest req;
    req.sessionId = g_renderSessionId;
    req.hostPid = GetCurrentProcessId();
    req.pinyin = pinyin;
    req.word = word;
    req.index = index;
    Client().SendCommit(req);
}

void ApplyRemoteResponseLocked(const taishen::ipc::CandidateListResponse& resp)
{
    g_editState.bufferUtf8 = resp.pinyin;
    g_editState.cursor = static_cast<uint8_t>((resp.cursor >= 0)
        ? (std::min)(static_cast<size_t>(resp.cursor), taishen::kEditStateBufferCap)
        : (std::min)(resp.pinyin.size(), taishen::kEditStateBufferCap));
    g_editState.special = (resp.inputMode >= 1 && resp.inputMode <= 3)
                              ? static_cast<uint8_t>(resp.inputMode)
                              : taishen::kSpecialModeNone;
    g_editState.semicolonActive = resp.semicolonActive;
    g_editState.inCompose = resp.inCompose;
    g_editState.pageLen = static_cast<uint8_t>(
        (std::min)(resp.candidates.size(), static_cast<size_t>(10)));
    g_editState.pageCursor =
        (resp.page > 0) ? static_cast<uint16_t>((std::min)(resp.page, 65535)) : 0u;
    // B1/F5：权威 punct 状态覆盖——标点语义（after_digit / 引号奇偶）决策权唯一在 core::step，
    // DLL 侧镜像仅经 server 回包更新，绝不做本地语义计算。
    g_editState.afterDigit = resp.afterDigit;
    g_editState.doubleQuoteOpen = resp.doubleQuoteOpen;
    g_editState.singleQuoteOpen = resp.singleQuoteOpen;
    g_editState.serverPostcardBytes = Client().LastServerStatePostcard();

    g_viewCache.preedit = resp.preedit;
    g_viewCache.syllableDisplay =
        resp.syllable.empty() ? resp.pinyin : resp.syllable;
    g_viewCache.composePrefix = resp.composePrefix;
    g_viewCache.candidates = resp.candidates;
    g_viewCache.page = resp.page;
    g_viewCache.totalPages = resp.totalPages;
    g_viewCache.totalCandidates = resp.totalCandidates;
    if (resp.pageSize > 0) {
        g_viewCache.pageSize = resp.pageSize;
    }
    g_viewCache.selectedIndex = resp.selectedIndex;
    g_viewCache.rawCursor = resp.cursor;
    g_viewCache.isSymbolPrefix = resp.symbolPrefix;
}

std::wstring BuildDisplayPinyinWideLocked()
{
    std::string combined;
    if (g_editState.inCompose) {
        combined = g_viewCache.composePrefix + g_viewCache.syllableDisplay;
    } else if (!g_viewCache.syllableDisplay.empty()) {
        combined = g_viewCache.syllableDisplay;
    } else if (g_editState.HasBuffer()) {
        combined = g_editState.bufferUtf8;
    } else {
        combined = g_viewCache.preedit;
    }
    return taishen::Utf8ToWide(combined);
}

RECT GetCaretRect()
{
    RECT caretRect = {0, 0, 0, 0};
    POINT pt = {};
    HWND hwnd = GetFocus();
    if (hwnd != nullptr && GetCaretPos(&pt)) {
        ClientToScreen(hwnd, &pt);
        caretRect.left = pt.x;
        caretRect.top = pt.y;
        caretRect.right = pt.x;
        caretRect.bottom = pt.y;
        return caretRect;
    }
    if (GetCursorPos(&pt)) {
        caretRect.left = pt.x;
        caretRect.top = pt.y;
        caretRect.right = pt.x;
        caretRect.bottom = pt.y;
    }
    return caretRect;
}

void UpdateRemoteCandidateUiLocked(const std::wstring& displayPinyin)
{
    if (g_viewCache.candidates.empty() ||
        (displayPinyin.empty() && g_viewCache.candidates.empty())) {
        Client().SendHide(g_renderSessionId);
        g_candidateOpen = false;
        return;
    }

    taishen::ipc::RenderCommand cmd;
    cmd.op = taishen::ipc::RenderOp::Show;
    cmd.sessionId = g_renderSessionId;
    cmd.hostPid = GetCurrentProcessId();
    cmd.pinyin = taishen::WideToUtf8(displayPinyin);
    cmd.candidates.reserve(g_viewCache.candidates.size());
    for (const auto& c : g_viewCache.candidates) {
        cmd.candidates.push_back(c.text);
    }
    cmd.caret = GetCaretRect();
    cmd.page = g_viewCache.page;
    cmd.totalPages = g_viewCache.totalPages;
    cmd.selectedIndex = g_viewCache.selectedIndex;
    cmd.cursorPos = g_editState.inCompose ? -1 : g_viewCache.rawCursor;
    cmd.inlinePreedit = g_inlinePreedit;
    cmd.multiRow = g_multiRowExpanded;
    Client().SendShow(cmd);
    g_candidateOpen = true;
}

void SyncComposition(HIMC himc, const std::wstring& pinyin,
                     std::vector<TRANSMSG>& msgs)
{
    const bool wasComposing = g_composing;
    const bool nowComposing = !pinyin.empty();
    g_composing = nowComposing;

    if (!nowComposing) {
        {
            std::lock_guard<std::mutex> lock(g_strMutex);
            g_compString.clear();
        }
        if (himc != nullptr && wasComposing) {
            ImmSetCompositionStringW(himc, SCS_SETSTR, nullptr, 0, nullptr, 0);
        }
        if (wasComposing) {
            // GFxIME 需要先收到空 GCS_COMPSTR 再收 WM_IME_ENDCOMPOSITION，
            // 否则上屏字符会被继续高亮为组合串。
            TRANSMSG clearMsg = {};
            clearMsg.message = WM_IME_COMPOSITION;
            clearMsg.lParam = GCS_COMPSTR | GCS_COMPATTR | GCS_CURSORPOS;
            msgs.push_back(clearMsg);

            TRANSMSG endMsg = {};
            endMsg.message = WM_IME_ENDCOMPOSITION;
            msgs.push_back(endMsg);
        }
        return;
    }

    {
        std::lock_guard<std::mutex> lock(g_strMutex);
        g_compString = pinyin;
    }
    if (himc != nullptr) {
        ImmSetCompositionStringW(
            himc, SCS_SETSTR, const_cast<wchar_t*>(pinyin.c_str()),
            static_cast<DWORD>(pinyin.size() * sizeof(wchar_t)), nullptr, 0);
    }

    if (!wasComposing) {
        TRANSMSG startMsg = {};
        startMsg.message = WM_IME_STARTCOMPOSITION;
        msgs.push_back(startMsg);
    }
    TRANSMSG compMsg = {};
    compMsg.message = WM_IME_COMPOSITION;
    compMsg.lParam = GCS_COMPSTR | GCS_COMPATTR | GCS_CURSORPOS;
    msgs.push_back(compMsg);
}

void AppendCommitMessages(const std::wstring& text, std::vector<TRANSMSG>& msgs)
{
    if (text.empty()) {
        return;
    }
    {
        std::lock_guard<std::mutex> lock(g_strMutex);
        g_compString.clear();
        g_resultString = text;
    }
    TRANSMSG m = {};
    m.message = WM_IME_COMPOSITION;
    m.wParam = static_cast<WPARAM>(text[0]);
    m.lParam = GCS_RESULTSTR | GCS_RESULTCLAUSE;
    msgs.push_back(m);
    taishen::DebugLog("imm32 commit: text=" + taishen::WideToUtf8(text) +
                      " msgs=" + std::to_string(msgs.size()));
}

void SyncCandidateNotify(bool open, std::vector<TRANSMSG>& msgs)
{
    if (open == g_candidateNotified) {
        return;
    }
    g_candidateNotified = open;
    TRANSMSG m = {};
    m.message = WM_IME_NOTIFY;
    m.wParam = open ? IMN_OPENCANDIDATE : IMN_CLOSECANDIDATE;
    m.lParam = 1;
    msgs.push_back(m);
}

void CommitFinalText(HIMC himc, const std::wstring& rawText,
                     std::vector<TRANSMSG>& msgs, bool fullWidth)
{
    std::wstring text = rawText;
    if (fullWidth) {
        text = taishen::ToFullWidth(text);
    }
    if (!text.empty()) {
        AppendCommitMessages(text, msgs);
    }
    SyncComposition(himc, L"", msgs);
    g_candidateOpen = false;
    SyncCandidateNotify(false, msgs);
}

void ConsumePrefixForPunctLocked(std::string& outPrefixUtf8)
{
    outPrefixUtf8.clear();
    if (g_editState.inCompose) {
        outPrefixUtf8 = g_viewCache.composePrefix;
        SendRemoteResetCommitLocked();
        g_editState.ClearComposition();
        g_viewCache.Clear();
    } else if (!g_viewCache.candidates.empty()) {
        // 经服务端实时选词，避免候选窗右键提降权/删词后本地缓存过期
        taishen::ipc::KeyInputRequest req;
        req.seq = ++g_keySeq;
        req.sessionId = g_renderSessionId;
        req.hostPid = GetCurrentProcessId();
        req.vk = VK_SPACE;
        req.rawVk = VK_SPACE;
        req.asciiMode = g_editState.IsAscii();
        req.fresh = false;
        req.flags = taishen::ipc::kFlagHasTraditional |
                    taishen::ipc::kFlagHasShuangpin |
                    (g_editState.IsTraditional() ? taishen::ipc::kFlagTraditional : 0u) |
                    (g_appCfg.shuangpin_mode ? taishen::ipc::kFlagShuangpin : 0u);
        taishen::ipc::CandidateListResponse resp;
        if (Client().SendKeyInput(req, resp, 50) && resp.eaten) {
            if (!resp.committed.empty() && !resp.inCompose) {
                outPrefixUtf8 = resp.committed;
            } else if (resp.inCompose && !resp.composePrefix.empty()) {
                outPrefixUtf8 = resp.composePrefix;
                SendRemoteResetCommitLocked();
            } else if (!resp.candidates.empty()) {
                outPrefixUtf8 = resp.candidates[0].text;
                SendRemoteResetCommitLocked();
            }
            g_editState.ClearComposition();
            g_viewCache.Clear();
        } else {
            outPrefixUtf8 = g_viewCache.candidates[0].text;
            const bool isPrefix =
                (g_viewCache.candidates[0].reasons & taishen::ipc::kReasonPrefixWord) != 0;
            SendRemoteCommitLocked(g_editState.bufferUtf8, outPrefixUtf8,
                                   isPrefix ? -1 : 0);
            g_editState.ClearComposition();
            g_viewCache.Clear();
        }
    } else if (g_editState.HasBuffer()) {
        SendRemoteResetCommitLocked();
        g_editState.ClearComposition();
        g_viewCache.Clear();
    }
}

UINT FlushMessagesToList(HIMC hIMC, LPTRANSMSGLIST lpTransMsgList,
                         const std::vector<TRANSMSG>& msgs)
{
    const UINT capacity = lpTransMsgList->uMsgCount;
    std::lock_guard<std::mutex> lock(g_messageMutex);
    auto& pending = g_pendingMessages[hIMC];
    if (msgs.size() > kMaxPendingMessagesPerHimc -
                          (std::min)(pending.size(), kMaxPendingMessagesPerHimc)) {
        pending.clear();
        taishen::DebugLog("ImeToAsciiEx: pending message queue overflow, reset");
    }
    for (const TRANSMSG& msg : msgs) {
        if (pending.size() >= kMaxPendingMessagesPerHimc) {
            break;
        }
        pending.push_back(msg);
    }
    const UINT count = (std::min)(capacity, static_cast<UINT>(pending.size()));
    for (UINT i = 0; i < count; ++i) {
        lpTransMsgList->TransMsg[i] = pending.front();
        pending.pop_front();
    }
    lpTransMsgList->uMsgCount = count;
    if (pending.empty()) {
        g_pendingMessages.erase(hIMC);
    }
    return count;
}
