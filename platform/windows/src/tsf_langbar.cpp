/// Windows TSF IME — 语言栏图标挂载、ILangBarHost 回调与模式切换
///
/// 对应 DEV-TRACKER: V4.1–V4.2

#include "tsf_text_service.h"

#include <mutex>
#include <new>

#include "app_container.h"
#include "app_state.h"
#include "debug_log.h"

namespace {

constexpr wchar_t kTsfNotifyWndClass[] = L"TaishenTsfHostNotifyWindow";
// 延迟刷新语言栏：不能在 ITfCompartmentEventSink::OnChange 回调里同步调用 TSF 接口
// （OnUpdate / RemoveItem / SetValue 会重入 TSF 回调链，ctfmon 会空转占满 CPU 并卡死切换）。
constexpr UINT kMsgRefreshLangBarItem = WM_APP + 42;
// 延迟同步 Compartment：与语言栏刷新同理，不能在 OnChange（TSF 回调链）内写 SetValue，
// 但切换输入法时没有按键/焦点回调可落地 pending，改由消息循环在回调链之外执行。
constexpr UINT kMsgSyncCompartments = WM_APP + 43;

} // namespace

// ---------------------------------------------------------------------------
// 语言栏按钮挂载与刷新
// ---------------------------------------------------------------------------

void CTextService::AttachLangBarItem()
{
    if (m_pThreadMgr == nullptr) {
        return;
    }
    if (m_brandAttached && m_modeAttached) {
        return;
    }
    if (m_pLangBarItem == nullptr) {
        m_pLangBarItem = new (std::nothrow) CLangBarItemButton(
            this, CLangBarItemButton::Kind::Brand);
    }
    if (m_pModeItem == nullptr) {
        m_pModeItem = new (std::nothrow) CLangBarItemButton(
            this, CLangBarItemButton::Kind::Mode);
    }
    if (m_pLangBarItem == nullptr || m_pModeItem == nullptr) {
        taishen::DebugLog("AttachLangBarItem: alloc failed");
        return;
    }
    if (m_langBarMgr == nullptr) {
        ITfLangBarItemMgr* pItemMgr = nullptr;
        HRESULT hr = m_pThreadMgr->QueryInterface(
            IID_ITfLangBarItemMgr, reinterpret_cast<void**>(&pItemMgr));
        if ((FAILED(hr) || pItemMgr == nullptr) && !IsComlessMode()) {
            hr = CoCreateInstance(CLSID_TF_LangBarItemMgr, nullptr,
                                  CLSCTX_INPROC_SERVER, IID_ITfLangBarItemMgr,
                                  reinterpret_cast<void**>(&pItemMgr));
            taishen::DebugLogHr("AttachLangBarItem: CoCreate(CLSID_TF_LangBarItemMgr)", hr);
        }
        if (FAILED(hr) || pItemMgr == nullptr) {
            taishen::DebugLogHr("AttachLangBarItem: QI(ITfLangBarItemMgr)", hr);
            return;
        }
        m_langBarMgr = pItemMgr;
    }
    if (!m_brandAttached) {
        const HRESULT hrBrand = m_langBarMgr->AddItem(m_pLangBarItem);
        m_brandAttached = SUCCEEDED(hrBrand);
        taishen::DebugLogHr("AttachLangBarItem: AddItem(brand)", hrBrand);
    }
    if (!m_modeAttached) {
        const HRESULT hrMode = m_langBarMgr->AddItem(m_pModeItem);
        m_modeAttached = SUCCEEDED(hrMode);
        taishen::DebugLogHr("AttachLangBarItem: AddItem(mode)", hrMode);
    }
}

void CTextService::DetachLangBarItem()
{
    if (m_langBarMgr != nullptr) {
        if (m_brandAttached && m_pLangBarItem != nullptr) {
            m_langBarMgr->RemoveItem(m_pLangBarItem);
        }
        if (m_modeAttached && m_pModeItem != nullptr) {
            m_langBarMgr->RemoveItem(m_pModeItem);
        }
        m_langBarMgr->Release();
        m_langBarMgr = nullptr;
    }
    m_brandAttached = false;
    m_modeAttached = false;
    if (m_pLangBarItem != nullptr) {
        m_pLangBarItem->Release();
        m_pLangBarItem = nullptr;
    }
    if (m_pModeItem != nullptr) {
        m_pModeItem->Release();
        m_pModeItem = nullptr;
    }
}

