/// 泰深输入法进程外引擎与渲染服务（V4 D2+D3：`taishen_server.exe`）
///
/// 职责：
///   1. 以当前用户权限（优先 Program Files uiAccess 版）单实例常驻，绕开 AppContainer 限制；
///   2. 启动时一次性加载全量词库（system_dict.db / mmap 容器）与 %APPDATA% 用户词库；
///   3. 监听命名管道 `\\.\pipe\taishen-ime-render`（DACL 含当前用户 SID + AC + LPAC，SACL 含 LW）；
///   4. 线程模型：
///      - 重叠 IO 管道工作线程持 `engineMutex` 处理 `KeyInput`/`Commit`（连接上限/首帧超时保护）；
///      - 渲染指令（`Show`/`Move`/`Hide`/`ReloadConfig`）PostMessage 到 UI 线程执行；
///      - UI 线程 2s `WM_TIMER` 负责热重载 `config.ini` 与周期落盘用户学习队列。

#include <windows.h>
#include <dbghelp.h>
#include <sddl.h>
#include <shellapi.h>
#include <uiautomationclient.h>

#include <atomic>
#include <cstdio>
#include <cwctype>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "candidate_context_menu.h"
#include "candidate_window.h"
#include "config_apply.h"
#include "config_reader.h"
#include "debug_log.h"
#include "dpi_util.h"
#include "engine_bridge.h"
#include "engine_text.h"
#include "render_ipc.h"
#include "server_reconvert.h"
#include "server_toolbar_menu.h"
#include "settings_dialog.h"
#include "theme.h"
#include "voice_manager.h"

// banner_window.cpp 引用的进程模块句柄（服务端进程内等于 hInstance）
HMODULE g_hModule = nullptr;

namespace taishen {

std::string WideToUtf8(const std::wstring& wide)
{
    if (wide.empty()) {
        return std::string();
    }
    const int len = WideCharToMultiByte(
        CP_UTF8, 0, wide.c_str(), static_cast<int>(wide.size()),
        nullptr, 0, nullptr, nullptr);
    if (len <= 0) {
        return std::string();
    }
    std::string out(static_cast<size_t>(len), '\0');
    WideCharToMultiByte(
        CP_UTF8, 0, wide.c_str(), static_cast<int>(wide.size()),
        &out[0], len, nullptr, nullptr);
    return out;
}

} // namespace taishen

namespace {

constexpr UINT WM_APP_RENDER_CMD = WM_APP + 101;
constexpr UINT WM_APP_FOCUS_STATE = WM_APP + 103;
constexpr UINT WM_APP_SHOW_LANGBAR_MENU = WM_APP + 104;
constexpr UINT WM_APP_HOST_DISCONNECT = WM_APP + 105;
constexpr UINT WM_APP_HOST_KEY_ACTIVITY = WM_APP + 106;
constexpr UINT_PTR kTimerMaintenanceId = 1;
constexpr UINT kTimerMaintenanceMs = 2000;
constexpr UINT_PTR kTimerContextMenuDismissId = 2;
constexpr UINT kTimerContextMenuDismissMs = 25;
constexpr UINT_PTR kTimerToolbarFgId = 3;
constexpr UINT kTimerToolbarFgMs = 150;
/// 首帧按住定时器：坐标可能来自宿主旧页面，先不显示，期间新坐标到达即取消。
constexpr UINT_PTR kTimerHoldShowId = 4;
constexpr UINT kTimerHoldShowMs = 400;
constexpr wchar_t kServerMsgClass[] = L"TaishenImeServerMsgWindow";

constexpr int kMaxPipeConnections = 64;
constexpr DWORD kFirstFrameTimeoutMs = 5000;
constexpr DWORD kMidFrameTimeoutMs = 1000;
constexpr DWORD kServerWriteTimeoutMs = 200;
constexpr ULONGLONG kRateLimitLogMs = 5000;

/// UIA 客户端实例（进程内复用）。焦点元素反映当前真正的输入框，
/// 与 TSF 在切页面瞬间可能返回的旧页面矩形互补。
IUIAutomation* GetUiAutomationInstance()
{
    static IUIAutomation* s_uia = nullptr;
    static bool s_initTried = false;
    if (!s_initTried) {
        s_initTried = true;
        const HRESULT hrCo = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
        if (SUCCEEDED(hrCo) || hrCo == RPC_E_CHANGED_MODE) {
            CoCreateInstance(__uuidof(CUIAutomation), nullptr,
                             CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&s_uia));
        }
    }
    return s_uia;
}

/// 判断 TSF 的 caret 落点是否落在 UIA 焦点元素内：
///   1 = 在内（该落点属于当前真正的输入框，坐标可信）
///   0 = 在外（多半是宿主切页面后返回的旧页面矩形）
///  -1 = UIA 不可用（调用方按保守策略处理）
int CaretInsideFocusedElement(const RECT& caret, RECT* outRect)
{
    IUIAutomation* uia = GetUiAutomationInstance();
    if (uia == nullptr) {
        return -1;
    }
    IUIAutomationElement* el = nullptr;
    if (FAILED(uia->GetFocusedElement(&el)) || el == nullptr) {
        return -1;
    }
    RECT rc{};
    const HRESULT hr = el->get_CurrentBoundingRectangle(&rc);
    el->Release();
    if (FAILED(hr) || rc.right <= rc.left || rc.bottom <= rc.top) {
        return -1;
    }
    if (outRect != nullptr) {
        *outRect = rc;
    }
    constexpr LONG kTolerance = 8;
    const bool inside = caret.left >= rc.left - kTolerance &&
                        caret.left <= rc.right + kTolerance &&
                        caret.top >= rc.top - kTolerance &&
                        caret.top <= rc.bottom + kTolerance;
    return inside ? 1 : 0;
}

void LogFocusedElementRect(const char* tag)
{
    IUIAutomation* s_uia = GetUiAutomationInstance();
    if (s_uia == nullptr) {
        taishen::DebugLog(std::string("uia ") + tag + " unavailable");
        return;
    }
    IUIAutomationElement* el = nullptr;
    const HRESULT hr = s_uia->GetFocusedElement(&el);
    if (FAILED(hr) || el == nullptr) {
        taishen::DebugLog(std::string("uia ") + tag + " no-focus hr=" +
                          std::to_string(static_cast<long>(hr)));
        return;
    }
    RECT rc{};
    CONTROLTYPEID ctrl = 0;
    el->get_CurrentBoundingRectangle(&rc);
    el->get_CurrentControlType(&ctrl);
    std::string name;
    BSTR bstr = nullptr;
    if (SUCCEEDED(el->get_CurrentName(&bstr)) && bstr != nullptr) {
        name = taishen::WideToUtf8(std::wstring(bstr, SysStringLen(bstr)));
        SysFreeString(bstr);
        if (name.size() > 32) {
            name.resize(32);
        }
    }
    el->Release();
    taishen::DebugLog(
        std::string("uia ") + tag + " ctrl=" +
        std::to_string(static_cast<long>(ctrl)) + " rect=(" +
        std::to_string(rc.left) + "," + std::to_string(rc.top) + "," +
        std::to_string(rc.right) + "," + std::to_string(rc.bottom) + ") name=" +
        name);
}

struct PendingContextMenu {
    uint64_t sessionId = 0;
    int index = -1;
    std::string rawWord;
    std::string word;
    bool pinned = false;
    bool demoted = false;
};

constexpr uint32_t kMenuCmdPin = 1001;
constexpr uint32_t kMenuCmdDemote = 1002;
constexpr uint32_t kMenuCmdDelete = 1003;

struct ServerState {
    enum class ActiveMenuKind { None, Candidate, LangBar };

    taishen::CCandidateWindow candidateWindow;
    taishen::CCandidateContextMenu contextMenu;
    taishen::ServerToolbarController toolbar;
    std::wstring exeDir;
    std::wstring dictDir;
    std::wstring configDir;
    std::wstring configPath;
    FILETIME configMtime = {};
    taishen::ImeConfig cfg;

    // 渲染活跃会话（UI 线程独占）
    uint64_t activeSessionId = 0;
    uint32_t activeOwnerPid = 0;
    taishen::ipc::RenderCommand lastShow;
    bool hasLastShow = false;
    /// 首帧按住中：坐标可能来自宿主旧页面，等新坐标（与 held 不同）或超时才显示。
    bool holdShowActive = false;
    RECT holdShowCaret = {0, 0, 0, 0};
    /// 按住归属：服务端窗口被多个宿主进程共用，hold 不可跨宿主延续。
    uint32_t holdHostPid = 0;
    uint64_t holdSessionId = 0;
    bool rightClickMenuOpen = false;
    ActiveMenuKind activeMenuKind = ActiveMenuKind::None;
    PendingContextMenu pendingMenu;
    ULONGLONG suppressCandidateClickUntilTick = 0;
    bool menuPrevLDown = false;
    bool menuPrevRDown = false;
    bool menuPrevMDown = false;
    bool menuPrevEscDown = false;
    HWND menuOpenFgHwnd = nullptr;
    ULONGLONG menuOpenedTick = 0;
    HWND lastObservedFgHwnd = nullptr;

    // 引擎互斥锁与活跃输入会话（管道工作线程 + 维护定时器共用）
    std::mutex engineMutex;
    uint64_t activeInputSessionId = 0;
    std::atomic<bool> engineReady{false};
    std::atomic<bool> shuttingDown{false};
    std::atomic<uint32_t> windowBand{0};
    std::atomic<bool> curTraditional{false};
    std::atomic<bool> curShuangpin{false};
    std::atomic<bool> curAsciiPunct{false};
    std::atomic<bool> curToolbarEnabled{true};
    std::atomic<int> activeConnections{0};
    std::atomic<ULONGLONG> lastDictNotReadyLogTick{0};
    std::atomic<ULONGLONG> lastConnLimitLogTick{0};
    std::atomic<ULONGLONG> lastCompatClientLogTick{0};
    HWND msgHwnd = nullptr;
};

ServerState* g_state = nullptr;

std::string StripCandidateCommentUtf8(const std::string& raw)
{
    const size_t tab = raw.find('\t');
    return (tab != std::string::npos) ? raw.substr(0, tab) : raw;
}

void SyncContextMenuStyle(ServerState& st)
{
    st.contextMenu.SetTheme(st.candidateWindow.Theme());
    st.contextMenu.SetFont(st.candidateWindow.FontFace(), st.candidateWindow.FontSize());
    st.contextMenu.SetRadii(st.candidateWindow.CornerRadius(), st.candidateWindow.HiliteRadius());
}

