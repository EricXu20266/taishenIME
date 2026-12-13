/// 泰深输入法进程外引擎与渲染服务（V4 D2+D3：`taishen_server.exe`）
///
/// 服务进程整体职责（各编译单元的具体分工见下）：
///   1. 以当前用户权限（优先 Program Files uiAccess 版）单实例常驻，绕开 AppContainer 限制；
///   2. 启动时一次性加载全量词库（system_dict.db / mmap 容器）与 %APPDATA% 用户词库；
///   3. 监听命名管道 `\\.\pipe\taishen-ime-render`（DACL 含当前用户 SID + AC + LPAC，SACL 含 LW）；
///   4. 线程模型：
///      - 重叠 IO 管道工作线程持 `engineMutex` 处理 `KeyInput`/`Commit`（连接上限/首帧超时保护）；
///      - 渲染指令（`Show`/`Move`/`Hide`/`ReloadConfig`）PostMessage 到 UI 线程执行；
///      - UI 线程 2s `WM_TIMER` 负责热重载 `config.ini` 与周期落盘用户学习队列。
///
/// 拆分后的编译单元：
///   - server_state.h       共享运行态与内部契约
///   - server_menu.cpp      候选右键菜单
///   - server_runtime.cpp   进程环境 / SID / 崩溃取证
///   - server_keyinput.cpp  按键语义与候选响应
///   - server_pipe.cpp      命名管道与连接生命周期
///   本文件保留：UI 线程消息窗过程、配置应用、引擎初始化、wWinMain。

#include <windows.h>
#include <sddl.h>
#include <shellapi.h>
#include <uiautomationclient.h>

#include <atomic>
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
#include "generated_wire_tags.h"
#include "render_ipc.h"
#include "runtime_bridge.h"
#include "server_state.h"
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

namespace taishen {
namespace server {

namespace {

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

ServerState* g_state = nullptr;

} // namespace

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
    taishen::rt::SetOption(taishen::rt::kOptPhraseEnabled, cfg.phrase_enabled ? 1u : 0u);
    if (!cfg.phrase_path.empty()) {
        std::wstring p = cfg.phrase_path;
        if (p.size() < 2 || p[1] != L':') {
            p = st.dictDir + p;
        }
        const std::string utf8 = taishen::WideToUtf8(p);
        taishen::rt::SetResourcePath(
            taishen::rt::kResPhrase, utf8.empty() ? nullptr : utf8.c_str());
    }
    const auto settings = taishen::rt::GetSettings();
    st.curTraditional.store(settings.traditional);
    st.curShuangpin.store(settings.shuangpin);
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
        ApplyServerEngineConfig(st, cfg);
    }
    RebuildServerClassifyGraph(st, cfg);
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
        const bool initOk = taishen::rt::InitDict(
            dictPathUtf8.empty() ? nullptr : dictPathUtf8.c_str(), false);
        if (!initOk) {
            taishen::ForceLog("taishen_server: runtime InitDict failed");
            return;
        }
        taishen::rt::SetResourcePath(
            taishen::rt::kResUserDict, userDictUtf8.empty() ? nullptr : userDictUtf8.c_str());
        ApplyServerEngineConfig(*st, cfg);

        const std::wstring priorPath = st->dictDir + L"context_prior.db";
        if (FileExistsW(priorPath)) {
            const std::string priorUtf8 = taishen::WideToUtf8(priorPath);
            taishen::rt::SetResourcePath(taishen::rt::kResContextPrior, priorUtf8.c_str());
        }
        const std::wstring bigramPath = st->dictDir + L"bigram.db";
        if (FileExistsW(bigramPath)) {
            const std::string bigramUtf8 = taishen::WideToUtf8(bigramPath);
            taishen::rt::SetResourcePath(taishen::rt::kResBigram, bigramUtf8.c_str());
        }
    }

    // 拆字词表（2.1MB YAML）仅操作 RADICAL 锁，放锁外加载不阻塞首键查询
    const std::wstring radicalPath = st->dictDir + L"radical_pinyin.dict.yaml";
    if (FileExistsW(radicalPath)) {
        const std::string radicalUtf8 = taishen::WideToUtf8(radicalPath);
        taishen::rt::SetResourcePath(taishen::rt::kResRadical, radicalUtf8.c_str());
    }

    auto ds = taishen::rt::QueryDictStatus();
    while (ds.loadStatus == 1 && (GetTickCount64() - t0) < 30000 && !st->shuttingDown.load()) {
        Sleep(10);
        ds = taishen::rt::QueryDictStatus();
    }

    const ULONGLONG elapsed = GetTickCount64() - t0;
    st->engineReady.store(ds.ready);

    taishen::ForceLog(
        "taishen_server: runtime ready=" + std::string(ds.ready ? "1" : "0") +
        " status=" + std::to_string(ds.loadStatus) +
        " entries=" + std::to_string(ds.entryCount) +
        " elapsed=" + std::to_string(elapsed) + "ms" +
        " build=" + (!ds.buildId.empty() ? ds.buildId : std::string("unknown")) +
        " dict=" + (dictPathUtf8.empty() ? std::string("(builtin)") : dictPathUtf8));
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
                // F3：喂服务端权威数字槽位区间（快照驱动）；未设置则回退自算。
                const uint32_t packedSlots = g_state->serverDigitSlotsPacked.load();
                if (packedSlots == 0xFFFFFFFFu) {
                    g_state->candidateWindow.ClearServerDigitSlots();
                } else {
                    g_state->candidateWindow.SetServerDigitSlots(
                        static_cast<size_t>(packedSlots & 0xFFFFu),
                        static_cast<size_t>(packedSlots >> 16));
                }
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
            taishen::rt::FlushUserWrites(false);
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

} // namespace server
} // namespace taishen