void CTextService::RefreshLangBarItem()
{
    if (m_pThreadMgr == nullptr) {
        return;
    }
    bool notified = false;
    if (m_pModeItem != nullptr) {
        notified = m_pModeItem->NotifyUpdate() || notified;
    }
    if (m_pLangBarItem != nullptr) {
        notified = m_pLangBarItem->NotifyUpdate() || notified;
    }
    if (notified) {
        NotifyServerFocusState(true, IsThreadHoldingFocus(), false);
        return;
    }
    if (!m_brandAttached || !m_modeAttached) {
        AttachLangBarItem();
        NotifyServerFocusState(true, IsThreadHoldingFocus(), false);
        return;
    }
    if (m_langBarMgr != nullptr) {
        if (m_modeAttached && m_pModeItem != nullptr) {
            m_langBarMgr->RemoveItem(m_pModeItem);
            m_modeAttached = SUCCEEDED(m_langBarMgr->AddItem(m_pModeItem));
        }
        if (m_brandAttached && m_pLangBarItem != nullptr) {
            m_langBarMgr->RemoveItem(m_pLangBarItem);
            m_brandAttached = SUCCEEDED(m_langBarMgr->AddItem(m_pLangBarItem));
        }
    }
    NotifyServerFocusState(true, IsThreadHoldingFocus(), false);
}

// ---------------------------------------------------------------------------
// ILangBarHost — 语言栏按钮回调与模式切换
// ---------------------------------------------------------------------------

void CTextService::OnLangBarToggleAscii()
{
    ToggleAsciiMode();
}

bool CTextService::IsAsciiMode() const
{
    return IsEffectiveAsciiMode();
}

bool CTextService::IsTraditionalMode() const
{
    return m_editState.IsTraditional();
}

bool CTextService::IsShuangpinMode() const
{
    return m_appCfg.shuangpin_mode;
}

bool CTextService::IsAsciiPunctMode() const
{
    return m_editState.IsAsciiPunct();
}

bool CTextService::IsToolbarEnabled() const
{
    return m_appCfg.toolbar_enabled;
}

void CTextService::OnLangBarNeedRefresh()
{
    RefreshLangBarItem();
}

void CTextService::OnLangBarToggleTraditional()
{
    ToggleTraditional();
    RefreshLangBarItem();
}

void CTextService::OnLangBarToggleShuangpin()
{
    ToggleShuangpin();
    RefreshLangBarItem();
}

void CTextService::OnLangBarToggleAsciiPunct()
{
    const bool next = !m_editState.IsAsciiPunct();
    m_editState.SetAsciiPunct(next);
    m_appCfg.ascii_punct = next;
    SyncCompartmentsFromState("LangBarPunct");
    if (!taishen::IsAppContainerProcess()) {
        const std::wstring dllDir = TaishenTsfGetDllDir();
        if (!dllDir.empty()) {
            taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
            cfg.ascii_punct = next;
            taishen::SaveConfig(dllDir, cfg);
            if (m_renderClient.SendReloadConfig()) {
                m_renderClient.RefreshClassifyGraph(50);
            }
        }
    }
    taishen::DebugLog("LangBar: ascii_punct -> " + std::to_string(next ? 1 : 0));
}

void CTextService::OnLangBarToggleToolbar()
{
    const bool next = !m_appCfg.toolbar_enabled;
    m_appCfg.toolbar_enabled = next;
    if (!taishen::IsAppContainerProcess()) {
        const std::wstring dllDir = TaishenTsfGetDllDir();
        if (!dllDir.empty()) {
            taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
            cfg.toolbar_enabled = next;
            taishen::SaveConfig(dllDir, cfg);
            m_renderClient.SendReloadConfig();
        }
    }
    NotifyServerFocusState(true, IsThreadHoldingFocus(), true);
    taishen::DebugLog("LangBar: toolbar -> " + std::to_string(next ? 1 : 0));
}

void CTextService::OpenSettingsWindow(int tabIndex)
{
    // V3.1：本地设置窗口已移至 taishen_server.exe；不可达时尝试拉起 server 并短等重试
    if (taishen::IsAppContainerProcess() || IsSecureMode() || IsUiElementOnlyMode()) {
        taishen::ForceLog("OpenSettingsWindow: skipped in AppContainer/Secure/UIElementOnly");
        return;
    }
    if (m_renderClient.SendOpenSettings(tabIndex, 250)) {
        taishen::DebugLog("OpenSettingsWindow: forwarded to taishen_server tab=" +
                          std::to_string(tabIndex));
        return;
    }
    const std::wstring dllDir = TaishenTsfGetDllDir();
    if (!dllDir.empty()) {
        m_renderClient.EnsureServerRunning(dllDir);
        for (int i = 0; i < 3; ++i) {
            Sleep(80);
            if (m_renderClient.SendOpenSettings(tabIndex, 150)) {
                taishen::DebugLog("OpenSettingsWindow: forwarded after server launch tab=" +
                                  std::to_string(tabIndex));
                return;
            }
        }
    }
    taishen::ForceLog("OpenSettingsWindow: taishen_server unreachable tab=" +
                      std::to_string(tabIndex));
}