void HideContextMenu(ServerState& st)
{
    if (st.msgHwnd != nullptr) {
        KillTimer(st.msgHwnd, kTimerContextMenuDismissId);
    }
    st.rightClickMenuOpen = false;
    st.activeMenuKind = ServerState::ActiveMenuKind::None;
    st.pendingMenu = {};
    st.menuOpenFgHwnd = nullptr;
    st.menuOpenedTick = 0;
    st.contextMenu.Hide();
}

/// 仅在右键菜单打开期间启用轻量轮询监听外部点击/切窗/ESC（不使用 WH_MOUSE_LL 全局钩子，避免触发安全软件全局钩子拦截）
void StartContextMenuDismissWatch(ServerState& st)
{
    st.menuPrevLDown = (GetAsyncKeyState(VK_LBUTTON) & 0x8000) != 0;
    st.menuPrevRDown = (GetAsyncKeyState(VK_RBUTTON) & 0x8000) != 0;
    st.menuPrevMDown = (GetAsyncKeyState(VK_MBUTTON) & 0x8000) != 0;
    st.menuPrevEscDown = (GetAsyncKeyState(VK_ESCAPE) & 0x8000) != 0;
    st.menuOpenFgHwnd = GetForegroundWindow();
    st.menuOpenedTick = GetTickCount64();
    if (st.msgHwnd != nullptr) {
        SetTimer(st.msgHwnd, kTimerContextMenuDismissId, kTimerContextMenuDismissMs, nullptr);
    }
}

void PollContextMenuDismiss(ServerState& st)
{
    if (!st.rightClickMenuOpen || !st.contextMenu.IsVisible()) {
        HideContextMenu(st);
        return;
    }

    const HWND curFg = GetForegroundWindow();
    if (st.activeMenuKind == ServerState::ActiveMenuKind::LangBar &&
        (GetTickCount64() - st.menuOpenedTick) < 250) {
        // 任务栏右键弹出语言栏菜单瞬间前台可能在 Shell_TrayWnd 与宿主间短暂切换，250ms 内仅同步基线
        st.menuOpenFgHwnd = curFg;
    } else if (st.menuOpenFgHwnd != nullptr && curFg != st.menuOpenFgHwnd &&
               curFg != st.contextMenu.Hwnd()) {
        HideContextMenu(st);
        return;
    }

    const SHORT lState = GetAsyncKeyState(VK_LBUTTON);
    const SHORT rState = GetAsyncKeyState(VK_RBUTTON);
    const SHORT mState = GetAsyncKeyState(VK_MBUTTON);
    const SHORT escState = GetAsyncKeyState(VK_ESCAPE);

    const bool lNow = (lState & 0x8000) != 0;
    const bool rNow = (rState & 0x8000) != 0;
    const bool mNow = (mState & 0x8000) != 0;
    const bool escNow = (escState & 0x8000) != 0;

    const bool lPressed = (!st.menuPrevLDown && (lNow || (lState & 0x0001) != 0));
    const bool rPressed = (!st.menuPrevRDown && (rNow || (rState & 0x0001) != 0));
    const bool mPressed = (!st.menuPrevMDown && (mNow || (mState & 0x0001) != 0));
    const bool escPressed = (!st.menuPrevEscDown && (escNow || (escState & 0x0001) != 0));

    st.menuPrevLDown = lNow;
    st.menuPrevRDown = rNow;
    st.menuPrevMDown = mNow;
    st.menuPrevEscDown = escNow;

    if (escPressed) {
        HideContextMenu(st);
        return;
    }

    if (lPressed || rPressed || mPressed) {
        POINT pt{};
        if (GetCursorPos(&pt) && !st.contextMenu.ScreenPointInMenu(pt)) {
            if (lPressed && st.candidateWindow.IsVisible()) {
                const HWND candHwnd = st.candidateWindow.Hwnd();
                RECT candRc{};
                if (candHwnd != nullptr && GetWindowRect(candHwnd, &candRc) &&
                    PtInRect(&candRc, pt)) {
                    st.suppressCandidateClickUntilTick = GetTickCount64() + 500;
                }
            }
            HideContextMenu(st);
        }
    }
}

void ExecuteCandidateMenuCommand(ServerState& st, uint32_t cmd)
{
    const PendingContextMenu ctx = st.pendingMenu;
    HideContextMenu(st);

    if (cmd == 0 || ctx.word.empty()) {
        return;
    }

    std::vector<std::string> refreshedCands;
    int refreshedPage = 0;
    int refreshedTotalPages = 0;
    bool mutated = false;
    {
        std::lock_guard<std::mutex> lock(st.engineMutex);
        if (!st.engineReady.load() || st.activeInputSessionId != ctx.sessionId) {
            return;
        }
        switch (cmd) {
        case kMenuCmdPin:
            if (ctx.pinned) {
                engine_unpin_word_scoped(nullptr, ctx.word.c_str());
            } else {
                engine_pin_word_scoped(nullptr, ctx.word.c_str());
            }
            mutated = true;
            break;
        case kMenuCmdDemote:
            if (ctx.demoted) {
                engine_undemote_word_scoped(nullptr, ctx.word.c_str());
            } else {
                engine_demote_word_scoped(nullptr, ctx.word.c_str());
            }
            mutated = true;
            break;
        case kMenuCmdDelete: {
            int delIdx = -1;
            const int count = engine_get_candidate_count();
            if (ctx.index >= 0 && ctx.index < count) {
                std::string cur;
                if (taishen::ReadEngineCandidate(ctx.index, cur) &&
                    (cur == ctx.rawWord || StripCandidateCommentUtf8(cur) == ctx.word)) {
                    delIdx = ctx.index;
                }
            }
            if (delIdx < 0) {
                for (int i = 0; i < count; ++i) {
                    std::string cur;
                    if (taishen::ReadEngineCandidate(i, cur) &&
                        (cur == ctx.rawWord || StripCandidateCommentUtf8(cur) == ctx.word)) {
                        delIdx = i;
                        break;
                    }
                }
            }
            if (delIdx >= 0) {
                engine_delete_candidate(delIdx);
                mutated = true;
            }
            break;
        }
        default:
            return;
        }

        if (mutated && st.activeInputSessionId == ctx.sessionId) {
            refreshedPage = engine_get_current_page();
            refreshedTotalPages = engine_get_total_pages();
            const int count = engine_get_candidate_count();
            refreshedCands.reserve(static_cast<size_t>(count > 0 ? count : 0));
            for (int i = 0; i < count; ++i) {
                std::string text;
                if (taishen::ReadEngineCandidate(i, text)) {
                    refreshedCands.push_back(std::move(text));
                }
            }
        }
    }

    if (!mutated) {
        return;
    }

    taishen::ForceLog(
        "taishen_server: right-click cmd=" + std::to_string(cmd) +
        " word=" + ctx.word + " cands=" + std::to_string(refreshedCands.size()));

    if (st.hasLastShow && st.activeSessionId == ctx.sessionId &&
        st.candidateWindow.IsVisible()) {
        st.lastShow.candidates = std::move(refreshedCands);
        st.lastShow.page = refreshedPage;
        st.lastShow.totalPages = refreshedTotalPages;
        st.lastShow.selectedIndex = 0;
        if (st.lastShow.candidates.empty() && st.lastShow.pinyin.empty()) {
            st.candidateWindow.Hide();
        } else {
            st.candidateWindow.SetSelectedIndex(0);
            st.candidateWindow.UpdateState(
                st.lastShow.pinyin,
                st.lastShow.candidates,
                st.lastShow.caret,
                st.lastShow.page,
                st.lastShow.totalPages);
        }
    }
}

/// 进程外候选窗自绘右键菜单：置顶 / 取消置顶 / 降权 / 恢复候选 / 删除该词。
/// 采用非模态 WS_EX_NOACTIVATE + ZBID_UIACCESS 自绘菜单窗口，与候选窗保持一致主题与圆角，
/// 点击全程不抢宿主焦点、不触发 TSF OnSetFocus(nullptr) 失焦隐藏。
void HandleCandidateRightClick(ServerState& st, int index)
{
    HideContextMenu(st);
    st.suppressCandidateClickUntilTick = 0;

    if (!st.hasLastShow) {
        return;
    }
    if (index < 0 || static_cast<size_t>(index) >= st.lastShow.candidates.size()) {
        return;
    }
    const std::string rawWord = st.lastShow.candidates[static_cast<size_t>(index)];
    const std::string word = StripCandidateCommentUtf8(rawWord);
    if (word.empty()) {
        return;
    }
    const uint64_t expectedSessionId = st.activeSessionId;

    bool pinned = false;
    bool demoted = false;
    {
        std::lock_guard<std::mutex> lock(st.engineMutex);
        if (!st.engineReady.load() || st.activeInputSessionId != expectedSessionId) {
            return;
        }
        pinned = (engine_is_pinned_scoped(nullptr, word.c_str()) == 1);
        demoted = (engine_is_demoted_scoped(nullptr, word.c_str()) == 1);
    }

    SyncContextMenuStyle(st);

    std::vector<taishen::CandidateMenuItem> items;
    items.reserve(4);
    items.push_back(taishen::CandidateMenuItem{
        kMenuCmdPin,
        pinned ? L"取消置顶" : L"置顶",
        L"",
        pinned ? taishen::CandidateMenuIcon::Unpin : taishen::CandidateMenuIcon::Pin,
        false,
        true,
    });
    items.push_back(taishen::CandidateMenuItem{
        kMenuCmdDemote,
        demoted ? L"恢复候选" : L"降权",
        demoted ? L"恢复原排序" : L"移出前两屏",
        demoted ? taishen::CandidateMenuIcon::Restore : taishen::CandidateMenuIcon::Demote,
        false,
        true,
    });
    items.push_back(taishen::CandidateMenuItem::Separator());
    items.push_back(taishen::CandidateMenuItem{
        kMenuCmdDelete,
        L"删除该词",
        L"",
        taishen::CandidateMenuIcon::Delete,
        false,
        true,
    });

    POINT pt{};
    GetCursorPos(&pt);

    st.pendingMenu = PendingContextMenu{
        expectedSessionId,
        index,
        rawWord,
        word,
        pinned,
        demoted,
    };

    if (!st.contextMenu.ShowAt(pt, items, [&st](uint32_t cmd) {
            ExecuteCandidateMenuCommand(st, cmd);
        })) {
        st.pendingMenu = {};
        return;
    }

    st.rightClickMenuOpen = true;
    st.activeMenuKind = ServerState::ActiveMenuKind::Candidate;
    StartContextMenuDismissWatch(st);
}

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