int WINAPI wWinMain(HINSTANCE hInstance, HINSTANCE, PWSTR lpCmdLine, int)
{
    using namespace taishen::server; // 仅供本函数使用，避免污染全局命名空间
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

    // 解析隔离测试模式参数（仅当显式传入 --test-pipe 时生效，避免触碰用户真实桌面的常驻服务端）
    struct TestCliOpts {
        bool isolated = false;
        std::wstring pipeName;
        std::wstring configDir;
        uint16_t serverMaxIsa = 1;
        bool noV1Fallback = false;
        bool corruptGraph = false;
        bool noGraph = false;
        DWORD classifyDelayMs = 0;
        bool hasProtocolVersion = false;
        uint32_t protocolVersion = 0;
    } testOpts;
    {
        int argc = 0;
        LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
        if (argv != nullptr) {
            for (int i = 1; i < argc; ++i) {
                const std::wstring arg(argv[i]);
                if (arg == L"--test-pipe" && i + 1 < argc) {
                    testOpts.isolated = true;
                    testOpts.pipeName = argv[++i];
                } else if (arg == L"--test-config-dir" && i + 1 < argc) {
                    testOpts.configDir = argv[++i];
                } else if (arg == L"--test-isa" && i + 1 < argc) {
                    const unsigned long v = wcstoul(argv[++i], nullptr, 10);
                    if (v >= 1 && v <= 65535) {
                        testOpts.serverMaxIsa = static_cast<uint16_t>(v);
                    }
                } else if (arg == L"--test-no-v1-fallback") {
                    testOpts.noV1Fallback = true;
                } else if (arg == L"--test-corrupt-graph") {
                    testOpts.corruptGraph = true;
                } else if (arg == L"--test-no-graph") {
                    testOpts.noGraph = true;
                } else if (arg == L"--test-classify-delay-ms" && i + 1 < argc) {
                    testOpts.classifyDelayMs = static_cast<DWORD>(wcstoul(argv[++i], nullptr, 10));
                } else if (arg == L"--test-protocol-version" && i + 1 < argc) {
                    testOpts.hasProtocolVersion = true;
                    testOpts.protocolVersion = static_cast<uint32_t>(wcstoul(argv[++i], nullptr, 10));
                }
            }
            LocalFree(argv);
        }
    }

    // F3：安装目录的普通 server 启动前主动让位给 %ProgramFiles%\TaishenIME\taishen_server.exe（uiAccess 版）
    if (!testOpts.isolated && TryDeferToProgramFilesServer()) {
        return 0;
    }

    // 单实例保护（仅授权当前用户 SID 与 SY/BA，确保普通中完整性宿主可 OpenMutexW(SYNCHRONIZE)）
    std::wstring mutexName = taishen::ipc::kServerMutexName;
    if (testOpts.isolated) {
        std::wstring sanitized;
        sanitized.reserve(testOpts.pipeName.size());
        for (wchar_t ch : testOpts.pipeName) {
            sanitized.push_back(std::iswalnum(ch) ? ch : L'_');
        }
        mutexName = L"Local\\TaishenIMEServerTest_" + sanitized;
    }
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
        pMutexSd != nullptr ? &mutexSa : nullptr, TRUE, mutexName.c_str());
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
    if (testOpts.isolated) {
        state.testIsolatedMode = true;
        state.pipeName = testOpts.pipeName;
        state.serverMaxIsa = testOpts.serverMaxIsa;
        state.testNoV1Fallback = testOpts.noV1Fallback;
        state.testCorruptGraph = testOpts.corruptGraph;
        state.testNoGraph = testOpts.noGraph;
        state.testClassifyDelayMs = testOpts.classifyDelayMs;
        state.hasTestProtocolVersion = testOpts.hasProtocolVersion;
        state.testProtocolVersion = testOpts.protocolVersion;
    }
    if (testOpts.isolated && !testOpts.configDir.empty()) {
        state.configDir = testOpts.configDir;
        if (state.configDir.back() != L'\\' && state.configDir.back() != L'/') {
            state.configDir.push_back(L'\\');
        }
    } else {
        state.configDir = ResolveServerConfigDir(state.exeDir, state.dictDir);
    }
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
                ApplyServerEngineConfig(state, newCfg);
            }
            RebuildServerClassifyGraph(state, newCfg);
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

    const uint32_t runtimeProto = taishen::rt::QueryProtocolVersion();
    if (runtimeProto != taishen::wire::kProtocolVersion) {
        taishen::ForceLog(
            "taishen_server: ERROR wire protocolVersion mismatch between runtime.lib and C++ "
            "(runtime_proto=" + std::to_string(runtimeProto) +
            " cpp_proto=" + std::to_string(taishen::wire::kProtocolVersion) + ")");
    }
    taishen::ForceLog("taishen_server: started v" + std::to_string(taishen::ipc::kRenderIpcVersion) +
                      " proto=" + std::to_string(runtimeProto) +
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
        taishen::rt::FlushUserWrites(true);
        taishen::rt::Shutdown();
    }
    g_state = nullptr;
    CloseHandle(hMutex);
    return 0;
}