void CTextService::OnLangBarOpenSettings(int tabIndex)
{
    OpenSettingsWindow(tabIndex);
}

void CTextService::EnsureNotifyWindow()
{
    if (m_notifyHwnd != nullptr && IsWindow(m_notifyHwnd)) {
        return;
    }
    m_notifyHwnd = nullptr;
    if (IsSecureMode() || IsUiElementOnlyMode()) {
        return;
    }
    static std::once_flag s_once;
    std::call_once(s_once, []() {
        WNDCLASSEXW existing{};
        if (GetClassInfoExW(g_hModule, kTsfNotifyWndClass, &existing)) {
            return;
        }
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = CTextService::NotifyWndProc;
        wc.hInstance = g_hModule;
        wc.lpszClassName = kTsfNotifyWndClass;
        RegisterClassExW(&wc);
    });
    m_notifyHwnd = CreateWindowExW(
        0, kTsfNotifyWndClass, L"", 0, 0, 0, 0, 0,
        HWND_MESSAGE, nullptr, g_hModule, nullptr);
    if (m_notifyHwnd != nullptr) {
        SetWindowLongPtrW(m_notifyHwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this));
    }
}

void CTextService::DestroyNotifyWindow()
{
    if (m_notifyHwnd != nullptr) {
        SetWindowLongPtrW(m_notifyHwnd, GWLP_USERDATA, 0);
        DestroyWindow(m_notifyHwnd);
        m_notifyHwnd = nullptr;
    }
}

uint64_t CTextService::NotifyHwndValue() const
{
    if (m_notifyHwnd == nullptr) {
        return 0;
    }
    return static_cast<uint64_t>(reinterpret_cast<uintptr_t>(m_notifyHwnd) & 0xFFFFFFFFULL);
}

void CTextService::ScheduleRefreshLangBarItem()
{
    if (m_notifyHwnd != nullptr && IsWindow(m_notifyHwnd)) {
        PostMessageW(m_notifyHwnd, kMsgRefreshLangBarItem, 0, 0);
        return;
    }
    EnsureNotifyWindow();
    if (m_notifyHwnd != nullptr && IsWindow(m_notifyHwnd)) {
        PostMessageW(m_notifyHwnd, kMsgRefreshLangBarItem, 0, 0);
    }
}

void CTextService::ScheduleCompartmentSync()
{
    if (m_notifyHwnd != nullptr && IsWindow(m_notifyHwnd)) {
        PostMessageW(m_notifyHwnd, kMsgSyncCompartments, 0, 0);
        return;
    }
    EnsureNotifyWindow();
    if (m_notifyHwnd != nullptr && IsWindow(m_notifyHwnd)) {
        PostMessageW(m_notifyHwnd, kMsgSyncCompartments, 0, 0);
    }
}