/// 合成单个虚拟键按下与抬起（中完整性 server 投递给前台宿主，包括 AppContainer/UWP）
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

void ApplyServerUiConfig(ServerState& st, const taishen::ImeConfig& cfg)
{
    taishen::SetDebugLogEnabled(cfg.debug_log);
    taishen::CandidateTheme resolvedTheme;
    const bool followSystem = taishen::ApplyThemeWithSystem(resolvedTheme, cfg);
    st.candidateWindow.SetTheme(resolvedTheme);
    st.candidateWindow.SetFollowSystemTheme(followSystem);
    st.candidateWindow.SetFont(cfg.font_face, cfg.font_size);
    st.candidateWindow.SetLabelFormat(cfg.label_format);
    st.candidateWindow.SetLayout(cfg.corner_radius, cfg.hilite_corner_radius, cfg.padding, cfg.candidate_spacing);
    st.candidateWindow.SetInlinePreedit(cfg.inline_preedit);
    st.candidateWindow.SetVerticalLayout(cfg.vertical_candidates);
    SyncContextMenuStyle(st);
    st.toolbar.SyncConfigAndTheme(cfg, resolvedTheme);
}

void ApplyServerEngineConfig(ServerState& st, const taishen::ImeConfig& cfg)
{
    taishen::ApplyConfigToEngine(cfg);
    engine_set_phrase_enabled(cfg.phrase_enabled ? 1 : 0);
    if (!cfg.phrase_path.empty()) {
        std::wstring p = cfg.phrase_path;
        if (p.size() < 2 || p[1] != L':') {
            p = st.dictDir + p;
        }
        const std::string utf8 = taishen::WideToUtf8(p);
        engine_set_phrase_path(utf8.empty() ? nullptr : utf8.c_str());
    }
    st.curTraditional.store(engine_get_traditional() == 1);
    st.curShuangpin.store(engine_get_shuangpin() == 1);
}

void ApplyServerConfigAll(ServerState& st)
{
    const taishen::ImeConfig cfg = taishen::LoadConfig(st.configDir);
    ApplyServerUiConfig(st, cfg);
    {
        std::lock_guard<std::mutex> lock(st.engineMutex);
        st.cfg = cfg;
        st.curAsciiPunct.store(cfg.ascii_punct);
        st.curToolbarEnabled.store(cfg.toolbar_enabled);
        if (st.engineReady.load() || engine_get_ascii_mode() >= 0) {
            ApplyServerEngineConfig(st, cfg);
        } else {
            st.curTraditional.store(cfg.traditional_enabled);
            st.curShuangpin.store(cfg.shuangpin_mode);
        }
    }
}

void InitConfigWatch(ServerState& st)
{
    st.configPath = taishen::ResolveConfigPath(st.configDir);
    WIN32_FILE_ATTRIBUTE_DATA attrs{};
    if (GetFileAttributesExW(st.configPath.c_str(), GetFileExInfoStandard, &attrs)) {
        st.configMtime = attrs.ftLastWriteTime;
    }
}

void ReloadServerConfigIfChanged(ServerState& st)
{
    if (!taishen::CheckConfigFileChanged(st.configDir, st.configPath, st.configMtime)) {
        return;
    }
    ApplyServerConfigAll(st);
    taishen::DebugLog("taishen_server: config.ini reloaded");
}

void InitServerEngineWorker(ServerState* st)
{
    const ULONGLONG t0 = GetTickCount64();

    taishen::ImeConfig cfg;
    {
        std::lock_guard<std::mutex> lock(st->engineMutex);
        cfg = st->cfg;
    }

    std::wstring dictPath = taishen::ResolveDictPath(cfg, st->dictDir);
    if (dictPath.empty() && FileExistsW(st->dictDir + L"system_dict.db")) {
        dictPath = st->dictDir + L"system_dict.db";
    }
    const std::string dictPathUtf8 = taishen::WideToUtf8(dictPath);
    const std::wstring userDictPath = taishen::ResolveUserDictPath(cfg, st->dictDir);
    const std::string userDictUtf8 = taishen::WideToUtf8(userDictPath);

    {
        std::lock_guard<std::mutex> lock(st->engineMutex);
        const int initRet = engine_init(dictPathUtf8.empty() ? nullptr : dictPathUtf8.c_str());
        if (initRet != 0) {
            taishen::ForceLog("taishen_server: engine_init failed ret=" + std::to_string(initRet));
            return;
        }
        engine_set_user_dict_path(userDictUtf8.empty() ? nullptr : userDictUtf8.c_str());
        ApplyServerEngineConfig(*st, cfg);

        const std::wstring priorPath = st->dictDir + L"context_prior.db";
        if (FileExistsW(priorPath)) {
            const std::string priorUtf8 = taishen::WideToUtf8(priorPath);
            engine_set_context_prior_path(priorUtf8.c_str());
        }
        const std::wstring bigramPath = st->dictDir + L"bigram.db";
        if (FileExistsW(bigramPath)) {
            const std::string bigramUtf8 = taishen::WideToUtf8(bigramPath);
            engine_set_bigram_path(bigramUtf8.c_str());
        }
    }

    // 拆字词表（2.1MB YAML）仅操作 RADICAL 锁，放锁外加载不阻塞首键查询
    const std::wstring radicalPath = st->dictDir + L"radical_pinyin.dict.yaml";
    if (FileExistsW(radicalPath)) {
        const std::string radicalUtf8 = taishen::WideToUtf8(radicalPath);
        engine_set_radical_path(radicalUtf8.c_str());
    }

    int status = engine_dict_load_status();
    while (status == 1 && (GetTickCount64() - t0) < 30000 && !st->shuttingDown.load()) {
        Sleep(10);
        status = engine_dict_load_status();
    }

    const int entries = engine_dict_entry_count();
    const bool ready = (engine_dict_ready() == 1);
    const ULONGLONG elapsed = GetTickCount64() - t0;
    st->engineReady.store(ready);

    char buildBuf[128] = {0};
    engine_build_id(buildBuf, static_cast<int>(sizeof(buildBuf)));

    taishen::ForceLog(
        "taishen_server: engine ready=" + std::string(ready ? "1" : "0") +
        " status=" + std::to_string(status) +
        " entries=" + std::to_string(entries) +
        " elapsed=" + std::to_string(elapsed) + "ms" +
        " build=" + std::string(buildBuf[0] != '\0' ? buildBuf : "unknown") +
        " dict=" + (dictPathUtf8.empty() ? std::string("(builtin)") : dictPathUtf8));
}

bool IsServerKeypadKey(uint32_t rawVk)
{
    if (rawVk >= VK_NUMPAD0 && rawVk <= VK_NUMPAD9) {
        return true;
    }
    switch (rawVk) {
    case VK_MULTIPLY:
    case VK_ADD:
    case VK_SEPARATOR:
    case VK_SUBTRACT:
    case VK_DECIMAL:
    case VK_DIVIDE:
        return true;
    default:
        return false;
    }
}

bool ServerKeypadShiftEquivalent(uint32_t rawVk)
{
    return rawVk == VK_ADD || rawVk == VK_MULTIPLY;
}

void PopulateCandidateResponse(taishen::ipc::CandidateListResponse& resp)
{
    taishen::ReadEngineUtf8(
        [](char* buf, int cap) { return engine_get_preedit_str(buf, cap); },
        resp.preedit);
    taishen::ReadEnginePinyin(resp.pinyin);
    taishen::ReadEngineSyllableDisplay(resp.syllable);

    resp.inCompose = (engine_in_compose() == 1);
    if (resp.inCompose) {
        taishen::ReadEngineUtf8(
            [](char* buf, int cap) { return engine_compose_prefix(buf, cap); },
            resp.composePrefix);
    } else {
        resp.composePrefix.clear();
    }

    resp.page = engine_get_current_page();
    resp.totalPages = engine_get_total_pages();
    resp.totalCandidates = engine_get_total_candidate_count();
    resp.pageSize = engine_get_page_size();
    resp.selectedIndex = 0;
    resp.cursor = engine_get_cursor();
    resp.inputMode = engine_input_mode();
    resp.symbolPrefix = (engine_is_symbol_prefix() == 1);
    resp.semicolonActive = (engine_semicolon_key_active() == 1);

    resp.candidates.clear();
    const int count = engine_get_candidate_count();
    for (int i = 0; i < count; ++i) {
        taishen::ipc::CandidateItem item;
        if (!taishen::ReadEngineCandidate(i, item.text)) {
            continue;
        }
        EngineCandidateMeta meta{};
        if (engine_get_candidate_meta(i, &meta) == 0) {
            item.tier = meta.tier;
            item.reasons = meta.reasons;
            item.hasScore = (meta.has_score != 0);
            item.score = meta.score;
        }
        resp.candidates.push_back(std::move(item));
    }
}