LRESULT CALLBACK CTextService::NotifyWndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == kMsgRefreshLangBarItem) {
        auto* self = reinterpret_cast<CTextService*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (self != nullptr && self->m_fActive) {
            self->RefreshLangBarItem();
        }
        return 0;
    }
    if (msg == kMsgSyncCompartments) {
        auto* self = reinterpret_cast<CTextService*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (self != nullptr && self->m_fActive && self->m_pendingCompartmentSync) {
            self->m_pendingCompartmentSync = false;
            self->SyncCompartmentsFromState("OnChangeDeferred");
        }
        return 0;
    }
    if (msg == taishen::ipc::kMsgHostServerCmd) {
        auto* self = reinterpret_cast<CTextService*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (self != nullptr) {
            self->OnServerHostCommand(static_cast<uint32_t>(wp));
        }
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

void CTextService::OnServerHostCommand(uint32_t cmd)
{
    if (!m_fActive) {
        return;
    }
    switch (static_cast<taishen::ipc::HostServerCmd>(cmd)) {
    case taishen::ipc::HostServerCmd::ToggleAscii:
        ToggleAsciiMode();
        break;
    case taishen::ipc::HostServerCmd::SyncConfig:
        if (!taishen::IsAppContainerProcess()) {
            const std::wstring dllDir = TaishenTsfGetDllDir();
            if (!dllDir.empty() && !IsSecureMode()) {
                const taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
                ApplyConfig(cfg, dllDir);
                StartConfigWatch();
                m_renderClient.RefreshClassifyGraph(50);
            }
        } else {
            m_remoteTradOverride = false;
            m_remoteShuangpinOverride = false;
            m_remotePongSynced = false;
            if (m_renderClient.Ping()) {
                SyncRemoteModesFromPong();
            }
            if (IsThreadHoldingFocus()) {
                SyncCompartmentsFromState("ServerSync");
            }
        }
        RefreshLangBarItem();
        break;
    default:
        break;
    }
}

void CTextService::NotifyServerFocusState(bool active, bool focused, bool allowConnect)
{
    if (IsSecureMode() || IsUiElementOnlyMode()) {
        return;
    }
    if (active) {
        EnsureNotifyWindow();
    }
    taishen::ipc::FocusStateMessage msg;
    msg.hostPid = GetCurrentProcessId();
    msg.threadId = GetCurrentThreadId();
    msg.notifyHwnd = active ? NotifyHwndValue() : 0;
    msg.active = active;
    msg.focused = focused;
    msg.asciiMode = IsEffectiveAsciiMode();
    msg.traditional = m_editState.IsTraditional();
    msg.shuangpin = m_appCfg.shuangpin_mode;
    m_renderClient.SendFocusState(msg, allowConnect);
}

bool CTextService::OnLangBarShowQuickMenu(POINT /*pt*/)
{
    if (IsSecureMode() || IsUiElementOnlyMode()) {
        return false;
    }
    EnsureNotifyWindow();
    if (!taishen::IsAppContainerProcess()) {
        ReloadConfigIfChanged();
    }
    taishen::ipc::LangBarMenuRequest req;
    req.hostPid = GetCurrentProcessId();
    req.threadId = GetCurrentThreadId();
    req.notifyHwnd = NotifyHwndValue();
    req.hasAnchor = false;
    req.asciiMode = IsEffectiveAsciiMode();
    req.traditional = m_editState.IsTraditional();
    req.shuangpin = m_appCfg.shuangpin_mode;
    req.asciiPunct = m_editState.IsAsciiPunct();
    req.toolbarEnabled = m_appCfg.toolbar_enabled;

    if (m_renderClient.SendShowLangBarMenu(req, 250)) {
        return true;
    }
    if (!taishen::IsAppContainerProcess()) {
        const std::wstring dllDir = TaishenTsfGetDllDir();
        if (!dllDir.empty()) {
            m_renderClient.EnsureServerRunning(dllDir);
            for (int i = 0; i < 3; ++i) {
                Sleep(80);
                if (m_renderClient.SendShowLangBarMenu(req, 150)) {
                    return true;
                }
            }
        }
    }
    return false;
}

void CTextService::ToggleAsciiMode()
{
    const bool next = !m_editState.IsAscii();
    if (m_editState.HasBuffer() || m_editState.inCompose) {
        if (m_pFocusContext != nullptr && m_composition.IsActive()) {
            RunCompositionOp(m_pFocusContext, CEditSessionComposition::Op::Commit, "");
        }
        SendRemoteResetCommit();
        ClearRemoteState();
    }
    m_editState.SetAscii(next);
    if (IsThreadHoldingFocus()) {
        taishen::AppStateSetAsciiRemote(next);
    }
    SyncCompartmentsFromState("LangBarAscii");
    RefreshLangBarItem();
    HideCandidateUi();
}

void CTextService::ToggleTraditional()
{
    const bool isContainer = taishen::IsAppContainerProcess();
    SyncRemoteModesFromPong();
    const bool next = !m_editState.IsTraditional();
    m_editState.SetTraditional(next);
    m_appCfg.traditional_enabled = next;
    m_remoteTradOverride = true;
    if (!isContainer) {
        const std::wstring dllDir = TaishenTsfGetDllDir();
        taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
        cfg.traditional_enabled = next;
        taishen::SaveConfig(dllDir, cfg);
        if (m_renderClient.SendReloadConfig()) {
            m_renderClient.RefreshClassifyGraph(50);
        }
    }
    taishen::DebugLog("ToggleTraditional(remote) -> " + std::to_string(next ? 1 : 0));
}

void CTextService::ToggleShuangpin()
{
    const bool isContainer = taishen::IsAppContainerProcess();
    SyncRemoteModesFromPong();
    const bool next = !m_appCfg.shuangpin_mode;
    m_appCfg.shuangpin_mode = next;
    m_remoteShuangpinOverride = true;
    SendRemoteResetCommit();
    ClearRemoteState();
    HideCandidateUi();
    if (!isContainer) {
        const std::wstring dllDir = TaishenTsfGetDllDir();
        taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
        cfg.shuangpin_mode = next;
        taishen::SaveConfig(dllDir, cfg);
        if (m_renderClient.SendReloadConfig()) {
            m_renderClient.RefreshClassifyGraph(50);
        }
    }
    taishen::DebugLog("ToggleShuangpin(remote) -> " + std::to_string(next ? 1 : 0));
}