/// 处理来自 DLL 的单次按键请求（须在持有 `st->engineMutex` 下调用）
void ProcessServerKeyInputLocked(ServerState& st,
                                 const taishen::ipc::KeyInputRequest& req,
                                 taishen::ipc::CandidateListResponse& resp)
{
    resp = taishen::ipc::CandidateListResponse{};
    resp.seq = req.seq;
    resp.sessionId = req.sessionId;

    // 切换活跃会话或客户端无未完成拼音时重置，杜绝跨会话拼音串串扰；
    // 保留 last_committed / context_map / pin_words / demoted_words，确保跨宿主排序一致。
    if (st.activeInputSessionId != req.sessionId) {
        engine_reset();
        st.activeInputSessionId = req.sessionId;
    } else if (req.fresh &&
               (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1)) {
        engine_reset();
    }

    engine_set_ascii_mode(req.asciiMode ? 1 : 0);
    if ((req.flags & taishen::ipc::kFlagHasTraditional) != 0) {
        const bool targetTrad = (req.flags & taishen::ipc::kFlagTraditional) != 0;
        if ((engine_get_traditional() == 1) != targetTrad) {
            engine_set_traditional(targetTrad ? 1 : 0);
        }
        st.curTraditional.store(engine_get_traditional() == 1);
    }
    if ((req.flags & taishen::ipc::kFlagHasShuangpin) != 0) {
        const bool targetSp = (req.flags & taishen::ipc::kFlagShuangpin) != 0;
        if ((engine_get_shuangpin() == 1) != targetSp) {
            engine_set_shuangpin(targetSp ? 1 : 0);
        }
        st.curShuangpin.store(engine_get_shuangpin() == 1);
    }

    const uint32_t effVk = req.vk;
    const uint32_t rawVk = (req.rawVk != 0) ? req.rawVk : req.vk;
    const bool shift = (req.modifiers & taishen::ipc::kModShift) != 0;
    const bool ctrl = (req.modifiers & taishen::ipc::kModCtrl) != 0;
    const bool alt = (req.modifiers & taishen::ipc::kModAlt) != 0;
    const bool capsLock = (req.modifiers & taishen::ipc::kModCapsLock) != 0;
    const bool keypad = IsServerKeypadKey(rawVk);
    const bool shiftDown = shift || ServerKeypadShiftEquivalent(rawVk);
    const taishen::KeyBindings& keys = st.cfg.keys;

    bool handled = false;
    bool eaten = false;

    // 1. 组词中间态回车 / 退格优先接管
    if (effVk == VK_RETURN && engine_in_compose() == 1) {
        std::string prefix;
        taishen::ReadEngineComposePrefix(prefix);
        if (!prefix.empty()) {
            engine_reset();
            resp.committed = std::move(prefix);
            eaten = true;
            handled = true;
        }
    }
    if (!handled && effVk == VK_BACK && !ctrl && engine_in_compose() == 1) {
        std::string prefix;
        taishen::ReadEngineComposePrefix(prefix);
        if (!prefix.empty()) {
            std::string undone;
            taishen::ReadEngineComposeUndo(undone);
            eaten = true;
            handled = true;
        }
    }

    // 2. 特殊模式（计算器 c / 数字大写 R / Unicode U）
    if (!handled) {
        const int mode = engine_input_mode();
        if (mode == 1 || mode == 2 || mode == 3) {
            if (keypad && (mode == 1 || mode == 2)) {
                char kp = 0;
                switch (rawVk) {
                case VK_ADD:       kp = '+'; break;
                case VK_SUBTRACT:  kp = '-'; break;
                case VK_MULTIPLY:  kp = '*'; break;
                case VK_DIVIDE:    kp = '/'; break;
                case VK_DECIMAL:   kp = '.'; break;
                case VK_SEPARATOR: kp = ','; break;
                default: break;
                }
                if (kp != 0) {
                    engine_process_key(kp);
                    eaten = true;
                    handled = true;
                }
            }
            if (!handled && effVk >= '0' && effVk <= '9') {
                char ch = static_cast<char>(effVk);
                bool badShift = false;
                if (shift && effVk == '8') ch = '*';
                else if (shift && effVk == '9') ch = '(';
                else if (shift && effVk == '0') ch = ')';
                else if (shift) badShift = true;
                if (!badShift) {
                    engine_process_key(ch);
                    eaten = true;
                }
                handled = true;
            }
            if (!handled && (mode == 1 || mode == 2)) {
                char ch = 0;
                if (effVk == VK_OEM_PERIOD && !shift) ch = '.';
                else if (effVk == VK_OEM_PLUS && !shift) ch = '+';
                else if (effVk == VK_OEM_MINUS && !shift) ch = '-';
                else if (effVk == VK_OEM_2 && !shift) ch = '/';
                else if (effVk == VK_OEM_5 && !shift) ch = '%';
                else if (effVk == '6' && shift) ch = '^';
                if (ch != 0) {
                    engine_process_key(ch);
                    eaten = true;
                    handled = true;
                }
            }
        }
    }

    // 3. 翻页（优先于标点语义）
    if (!handled && engine_get_candidate_count() > 0) {
        const bool plusMinus =
            (effVk == VK_OEM_PLUS || effVk == VK_OEM_MINUS) &&
            (keypad ? keys.page_numpad : keys.page_minus_equal);
        const bool commaPeriod =
            (effVk == VK_OEM_COMMA || effVk == VK_OEM_PERIOD) &&
            !keypad && !shiftDown && keys.page_comma_period;
        if (effVk == VK_PRIOR || effVk == VK_NEXT || plusMinus || commaPeriod) {
            const bool forward =
                (effVk == VK_NEXT || effVk == VK_OEM_PLUS || effVk == VK_OEM_PERIOD);
            if (engine_page(forward ? 1 : -1) > 0) {
                eaten = true;
            }
            handled = true;
        }
    }

    // 4. 以词定字（[ 首字 / ] 末字）
    if (!handled && (effVk == VK_OEM_4 || effVk == VK_OEM_6) && !shiftDown &&
        keys.page_brackets && engine_get_candidate_count() > 0) {
        std::string selected;
        if (taishen::ReadEngineTakenChar(effVk == VK_OEM_4, selected)) {
            resp.committed = std::move(selected);
            eaten = true;
            handled = true;
        }
    }

    // 5. 双拼分号编码键
    if (!handled && effVk == VK_OEM_1 && !shift &&
        engine_semicolon_key_active() == 1) {
        engine_process_key(';');
        eaten = true;
        handled = true;
    }

    // 5b. 全拼显式隔音符 '（xi'an / fan'gan）：普通中文全拼输入非空时送入引擎
    // engine_process_key 返回候选数而非 1/0 布尔码，此处无条件吞键（与字母分支一致），
    // 防止候选数 >1 或连按两次 ' 时漏键回文档导致组合串状态分叉。
    if (!handled && effVk == VK_OEM_7 && !shift && !ctrl && !alt &&
        !req.asciiMode && !st.curShuangpin.load() &&
        engine_in_compose() == 0 && engine_input_mode() == 0 &&
        engine_get_pinyin_str(nullptr, 0) > 1) {
        engine_process_key('\'');
        eaten = true;
        handled = true;
    }

    // 6. 字母 A-Z
    if (!handled && effVk >= 'A' && effVk <= 'Z') {
        if (!ctrl && !alt && !req.asciiMode && !capsLock && !shift) {
            const char ch = static_cast<char>(effVk + ('a' - 'A'));
            engine_process_key(static_cast<int>(ch));
            eaten = true;
        }
        handled = true;
    }

    // 7. Ctrl+BackSpace 删音节
    if (!handled && effVk == VK_BACK && ctrl) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_backspace_syllable();
            eaten = true;
        }
        handled = true;
    }

    // 8. Tab / Shift+Tab 移光标
    if (!handled && effVk == VK_TAB) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_move_cursor(shift ? -1 : 1);
            eaten = true;
        }
        handled = true;
    }

    // 8b. ←/→/Home/End 移光标（S2.1：逐字符 ±2 / Ctrl 音节 ±1 / 首尾 ∓3）
    if (!handled && (effVk == VK_LEFT || effVk == VK_RIGHT ||
                     effVk == VK_HOME || effVk == VK_END)) {
        if (!alt && engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_move_cursor(taishen::ipc::CursorDeltaForNavKey(effVk, ctrl));
            eaten = true;
        }
        handled = true;
    }

    // 9. Ctrl+Delete 删候选
    if (!handled && effVk == VK_DELETE && ctrl) {
        if (engine_get_candidate_count() > 0) {
            engine_delete_candidate(0);
            eaten = true;
        }
        handled = true;
    }

    // 10. 退格
    if (!handled && effVk == VK_BACK) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_backspace();
            eaten = true;
        }
        handled = true;
    }

    // 11. 空格选第 0 候选（组词态中间音节继续留组词，末音节返回整词 committed）
    if (!handled && effVk == VK_SPACE) {
        if (engine_get_candidate_count() > 0) {
            std::string selected;
            const bool selectedOk = taishen::ReadEngineSelectedCandidate(0, selected);
            if (selectedOk || engine_in_compose() == 1) {
                if (engine_in_compose() != 1 && selectedOk) {
                    resp.committed = std::move(selected);
                }
                eaten = true;
            }
        }
        handled = true;
    }

    // 12. v 前缀数字分类别名（v1-v9）
    if (!handled && !keypad && effVk >= '1' && effVk <= '9' &&
        engine_is_symbol_prefix() == 1) {
        engine_process_key(static_cast<int>(effVk));
        eaten = true;
        handled = true;
    }

    // 13. 数字键 1-9 选词
    if (!handled && !keypad && effVk >= '1' && effVk <= '9') {
        const int index = static_cast<int>(effVk - '1');
        if (engine_get_candidate_count() > index) {
            std::string selected;
            const bool selectedOk = taishen::ReadEngineSelectedCandidate(index, selected);
            if (selectedOk || engine_in_compose() == 1) {
                if (engine_in_compose() != 1 && selectedOk) {
                    resp.committed = std::move(selected);
                }
                eaten = true;
            }
        } else if (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1) {
            eaten = true;
        }
        handled = true;
    }

    // 14. 输入进行中按 0 或小键盘数字
    if (!handled && effVk >= '0' && effVk <= '9' &&
        (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1)) {
        eaten = true;
        handled = true;
    }

    // 15. 回车提交原拼音串
    if (!handled && effVk == VK_RETURN) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            std::string py;
            taishen::ReadEnginePinyin(py);
            engine_reset();
            resp.committed = std::move(py);
            eaten = true;
        }
        handled = true;
    }

    // 16. Esc 取消
    if (!handled && effVk == VK_ESCAPE) {
        if (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_reset();
        }
        eaten = false;
        handled = true;
    }

    resp.eaten = eaten;
    PopulateCandidateResponse(resp);
}

void HandleServerCommit(ServerState& st, const taishen::ipc::CommitRequest& req)
{
    std::lock_guard<std::mutex> lock(st.engineMutex);
    if (req.word.empty()) {
        if (st.activeInputSessionId == req.sessionId) {
            engine_reset();
        }
        return;
    }
    if (st.activeInputSessionId == req.sessionId && req.index >= 0) {
        std::string curPy;
        std::string curWord;
        taishen::ReadEnginePinyin(curPy);
        const bool gotCand = taishen::ReadEngineCandidate(req.index, curWord);
        if (curPy == req.pinyin && gotCand && curWord == req.word) {
            std::string dummy;
            taishen::ReadEngineSelectedCandidate(req.index, dummy);
            return;
        }
    }
    engine_commit_word(req.pinyin.c_str(), req.word.c_str());
}

void PostHideForSession(ServerState* st, uint64_t sid, uint32_t ownerPid)
{
    if (st->msgHwnd == nullptr || sid == 0) {
        return;
    }
    auto cmd = std::make_unique<taishen::ipc::RenderCommand>();
    cmd->op = taishen::ipc::RenderOp::Hide;
    cmd->sessionId = sid;
    cmd->hostPid = ownerPid;
    if (PostMessageW(st->msgHwnd, WM_APP_RENDER_CMD, 0, reinterpret_cast<LPARAM>(cmd.get()))) {
        cmd.release();
    }
}

bool IsHostPidForegroundEligible(uint32_t hostPid, DWORD* outFgPid = nullptr)
{
    if (outFgPid != nullptr) {
        *outFgPid = 0;
    }
    if (hostPid == 0) {
        return false;
    }
    const HWND fg = GetForegroundWindow();
    if (fg == nullptr) {
        // 无前景窗口（无头测试桌面/锁屏切换瞬间）放行
        return true;
    }
    DWORD fgPid = 0;
    GetWindowThreadProcessId(fg, &fgPid);
    if (outFgPid != nullptr) {
        *outFgPid = fgPid;
    }
    if (fgPid == hostPid) {
        return true;
    }
    const HWND rootOwner = GetAncestor(fg, GA_ROOTOWNER);
    if (rootOwner != nullptr && rootOwner != fg) {
        DWORD roPid = 0;
        GetWindowThreadProcessId(rootOwner, &roPid);
        if (roPid == hostPid) {
            return true;
        }
    }
    GUITHREADINFO gti{};
    gti.cbSize = sizeof(gti);
    if (GetGUIThreadInfo(0, &gti)) {
        auto matchesHwndPid = [hostPid](HWND hw) -> bool {
            if (hw == nullptr) {
                return false;
            }
            DWORD p = 0;
            GetWindowThreadProcessId(hw, &p);
            return p == hostPid;
        };
        if (matchesHwndPid(gti.hwndFocus) ||
            matchesHwndPid(gti.hwndActive) ||
            matchesHwndPid(gti.hwndCaret)) {
            return true;
        }
    }
    struct ChildSearch {
        uint32_t hostPid;
        bool matched;
    } search{hostPid, false};
    EnumChildWindows(
        fg,
        [](HWND child, LPARAM lp) -> BOOL {
            auto* s = reinterpret_cast<ChildSearch*>(lp);
            DWORD childPid = 0;
            GetWindowThreadProcessId(child, &childPid);
            if (childPid == s->hostPid) {
                s->matched = true;
                return FALSE;
            }
            return TRUE;
        },
        reinterpret_cast<LPARAM>(&search));
    return search.matched;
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

/// 末级异常处理（审计 P1-2）：server 崩溃时必须留下可见证据与 Minidump。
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

LRESULT CALLBACK ServerMsgWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam)
{
    if (msg == WM_APP_RENDER_CMD && g_state != nullptr) {
        std::unique_ptr<taishen::ipc::RenderCommand> cmd(
            reinterpret_cast<taishen::ipc::RenderCommand*>(lParam));
        if (!cmd) {
            return 0;
        }
        switch (cmd->op) {
        case taishen::ipc::RenderOp::Show: {
            DWORD fgPid = 0;
            if (!IsHostPidForegroundEligible(cmd->hostPid, &fgPid)) {
                taishen::ForceLog(
                    "taishen_server: Show dropped (non-foreground hostPid=" +
                    std::to_string(cmd->hostPid) + " fgPid=" +
                    std::to_string(fgPid) + ")");
                break;
            }
            if (g_state->rightClickMenuOpen &&
                g_state->activeMenuKind == ServerState::ActiveMenuKind::Candidate) {
                HideContextMenu(*g_state);
            }
            g_state->toolbar.OnHostKeyActivity(cmd->hostPid, false);
            const bool wasVisible = g_state->candidateWindow.IsVisible();
            const uint64_t prevSid = g_state->activeSessionId;
            const bool hadPrevCaret = g_state->hasLastShow;
            const RECT prevCaret = g_state->lastShow.caret;
            g_state->activeSessionId = cmd->sessionId;
            g_state->activeOwnerPid = cmd->hostPid;
            g_state->lastShow = *cmd;
            g_state->hasLastShow = true;
            g_state->candidateWindow.SetInlinePreedit(cmd->inlinePreedit);
            g_state->candidateWindow.SetSelectedIndex(cmd->selectedIndex);
            g_state->candidateWindow.SetCursorPos(cmd->cursorPos);
            g_state->candidateWindow.SetMultiRow(cmd->multiRow);
            // 首帧（本轮第一次显示）坐标可能是宿主旧页面的选择矩形：先按住不显示。
            // 放行条件：坐标与按住值不同，且属于同一宿主（服务端窗口被多进程共用，
            // hold 不可跨宿主延续）。纯续按不重置计时器，避免一次慢速输入被无限顺延。
            const bool sameHost =
                cmd->hostPid == g_state->holdHostPid &&
                cmd->sessionId == g_state->holdSessionId;
            const bool sameAsHeld =
                g_state->holdShowActive && sameHost &&
                cmd->caret.left == g_state->holdShowCaret.left &&
                cmd->caret.top == g_state->holdShowCaret.top;
            const bool holdStale = g_state->holdShowActive && !sameHost;
            bool holdNow = false;
            bool holdContinue = false;
            if (holdStale) {
                // 换了宿主：上一宿主的 hold 作废，按当前宿主正常显示
                g_state->holdShowActive = false;
            } else if (g_state->holdShowActive && !sameAsHeld) {
                g_state->holdShowActive = false;
                taishen::ForceLog(
                    "taishen_server: hold release on new caret=(" +
                    std::to_string(cmd->caret.left) + "," +
                    std::to_string(cmd->caret.top) + ")");
            } else if (cmd->holdFirstFrame && !wasVisible) {
                // UIA 焦点元素能反映真正的输入框：caret 落点若落在其矩形内，说明这帧
                // 坐标属于当前输入框，直接显示（避免把正常输入也按住）；不在内则判为
                // 旧页面矩形，先按住等新坐标。UIA 不可用时按保守策略按住。
                RECT uiaRect{};
                const ULONGLONG uiaTick = GetTickCount64();
                const int insideUia = CaretInsideFocusedElement(cmd->caret, &uiaRect);
                const ULONGLONG uiaMs = GetTickCount64() - uiaTick;
                if (insideUia == 1) {
                    taishen::DebugLog(
                        "taishen_server: hold skip (caret inside uia rect=(" +
                        std::to_string(uiaRect.left) + "," +
                        std::to_string(uiaRect.top) + "," +
                        std::to_string(uiaRect.right) + "," +
                        std::to_string(uiaRect.bottom) + ") uia_ms=" +
                        std::to_string(uiaMs) + ")");
                    g_state->holdShowActive = false;
                } else {
                    taishen::ForceLog(
                        "taishen_server: hold because caret outside uia verdict=" +
                        std::to_string(insideUia) + " uia_ms=" +
                        std::to_string(uiaMs) + " rect=(" +
                        std::to_string(uiaRect.left) + "," +
                        std::to_string(uiaRect.top) + "," +
                        std::to_string(uiaRect.right) + "," +
                        std::to_string(uiaRect.bottom) + ") caret=(" +
                        std::to_string(cmd->caret.left) + "," +
                        std::to_string(cmd->caret.top) + ")");
                    g_state->holdShowActive = true;
                    g_state->holdShowCaret = cmd->caret;
                    g_state->holdHostPid = cmd->hostPid;
                    g_state->holdSessionId = cmd->sessionId;
                    holdNow = true;
                }
            } else if (sameAsHeld) {
                holdNow = true;      // 仍是过期坐标，继续按住
                holdContinue = true; // 但不重置计时器
            }
            if (holdNow) {
                if (!holdContinue) {
                    SetTimer(g_state->msgHwnd, kTimerHoldShowId, kTimerHoldShowMs,
                             nullptr);
                    // 探针：记录这一刻的 UIA 焦点元素，与 TSF caret 对照
                    LogFocusedElementRect("first-frame");
                }
                taishen::ForceLog(
                    "taishen_server: hold " +
                    std::string(holdContinue ? "continue" : "first-frame") +
                    " caret=(" + std::to_string(cmd->caret.left) + "," +
                    std::to_string(cmd->caret.top) + ")");
            } else {
                g_state->holdShowActive = false;
                KillTimer(g_state->msgHwnd, kTimerHoldShowId);
                g_state->candidateWindow.UpdateState(
                    cmd->pinyin, cmd->candidates, cmd->caret, cmd->page,
                    cmd->totalPages);
            }
            const DWORD band = g_state->candidateWindow.WindowBand();
            if (band != 0) {
                g_state->windowBand.store(static_cast<uint32_t>(band));
            }
            const int dy = hadPrevCaret
                               ? (cmd->caret.top > prevCaret.top
                                      ? cmd->caret.top - prevCaret.top
                                      : prevCaret.top - cmd->caret.top)
                               : 0;
            if (!wasVisible || prevSid != cmd->sessionId || dy > 4) {
                const HWND hw = g_state->candidateWindow.Hwnd();
                RECT wr{};
                if (hw != nullptr) {
                    GetWindowRect(hw, &wr);
                }
                taishen::ForceLog(
                    "taishen_server: Show sid=" + std::to_string(cmd->sessionId) +
                    " hostPid=" + std::to_string(cmd->hostPid) +
                    " cands=" + std::to_string(cmd->candidates.size()) +
                    " prev=(" + std::to_string(prevCaret.left) + "," +
                    std::to_string(prevCaret.top) + ")" +
                    " caret=(" + std::to_string(cmd->caret.left) + "," +
                    std::to_string(cmd->caret.top) + "," +
                    std::to_string(cmd->caret.right) + "," +
                    std::to_string(cmd->caret.bottom) + ")" +
                    " win=(" + std::to_string(wr.left) + "," +
                    std::to_string(wr.top) + "," +
                    std::to_string(wr.right) + "," +
                    std::to_string(wr.bottom) + ")" +
                    " band=" + std::to_string(band) +
                    " vis=" + (g_state->candidateWindow.IsVisible() ? "1" : "0"));
            }
            break;
        }
        case taishen::ipc::RenderOp::Move:
            if (g_state->hasLastShow && g_state->activeSessionId == cmd->sessionId &&
                g_state->candidateWindow.IsVisible() &&
                (g_state->activeOwnerPid == 0 || cmd->hostPid == 0 ||
                 cmd->hostPid == g_state->activeOwnerPid)) {
                if (g_state->rightClickMenuOpen &&
                    g_state->activeMenuKind == ServerState::ActiveMenuKind::Candidate &&
                    !EqualRect(&g_state->lastShow.caret, &cmd->caret)) {
                    HideContextMenu(*g_state);
                }
                g_state->lastShow.caret = cmd->caret;
                g_state->candidateWindow.UpdateState(
                    g_state->lastShow.pinyin,
                    g_state->lastShow.candidates,
                    g_state->lastShow.caret,
                    g_state->lastShow.page,
                    g_state->lastShow.totalPages);
            }
            break;
        case taishen::ipc::RenderOp::Hide:
            if ((cmd->sessionId == 0 || g_state->activeSessionId == cmd->sessionId) &&
                (g_state->activeOwnerPid == 0 || cmd->hostPid == 0 ||
                 cmd->hostPid == g_state->activeOwnerPid)) {
                if (g_state->activeMenuKind == ServerState::ActiveMenuKind::Candidate) {
                    HideContextMenu(*g_state);
                }
                g_state->hasLastShow = false;
                g_state->activeOwnerPid = 0;
                g_state->holdShowActive = false;
                KillTimer(g_state->msgHwnd, kTimerHoldShowId);
                g_state->candidateWindow.Hide();
            }
            break;
        case taishen::ipc::RenderOp::ReloadConfig:
            ApplyServerConfigAll(*g_state);
            break;
        default:
            break;
        }
        return 0;
    }
    if (msg == WM_APP_FOCUS_STATE && g_state != nullptr) {
        std::unique_ptr<taishen::ipc::FocusStateMessage> fm(
            reinterpret_cast<taishen::ipc::FocusStateMessage*>(lParam));
        if (fm) {
            g_state->toolbar.OnFocusState(*fm);
        }
        return 0;
    }
    if (msg == WM_APP_SHOW_LANGBAR_MENU && g_state != nullptr) {
        std::unique_ptr<taishen::ipc::LangBarMenuRequest> req(
            reinterpret_cast<taishen::ipc::LangBarMenuRequest*>(lParam));
        if (req) {
            g_state->toolbar.OnShowLangBarMenu(*req);
        }
        return 0;
    }
    if (msg == WM_APP_HOST_DISCONNECT && g_state != nullptr) {
        g_state->toolbar.OnHostThreadDisconnected(static_cast<uint32_t>(wParam));
        // 宿主在按住期间断开：清掉按住状态，否则新宿主的首帧可能被判为续按而扣住
        g_state->holdShowActive = false;
        KillTimer(g_state->msgHwnd, kTimerHoldShowId);
        return 0;
    }
    if (msg == WM_APP_HOST_KEY_ACTIVITY && g_state != nullptr) {
        if (g_state->rightClickMenuOpen &&
            g_state->activeMenuKind == ServerState::ActiveMenuKind::Candidate) {
            HideContextMenu(*g_state);
        }
        g_state->toolbar.OnHostKeyActivity(static_cast<uint32_t>(wParam), lParam != 0);
        return 0;
    }
    if (msg == WM_TIMER && g_state != nullptr) {
        if (wParam == kTimerContextMenuDismissId) {
            PollContextMenuDismiss(*g_state);
            return 0;
        }
        if (wParam == kTimerToolbarFgId) {
            const HWND fg = GetForegroundWindow();
            if (fg != g_state->lastObservedFgHwnd) {
                g_state->lastObservedFgHwnd = fg;
                taishen::CBannerWindow::Instance().EvaluateForeground();
            }
            return 0;
        }
        if (wParam == kTimerMaintenanceId) {
            ReloadServerConfigIfChanged(*g_state);
            g_state->toolbar.RefreshToolbar();
            engine_flush_user_writes(0);
            return 0;
        }
        if (wParam == kTimerHoldShowId) {
            KillTimer(hwnd, kTimerHoldShowId);
            if (g_state->holdShowActive) {
                // 超时仍未见新坐标：按住那一帧多半是宿主旧页面的选择矩形。
                // 宁可本次不显示（下一次按键会重新取坐标），也不把候选窗画到旧位置。
                g_state->holdShowActive = false;
                taishen::ForceLog(
                    "taishen_server: hold timeout, drop stale frame caret=(" +
                    std::to_string(g_state->holdShowCaret.left) + "," +
                    std::to_string(g_state->holdShowCaret.top) + ")");
            }
            return 0;
        }
    }
    if (msg == WM_SETTINGCHANGE && g_state != nullptr) {
        g_state->candidateWindow.OnSystemThemeChanged();
        SyncContextMenuStyle(*g_state);
        taishen::ImeConfig cfgCopy;
        {
            std::lock_guard<std::mutex> lock(g_state->engineMutex);
            cfgCopy = g_state->cfg;
        }
        g_state->toolbar.SyncConfigAndTheme(cfgCopy, g_state->candidateWindow.Theme());
        return 0;
    }
    if (msg == WM_DESTROY) {
        if (g_state != nullptr) {
            HideContextMenu(*g_state);
        }
        KillTimer(hwnd, kTimerContextMenuDismissId);
        KillTimer(hwnd, kTimerToolbarFgId);
        KillTimer(hwnd, kTimerMaintenanceId);
        KillTimer(hwnd, kTimerHoldShowId);
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}

bool ReadServerPipeFrame(HANDLE hPipe,
                         std::string& outPayload,
                         bool isFirstFrame,
                         const std::atomic<bool>& shuttingDown)
{
    uint32_t len = 0;
    if (isFirstFrame) {
        if (!taishen::ipc::ReadPipeExactTimed(hPipe, &len, 4, kFirstFrameTimeoutMs)) {
            return false;
        }
    } else {
        HANDLE hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (hEvent == nullptr) {
            return false;
        }
        OVERLAPPED ov{};
        ov.hEvent = hEvent;
        DWORD got = 0;
        bool ok = false;
        const BOOL issued = ReadFile(hPipe, &len, 4, nullptr, &ov);
        if (issued != FALSE) {
            got = static_cast<DWORD>(ov.InternalHigh);
            ok = (got > 0);
        } else if (GetLastError() == ERROR_IO_PENDING) {
            while (true) {
                const DWORD wait = WaitForSingleObject(hEvent, 500);
                if (wait == WAIT_OBJECT_0) {
                    ok = GetOverlappedResult(hPipe, &ov, &got, FALSE) && (got > 0);
                    break;
                }
                if (wait != WAIT_TIMEOUT || shuttingDown.load()) {
                    if (CancelIoEx(hPipe, &ov) || GetLastError() == ERROR_NOT_FOUND) {
                        DWORD dummy = 0;
                        GetOverlappedResult(hPipe, &ov, &dummy, TRUE);
                    }
                    ok = false;
                    break;
                }
            }
        }
        CloseHandle(hEvent);
        if (!ok) {
            return false;
        }
        if (got < 4) {
            BYTE* dst = reinterpret_cast<BYTE*>(&len) + got;
            if (!taishen::ipc::ReadPipeExactTimed(hPipe, dst, 4 - got, kMidFrameTimeoutMs)) {
                return false;
            }
        }
    }
    if (len == 0 || len > taishen::ipc::kMaxFrameBytes) {
        return false;
    }
    outPayload.resize(len);
    return taishen::ipc::ReadPipeExactTimed(hPipe, &outPayload[0], len, kMidFrameTimeoutMs);
}

void HandleClientConnection(HANDLE hPipe, ServerState* st)
{
    struct ConnGuard {
        std::atomic<int>& counter;
        explicit ConnGuard(std::atomic<int>& c) : counter(c) {}
        ~ConnGuard() { counter.fetch_sub(1); }
    } connGuard(st->activeConnections);

    ULONG clientPid = 0;
    if (!GetNamedPipeClientProcessId(hPipe, &clientPid) || clientPid == 0) {
        taishen::ForceLog("taishen_server: GetNamedPipeClientProcessId failed err=" +
                          std::to_string(GetLastError()));
        CloseHandle(hPipe);
        return;
    }

    std::string payload;
    uint64_t connLastSid = 0;
    uint32_t connLastTid = 0;
    uint32_t connVersion = 0;
    bool isFirstFrame = true;

    while (!st->shuttingDown.load()) {
        if (!ReadServerPipeFrame(hPipe, payload, isFirstFrame, st->shuttingDown)) {
            break;
        }
        isFirstFrame = false;

        uint32_t ver = 0;
        std::string op;
        if (!taishen::ipc::PeekEnvelope(payload, ver, op)) {
            taishen::ForceLog("taishen_server: malformed IPC envelope clientPid=" +
                              std::to_string(clientPid));
            break;
        }
        if (!taishen::ipc::IsSupportedIpcVersion(ver) ||
            (connVersion != 0 && ver != connVersion)) {
            taishen::ForceLog("taishen_server: protocol version mismatch got=" +
                              std::to_string(ver) + " expected=" +
                              std::to_string(connVersion != 0 ? connVersion
                                                              : taishen::ipc::kRenderIpcVersion) +
                              " op=" + op + " clientPid=" + std::to_string(clientPid));
            taishen::ipc::WritePipeFrameTimed(
                hPipe, taishen::ipc::EncodeVersionErrorReply(ver), kServerWriteTimeoutMs);
            break;
        }
        if (connVersion == 0) {
            connVersion = ver;
            if (connVersion < taishen::ipc::kRenderIpcVersion) {
                LogRateLimited(
                    st->lastCompatClientLogTick,
                    "taishen_server: accepted legacy IPC client v" +
                        std::to_string(connVersion) + " (server v" +
                        std::to_string(taishen::ipc::kRenderIpcVersion) +
                        ") clientPid=" + std::to_string(clientPid));
            }
        }

        if (op == "ping") {
            taishen::ipc::RenderCommand pingCmd;
            if (!taishen::ipc::DecodeCommand(payload, pingCmd)) {
                taishen::ForceLog("taishen_server: invalid ping payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (pingCmd.hostPid != 0 && pingCmd.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on ping claimed=" +
                                  std::to_string(pingCmd.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            char buildBuf[128] = {0};
            engine_build_id(buildBuf, static_cast<int>(sizeof(buildBuf)));
            const std::string reply = taishen::ipc::EncodePongReply(
                engine_dict_ready() == 1,
                engine_dict_entry_count(),
                buildBuf[0] != '\0' ? std::string(buildBuf) : std::string("unknown"),
                IsCurrentProcessUiAccess(),
                st->windowBand.load(),
                st->curTraditional.load(),
                st->curShuangpin.load(),
                connVersion,
                st->curAsciiPunct.load(),
                st->curToolbarEnabled.load());
            if (!taishen::ipc::WritePipeFrameTimed(hPipe, reply, kServerWriteTimeoutMs)) {
                break;
            }
            continue;
        }

        if (op == "key_input") {
            taishen::ipc::KeyInputRequest req;
            if (!taishen::ipc::DecodeKeyInput(payload, req)) {
                taishen::ForceLog("taishen_server: invalid key_input payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (req.hostPid == 0 || req.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on key_input claimed=" +
                                  std::to_string(req.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            connLastSid = req.sessionId;
            taishen::ipc::CandidateListResponse resp;
            if (engine_dict_ready() != 1) {
                LogRateLimited(
                    st->lastDictNotReadyLogTick,
                    "taishen_server: key_input passthrough (dict not ready, 未就绪放行, status=" +
                        std::to_string(engine_dict_load_status()) + ")");
                resp.seq = req.seq;
                resp.sessionId = req.sessionId;
                resp.eaten = false;
            } else {
                std::lock_guard<std::mutex> lock(st->engineMutex);
                ProcessServerKeyInputLocked(*st, req, resp);
            }
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeCandidateList(resp, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (st->msgHwnd != nullptr) {
                PostMessageW(st->msgHwnd, WM_APP_HOST_KEY_ACTIVITY,
                             static_cast<WPARAM>(req.hostPid),
                             req.asciiMode ? 1 : 0);
            }
            continue;
        }

        if (op == "commit") {
            taishen::ipc::CommitRequest commitReq;
            if (!taishen::ipc::DecodeCommit(payload, commitReq)) {
                taishen::ForceLog("taishen_server: invalid commit payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (commitReq.hostPid == 0 || commitReq.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on commit claimed=" +
                                  std::to_string(commitReq.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            connLastSid = commitReq.sessionId;
            HandleServerCommit(*st, commitReq);
            continue;
        }

        if (op == "open_settings") {
            taishen::ipc::RenderCommand openCmd;
            if (!taishen::ipc::DecodeCommand(payload, openCmd)) {
                taishen::ForceLog("taishen_server: invalid open_settings payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (openCmd.hostPid != 0 && openCmd.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on open_settings claimed=" +
                                  std::to_string(openCmd.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            const bool allowSpawn = !st->shuttingDown.load();
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeAckReply(allowSpawn, false, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (allowSpawn) {
                const std::wstring cfgDir = st->configDir;
                const int tab = openCmd.tabIndex;
                std::thread([cfgDir, tab]() {
                    try {
                        taishen::ShowSettingsDialog(nullptr, cfgDir, tab);
                    } catch (const std::exception& e) {
                        taishen::ForceLog(std::string("taishen_server settings dialog crashed: ") +
                                          e.what());
                    } catch (...) {
                        taishen::ForceLog("taishen_server settings dialog crashed: unknown exception");
                    }
                }).detach();
            }
            continue;
        }

        if (op == "toggle_voice") {
            taishen::ipc::RenderCommand voiceCmd;
            if (!taishen::ipc::DecodeCommand(payload, voiceCmd)) {
                taishen::ForceLog("taishen_server: invalid toggle_voice payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (voiceCmd.hostPid != 0 && voiceCmd.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on toggle_voice claimed=" +
                                  std::to_string(voiceCmd.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            auto& vm = taishen::VoiceManager::Instance();
            const bool targetListening = !vm.IsListening();
            const bool allowRun = !st->shuttingDown.load();
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe,
                    taishen::ipc::EncodeAckReply(allowRun, allowRun ? targetListening : false,
                                                 connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (allowRun) {
                std::thread([targetListening]() {
                    try {
                        auto& inst = taishen::VoiceManager::Instance();
                        if (!targetListening) {
                            inst.Stop();
                        } else {
                            const std::wstring err = inst.Start();
                            if (!err.empty()) {
                                taishen::ForceLog("taishen_server VoiceManager start failed: " +
                                                  taishen::WideToUtf8(err));
                                MessageBoxW(nullptr, err.c_str(), L"泰深输入法 - 语音输入",
                                            MB_OK | MB_ICONINFORMATION | MB_TOPMOST);
                            }
                        }
                    } catch (const std::exception& e) {
                        taishen::ForceLog(std::string("taishen_server VoiceManager crashed: ") +
                                          e.what());
                    } catch (...) {
                        taishen::ForceLog("taishen_server VoiceManager crashed: unknown exception");
                    }
                }).detach();
            }
            continue;
        }

        if (op == "focus_state") {
            auto fm = std::make_unique<taishen::ipc::FocusStateMessage>();
            if (!taishen::ipc::DecodeFocusState(payload, *fm)) {
                taishen::ForceLog("taishen_server: invalid focus_state payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (fm->hostPid != 0 && fm->hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on focus_state claimed=" +
                                  std::to_string(fm->hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            fm->hostPid = static_cast<uint32_t>(clientPid);
            if (fm->threadId != 0) {
                connLastTid = fm->active ? fm->threadId : 0;
            }
            if (st->msgHwnd != nullptr &&
                PostMessageW(st->msgHwnd, WM_APP_FOCUS_STATE, 0,
                             reinterpret_cast<LPARAM>(fm.get()))) {
                fm.release();
            }
            continue;
        }

        if (op == "show_langbar_menu") {
            auto req = std::make_unique<taishen::ipc::LangBarMenuRequest>();
            if (!taishen::ipc::DecodeShowLangBarMenu(payload, *req)) {
                taishen::ForceLog("taishen_server: invalid show_langbar_menu payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (req->hostPid != 0 && req->hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on show_langbar_menu claimed=" +
                                  std::to_string(req->hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            req->hostPid = static_cast<uint32_t>(clientPid);
            if (req->threadId != 0) {
                connLastTid = req->threadId;
            }
            const bool allowShow = !st->shuttingDown.load() && st->msgHwnd != nullptr;
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeAckReply(allowShow, false, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (allowShow &&
                PostMessageW(st->msgHwnd, WM_APP_SHOW_LANGBAR_MENU, 0,
                             reinterpret_cast<LPARAM>(req.get()))) {
                req.release();
            }
            continue;
        }

        if (op == "reconvert") {
            if (!taishen::HandleServerReconvert(hPipe, payload, clientPid, connVersion, kServerWriteTimeoutMs)) break;
            continue;
        }

        auto cmd = std::make_unique<taishen::ipc::RenderCommand>();
        if (!taishen::ipc::DecodeCommand(payload, *cmd)) {
            taishen::ForceLog("taishen_server: invalid render command clientPid=" +
                              std::to_string(clientPid));
            break;
        }
        if (cmd->op == taishen::ipc::RenderOp::Show) {
            if (cmd->hostPid == 0 || cmd->hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on show claimed=" +
                                  std::to_string(cmd->hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
        } else if (cmd->op == taishen::ipc::RenderOp::Move ||
                   cmd->op == taishen::ipc::RenderOp::Hide) {
            cmd->hostPid = static_cast<uint32_t>(clientPid);
        }
        if (cmd->sessionId != 0) {
            connLastSid = cmd->sessionId;
        }
        if (st->msgHwnd != nullptr) {
            if (!PostMessageW(st->msgHwnd, WM_APP_RENDER_CMD, 0,
                              reinterpret_cast<LPARAM>(cmd.get()))) {
                continue;
            }
            cmd.release();
        }
    }

    if (connLastSid != 0) {
        {
            std::lock_guard<std::mutex> lock(st->engineMutex);
            if (st->activeInputSessionId == connLastSid) {
                engine_reset();
                st->activeInputSessionId = 0;
            }
        }
        PostHideForSession(st, connLastSid, static_cast<uint32_t>(clientPid));
    }
    if (connLastTid != 0 && st->msgHwnd != nullptr) {
        PostMessageW(st->msgHwnd, WM_APP_HOST_DISCONNECT, static_cast<WPARAM>(connLastTid), 0);
    }

    CloseHandle(hPipe);
}

HANDLE CreateAppContainerPipeInstance(const std::wstring& sddl)
{
    PSECURITY_DESCRIPTOR pSd = nullptr;
    SECURITY_ATTRIBUTES sa{};
    sa.nLength = sizeof(sa);
    sa.bInheritHandle = FALSE;

    if (ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.c_str(), SDDL_REVISION_1, &pSd, nullptr)) {
        sa.lpSecurityDescriptor = pSd;
    } else {
        taishen::ForceLog("taishen_server: ConvertStringSD failed err=" +
                          std::to_string(GetLastError()));
    }

    HANDLE hPipe = CreateNamedPipeW(
        taishen::ipc::kRenderPipeName,
        PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
        static_cast<DWORD>(kMaxPipeConnections),
        taishen::ipc::kMaxFrameBytes,
        taishen::ipc::kMaxFrameBytes,
        0,
        pSd != nullptr ? &sa : nullptr);

    if (pSd != nullptr) {
        LocalFree(pSd);
    }
    return hPipe;
}

void PipeAcceptorLoop(ServerState* st)
{
    const std::wstring pipeSddl = BuildUserRestrictedSddl(true);
    while (!st->shuttingDown.load()) {
        if (st->activeConnections.load() >= kMaxPipeConnections) {
            LogRateLimited(st->lastConnLimitLogTick,
                           "taishen_server: connection limit reached (" +
                               std::to_string(kMaxPipeConnections) + ")");
            Sleep(50);
            continue;
        }

        HANDLE hPipe = CreateAppContainerPipeInstance(pipeSddl);
        if (hPipe == INVALID_HANDLE_VALUE) {
            taishen::ForceLog("taishen_server: CreateNamedPipe failed err=" +
                              std::to_string(GetLastError()));
            Sleep(500);
            continue;
        }

        HANDLE hConnEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (hConnEvent == nullptr) {
            CloseHandle(hPipe);
            Sleep(100);
            continue;
        }
        OVERLAPPED ov{};
        ov.hEvent = hConnEvent;
        bool connected = false;
        if (ConnectNamedPipe(hPipe, &ov)) {
            connected = true;
        } else {
            const DWORD err = GetLastError();
            if (err == ERROR_PIPE_CONNECTED) {
                connected = true;
            } else if (err == ERROR_IO_PENDING) {
                while (!st->shuttingDown.load()) {
                    const DWORD wait = WaitForSingleObject(hConnEvent, 500);
                    if (wait == WAIT_OBJECT_0) {
                        DWORD dummy = 0;
                        connected = GetOverlappedResult(hPipe, &ov, &dummy, FALSE) != FALSE;
                        break;
                    }
                    if (wait != WAIT_TIMEOUT) {
                        break;
                    }
                }
                if (!connected) {
                    if (CancelIoEx(hPipe, &ov) || GetLastError() == ERROR_NOT_FOUND) {
                        DWORD dummy = 0;
                        GetOverlappedResult(hPipe, &ov, &dummy, TRUE);
                    }
                }
            }
        }
        CloseHandle(hConnEvent);

        if (!connected || st->shuttingDown.load()) {
            CloseHandle(hPipe);
            continue;
        }

        if (st->activeConnections.load() >= kMaxPipeConnections) {
            LogRateLimited(st->lastConnLimitLogTick,
                           "taishen_server: rejecting pipe connection over limit=" +
                               std::to_string(kMaxPipeConnections));
            CloseHandle(hPipe);
            continue;
        }

        st->activeConnections.fetch_add(1);
        try {
            std::thread(HandleClientConnection, hPipe, st).detach();
        } catch (const std::exception& e) {
            st->activeConnections.fetch_sub(1);
            taishen::ForceLog(std::string("taishen_server: std::thread failed: ") + e.what());
            CloseHandle(hPipe);
        } catch (...) {
            st->activeConnections.fetch_sub(1);
            taishen::ForceLog("taishen_server: std::thread failed (unknown exception)");
            CloseHandle(hPipe);
        }
    }
}

} // namespace

int WINAPI wWinMain(HINSTANCE hInstance, HINSTANCE, PWSTR lpCmdLine, int)
{
    g_hModule = hInstance;
    // Per-Monitor V2 DPI 感知，确保与宿主上报的物理像素光标坐标单位一致
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

    // 审计 P1-2：崩溃必须可归因（否则容器内表现为「候选窗突然消失」且无日志）
    SetUnhandledExceptionFilter(ServerCrashFilter);

    // S1-8 受控自测门控：仅在明确携带 --test-crash 与 TAISHEN_ALLOW_TEST_CRASH=1 时触发异常校验 Minidump
    if (lpCmdLine != nullptr && wcsstr(lpCmdLine, L"--test-crash") != nullptr) {
        wchar_t allow[8] = {0};
        if (GetEnvironmentVariableW(L"TAISHEN_ALLOW_TEST_CRASH", allow, 8) == 1 &&
            allow[0] == L'1') {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
            volatile int* crashPtr = nullptr;
            *crashPtr = 0x545348;
        }
    }

    // F3：安装目录的普通 server 启动前主动让位给 %ProgramFiles%\TaishenIME\taishen_server.exe（uiAccess 版）
    if (TryDeferToProgramFilesServer()) {
        return 0;
    }

    // 单实例保护（仅授权当前用户 SID 与 SY/BA，确保普通中完整性宿主可 OpenMutexW(SYNCHRONIZE)）
    PSECURITY_DESCRIPTOR pMutexSd = nullptr;
    SECURITY_ATTRIBUTES mutexSa{};
    mutexSa.nLength = sizeof(mutexSa);
    mutexSa.bInheritHandle = FALSE;
    const std::wstring mutexSddl = BuildUserRestrictedSddl(false);
    if (ConvertStringSecurityDescriptorToSecurityDescriptorW(
            mutexSddl.c_str(), SDDL_REVISION_1, &pMutexSd, nullptr)) {
        mutexSa.lpSecurityDescriptor = pMutexSd;
    }
    HANDLE hMutex = CreateMutexW(
        pMutexSd != nullptr ? &mutexSa : nullptr, TRUE, taishen::ipc::kServerMutexName);
    if (pMutexSd != nullptr) {
        LocalFree(pMutexSd);
    }
    if (hMutex == nullptr) {
        return 1;
    }
    if (GetLastError() == ERROR_ALREADY_EXISTS) {
        taishen::ForceLog("taishen_server: single-instance mutex already held (uiAccess=" +
                          std::string(IsCurrentProcessUiAccess() ? "1" : "0") + " exe=" +
                          taishen::WideToUtf8(GetCurrentExePath()) + "), exiting");
        CloseHandle(hMutex);
        return 0;
    }

    ServerState state;
    state.exeDir = GetExeDirectory();
    state.dictDir = ResolveServerDictDir(state.exeDir);
    state.configDir = ResolveServerConfigDir(state.exeDir, state.dictDir);
    InitConfigWatch(state);
    g_state = &state;
    taishen::SetConfigChangedHook([]() {
        if (g_state != nullptr && g_state->msgHwnd != nullptr) {
            auto cmd = std::make_unique<taishen::ipc::RenderCommand>();
            cmd->op = taishen::ipc::RenderOp::ReloadConfig;
            if (PostMessageW(g_state->msgHwnd, WM_APP_RENDER_CMD, 0,
                             reinterpret_cast<LPARAM>(cmd.get()))) {
                cmd.release();
            }
        }
    });

    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = ServerMsgWndProc;
    wc.hInstance = hInstance;
    wc.lpszClassName = kServerMsgClass;
    RegisterClassExW(&wc);

    state.msgHwnd = CreateWindowExW(0, kServerMsgClass, L"", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, hInstance, nullptr);
    if (state.msgHwnd == nullptr) {
        CloseHandle(hMutex);
        return 1;
    }

    state.toolbar.Init(taishen::ServerToolbarCallbacks{
        [&state]() -> taishen::ImeConfig {
            std::lock_guard<std::mutex> lock(state.engineMutex);
            return state.cfg;
        },
        [&state](const taishen::ImeConfig& newCfg) {
            taishen::SaveConfig(state.configDir, newCfg);
            InitConfigWatch(state);
            ApplyServerUiConfig(state, newCfg);
            {
                std::lock_guard<std::mutex> lock(state.engineMutex);
                state.cfg = newCfg;
                state.curAsciiPunct.store(newCfg.ascii_punct);
                state.curToolbarEnabled.store(newCfg.toolbar_enabled);
                if (state.engineReady.load() || engine_get_ascii_mode() >= 0) {
                    ApplyServerEngineConfig(state, newCfg);
                } else {
                    state.curTraditional.store(newCfg.traditional_enabled);
                    state.curShuangpin.store(newCfg.shuangpin_mode);
                }
            }
        },
        [&state](int tabIndex) {
            const std::wstring cfgDir = state.configDir;
            std::thread([cfgDir, tabIndex]() {
                try {
                    taishen::ShowSettingsDialog(nullptr, cfgDir, tabIndex);
                } catch (const std::exception& e) {
                    taishen::ForceLog(std::string("taishen_server settings dialog crashed: ") +
                                      e.what());
                } catch (...) {
                    taishen::ForceLog("taishen_server settings dialog crashed: unknown exception");
                }
            }).detach();
        },
        []() {
            auto& vm = taishen::VoiceManager::Instance();
            const bool targetListening = !vm.IsListening();
            std::thread([targetListening]() {
                try {
                    auto& inst = taishen::VoiceManager::Instance();
                    if (!targetListening) {
                        inst.Stop();
                    } else {
                        const std::wstring err = inst.Start();
                        if (!err.empty()) {
                            taishen::ForceLog("taishen_server VoiceManager start failed: " +
                                              taishen::WideToUtf8(err));
                            MessageBoxW(nullptr, err.c_str(), L"泰深输入法 - 语音输入",
                                        MB_OK | MB_ICONINFORMATION | MB_TOPMOST);
                        }
                    }
                } catch (const std::exception& e) {
                    taishen::ForceLog(std::string("taishen_server VoiceManager crashed: ") +
                                      e.what());
                } catch (...) {
                    taishen::ForceLog("taishen_server VoiceManager crashed: unknown exception");
                }
            }).detach();
        },
        [&state](POINT anchorPt,
                 const std::vector<taishen::CandidateMenuItem>& items,
                 taishen::CCandidateContextMenu::ActionCallback onAction) {
            HideContextMenu(state);
            SyncContextMenuStyle(state);
            auto wrapped = [&state, cb = std::move(onAction)](uint32_t cmd) {
                HideContextMenu(state);
                if (cb) {
                    cb(cmd);
                }
            };
            if (!state.contextMenu.ShowAt(anchorPt, items, std::move(wrapped))) {
                return;
            }
            state.rightClickMenuOpen = true;
            state.activeMenuKind = ServerState::ActiveMenuKind::LangBar;
            StartContextMenuDismissWatch(state);
        },
    });

    ApplyServerConfigAll(state);
    // 预建隐藏候选窗，启动即观测实际 WindowBand（供 F3 Pong 与 F6 启动日志共用）
    if (state.candidateWindow.Initialize()) {
        state.windowBand.store(static_cast<uint32_t>(state.candidateWindow.WindowBand()));
    }
    // P1-4：进程外候选窗绑定鼠标点击选词、右键提降权菜单与滚轮翻页
    state.candidateWindow.SetClickCallback([&state](int index) {
        if (state.rightClickMenuOpen) {
            HideContextMenu(state);
            return;
        }
        if (state.suppressCandidateClickUntilTick != 0) {
            const ULONGLONG now = GetTickCount64();
            const bool suppressed = (now <= state.suppressCandidateClickUntilTick);
            state.suppressCandidateClickUntilTick = 0;
            if (suppressed) {
                return;
            }
        }
        if (index >= 0 && index < 9) SendVirtualKey(static_cast<WORD>('1' + index));
    });
    state.candidateWindow.SetRightClickCallback([&state](int index) {
        HandleCandidateRightClick(state, index);
    });
    state.candidateWindow.SetPageCallback([&state](int delta) {
        if (state.rightClickMenuOpen) {
            HideContextMenu(state);
        }
        SendVirtualKey(delta < 0 ? VK_NEXT : VK_PRIOR);
    });
    state.lastObservedFgHwnd = GetForegroundWindow();
    SetTimer(state.msgHwnd, kTimerToolbarFgId, kTimerToolbarFgMs, nullptr);
    SetTimer(state.msgHwnd, kTimerMaintenanceId, kTimerMaintenanceMs, nullptr);

    taishen::ForceLog("taishen_server: started v" + std::to_string(taishen::ipc::kRenderIpcVersion) +
                      " uiAccess=" + (IsCurrentProcessUiAccess() ? "1" : "0") + " band=" +
                      std::to_string(state.windowBand.load()) + " token=" + GetTokenIntegrityLabel() +
                      " dictDir=" + taishen::WideToUtf8(state.dictDir));

    std::thread acceptor(PipeAcceptorLoop, &state);
    acceptor.detach();

    std::thread engineInit(InitServerEngineWorker, &state);
    engineInit.detach();

    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    state.shuttingDown.store(true);
    HideContextMenu(state);
    state.toolbar.Shutdown();
    taishen::VoiceManager::Instance().Stop();
    state.candidateWindow.Hide();
    {
        std::lock_guard<std::mutex> lock(state.engineMutex);
        engine_flush_user_writes(1);
        engine_destroy();
    }
    g_state = nullptr;
    CloseHandle(hMutex);
    return 0;
}
