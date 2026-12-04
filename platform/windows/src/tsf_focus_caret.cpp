/// Windows TSF IME — 焦点跟踪、UIElement 协商、光标定位与候选窗同步
///
/// 覆盖 DEV-TRACKER: V4.2

#include "tsf_text_service.h"

#include <algorithm>
#include <new>

#include "app_container.h"
#include "app_state.h"
#include "debug_log.h"
#include "dpi_util.h"

namespace {

/// 二级光标兜底：取前台线程的 Win32 caret（GetGUIThreadInfo），
/// P1-3：强制校验 gti.hwndCaret 与目标 TSF 上下文的宿主窗口一致（相等或为其子窗口），
/// 防止切窗首键瞬间前台窗口/TSF 上下文错位拿到旧窗体的残留光标坐标。
bool GetCaretRectFromGuiThread(ITfContext* caretCtx, RECT* pRect)
{
    if (caretCtx == nullptr || pRect == nullptr) {
        return false;
    }
    HWND expectedWnd = nullptr;
    ITfContextView* pView = nullptr;
    if (SUCCEEDED(caretCtx->GetActiveView(&pView)) && pView != nullptr) {
        pView->GetWnd(&expectedWnd);
        pView->Release();
    }
    if (expectedWnd == nullptr) {
        return false;
    }
    const HWND fg = GetForegroundWindow();
    if (fg == nullptr) {
        return false;
    }
    const DWORD tid = GetWindowThreadProcessId(fg, nullptr);
    if (tid == 0) {
        return false;
    }
    GUITHREADINFO gti{};
    gti.cbSize = sizeof(gti);
    if (!GetGUIThreadInfo(tid, &gti) || gti.hwndCaret == nullptr) {
        return false;
    }
    if (gti.hwndCaret != expectedWnd && !IsChild(expectedWnd, gti.hwndCaret)) {
        return false;
    }
    if (gti.rcCaret.left == 0 && gti.rcCaret.top == 0 &&
        gti.rcCaret.right == 0 && gti.rcCaret.bottom == 0) {
        return false;
    }
    POINT topLeft{gti.rcCaret.left, gti.rcCaret.top};
    POINT bottomRight{gti.rcCaret.right, gti.rcCaret.bottom};
    if (!ClientToScreen(gti.hwndCaret, &topLeft) ||
        !ClientToScreen(gti.hwndCaret, &bottomRight)) {
        return false;
    }
    pRect->left = topLeft.x;
    pRect->top = topLeft.y;
    pRect->right = bottomRight.x;
    pRect->bottom = bottomRight.y;
    taishen::CaretToPhysicalPixel(gti.hwndCaret, pRect);
    return true;
}

/// 取 TSF 上下文的 active view 窗口（校验缓存坐标归属用）。
HWND GetContextViewWnd(ITfContext* ctx)
{
    if (ctx == nullptr) {
        return nullptr;
    }
    HWND wnd = nullptr;
    ITfContextView* view = nullptr;
    if (SUCCEEDED(ctx->GetActiveView(&view)) && view != nullptr) {
        view->GetWnd(&wnd);
        view->Release();
    }
    return wnd;
}

/// 两个窗口是否同一宿主（相等或父子关系）。
bool IsSameHostWindow(HWND a, HWND b)
{
    if (a == nullptr || b == nullptr) {
        return a == b;
    }
    return a == b || IsChild(a, b) || IsChild(b, a);
}

} // namespace

// ---------------------------------------------------------------------------
// CCandidateListUIElement — TSF UILess 候选 UIElement 协商
// ---------------------------------------------------------------------------

CTextService::CCandidateListUIElement::CCandidateListUIElement(CTextService* owner)
    : m_cRef(1), m_owner(owner), m_shown(TRUE),
      m_updatedFlags(TF_CLUIE_DOCUMENTMGR | TF_CLUIE_COUNT |
                     TF_CLUIE_SELECTION | TF_CLUIE_STRING |
                     TF_CLUIE_PAGEINDEX | TF_CLUIE_CURRENTPAGE)
{
}

STDMETHODIMP CTextService::CCandidateListUIElement::QueryInterface(
    REFIID riid, void** ppvObj)
{
    if (ppvObj == nullptr) {
        return E_POINTER;
    }
    *ppvObj = nullptr;
    if (IsEqualIID(riid, IID_IUnknown) ||
        IsEqualIID(riid, IID_ITfUIElement) ||
        IsEqualIID(riid, IID_ITfCandidateListUIElement)) {
        *ppvObj = static_cast<ITfCandidateListUIElement*>(this);
    } else {
        return E_NOINTERFACE;
    }
    AddRef();
    return S_OK;
}

STDMETHODIMP_(ULONG) CTextService::CCandidateListUIElement::AddRef()
{
    return InterlockedIncrement(&m_cRef);
}

STDMETHODIMP_(ULONG) CTextService::CCandidateListUIElement::Release()
{
    const ULONG ref = InterlockedDecrement(&m_cRef);
    if (ref == 0) {
        delete this;
    }
    return ref;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetDescription(
    BSTR* pbstrDescription)
{
    if (pbstrDescription == nullptr) {
        return E_POINTER;
    }
    *pbstrDescription = SysAllocString(L"泰深拼音候选");
    return *pbstrDescription == nullptr ? E_OUTOFMEMORY : S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetGUID(GUID* pguid)
{
    if (pguid == nullptr) {
        return E_POINTER;
    }
    static const GUID kCandidateElementGuid = {
        0xA6D5B2F1, 0x5D2C, 0x4B1E,
        {0x91, 0xC7, 0xD0, 0x7B, 0x39, 0x4E, 0x8F, 0x21}};
    *pguid = kCandidateElementGuid;
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::Show(BOOL bShow)
{
    m_shown = bShow ? TRUE : FALSE;
    if (m_owner != nullptr) {
        m_owner->OnCandidateUiElementShow(m_shown);
    }
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::IsShown(BOOL* pbShow)
{
    if (pbShow == nullptr) {
        return E_POINTER;
    }
    *pbShow = m_shown;
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetUpdatedFlags(
    DWORD* pdwFlags)
{
    if (pdwFlags == nullptr) {
        return E_POINTER;
    }
    *pdwFlags = m_updatedFlags;
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetDocumentMgr(
    ITfDocumentMgr** ppdim)
{
    if (ppdim == nullptr) {
        return E_POINTER;
    }
    *ppdim = nullptr;
    if (m_owner == nullptr || m_owner->m_pFocusContext == nullptr) {
        return E_FAIL;
    }
    return m_owner->m_pFocusContext->GetDocumentMgr(ppdim);
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetCount(UINT* puCount)
{
    if (puCount == nullptr) {
        return E_POINTER;
    }
    if (m_owner != nullptr) {
        InterlockedExchange(&m_owner->m_uiElementDataRead, 1);
    }
    if (m_owner == nullptr) {
        *puCount = 0;
    } else {
        *puCount = static_cast<UINT>(
            (std::max)(0, m_owner->m_remoteState.totalCandidates));
    }
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetSelection(UINT* puIndex)
{
    if (puIndex == nullptr) {
        return E_POINTER;
    }
    if (m_owner == nullptr || m_owner->m_candidates.empty()) {
        return S_FALSE;
    }
    InterlockedExchange(&m_owner->m_uiElementDataRead, 1);
    const int page = (std::max)(0, m_owner->m_remoteState.page);
    const int pageSize = (std::max)(1, m_owner->m_remoteState.pageSize);
    const int sel = (std::max)(0, m_owner->m_remoteState.selectedIndex);
    int globalIdx = page * pageSize + sel;
    if (m_owner->m_remoteState.totalCandidates > 0 &&
        globalIdx >= m_owner->m_remoteState.totalCandidates) {
        globalIdx = m_owner->m_remoteState.totalCandidates - 1;
    }
    *puIndex = static_cast<UINT>(globalIdx);
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetString(
    UINT uIndex, BSTR* pstr)
{
    if (pstr == nullptr) {
        return E_POINTER;
    }
    *pstr = nullptr;
    if (m_owner == nullptr) {
        return E_INVALIDARG;
    }
    InterlockedExchange(&m_owner->m_uiElementDataRead, 1);
    std::string candidate;
    const size_t pageSz = static_cast<size_t>(
        (std::max)(1, m_owner->m_remoteState.pageSize));
    const size_t offset = static_cast<size_t>(
        (std::max)(0, m_owner->m_remoteState.page)) * pageSz;
    if (uIndex >= offset && (uIndex - offset) < m_owner->m_candidates.size()) {
        candidate = m_owner->m_candidates[uIndex - offset];
    } else if (uIndex < m_owner->m_candidates.size()) {
        candidate = m_owner->m_candidates[uIndex];
    } else {
        return E_INVALIDARG;
    }
    const std::wstring value = taishen::Utf8ToWide(candidate);
    *pstr = SysAllocStringLen(value.data(), static_cast<UINT>(value.size()));
    return *pstr == nullptr ? E_OUTOFMEMORY : S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetPageIndex(
    UINT* pIndex, UINT uSize, UINT* puPageCnt)
{
    if (puPageCnt == nullptr) {
        return E_POINTER;
    }
    if (m_owner != nullptr) {
        InterlockedExchange(&m_owner->m_uiElementDataRead, 1);
    }
    const int rawPages = (m_owner == nullptr) ? 0 : m_owner->m_remoteState.totalPages;
    const UINT pageCount =
        (m_owner == nullptr) ? 0 : static_cast<UINT>((std::max)(1, rawPages));
    *puPageCnt = pageCount;
    if (pIndex == nullptr) {
        return S_OK;
    }
    if (uSize < pageCount) {
        return E_INVALIDARG;
    }
    const int rawPageSize = (m_owner == nullptr) ? 1 : m_owner->m_remoteState.pageSize;
    const UINT pageSize = (std::max)(1u, static_cast<UINT>(rawPageSize));
    for (UINT i = 0; i < pageCount; ++i) {
        pIndex[i] = i * pageSize;
    }
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::SetPageIndex(
    UINT* pIndex, UINT uPageCnt)
{
    if (uPageCnt > 0 && pIndex == nullptr) {
        return E_INVALIDARG;
    }
    return S_OK;
}

STDMETHODIMP CTextService::CCandidateListUIElement::GetCurrentPage(
    UINT* puPage)
{
    if (puPage == nullptr) {
        return E_POINTER;
    }
    if (m_owner != nullptr) {
        InterlockedExchange(&m_owner->m_uiElementDataRead, 1);
    }
    const int curPage = (m_owner == nullptr) ? 0 : m_owner->m_remoteState.page;
    *puPage = static_cast<UINT>((std::max)(0, curPage));
    return S_OK;
}

void CTextService::CCandidateListUIElement::MarkUpdated(DWORD flags)
{
    m_updatedFlags |= flags;
}

void CTextService::CCandidateListUIElement::ClearUpdatedFlags()
{
    m_updatedFlags = 0;
}

void CTextService::CCandidateListUIElement::SetShown(BOOL show)
{
    m_shown = show ? TRUE : FALSE;
}

void CTextService::CCandidateListUIElement::DetachOwner()
{
    m_owner = nullptr;
}

HRESULT CTextService::EnsureCandidateUiElement()
{
    if (m_candidateUiElement != nullptr && m_pUIElementMgr != nullptr) {
        return S_OK;
    }
    if (m_pThreadMgr == nullptr) {
        return E_UNEXPECTED;
    }

    ITfUIElementMgr* manager = nullptr;
    HRESULT hr = m_pThreadMgr->QueryInterface(
        IID_ITfUIElementMgr, reinterpret_cast<void**>(&manager));
    if (FAILED(hr) || manager == nullptr) {
        taishen::DebugLogHr("EnsureCandidateUiElement: QueryInterface", hr);
        return FAILED(hr) ? hr : E_NOINTERFACE;
    }

    auto* element = new (std::nothrow) CCandidateListUIElement(this);
    if (element == nullptr) {
        manager->Release();
        return E_OUTOFMEMORY;
    }

    BOOL show = TRUE;
    DWORD elementId = 0;
    InterlockedExchange(&m_uiElementDataRead, 0);
    hr = manager->BeginUIElement(
        static_cast<ITfUIElement*>(element), &show, &elementId);
    if (FAILED(hr)) {
        taishen::DebugLogHr("EnsureCandidateUiElement: BeginUIElement", hr);
        element->Release();
        manager->Release();
        return hr;
    }

    m_pUIElementMgr = manager;
    m_candidateUiElement = element;
    m_candidateUiElementId = elementId;
    m_candidateUiSuppressed = (show == FALSE);
    element->SetShown(show);
    if (m_candidateUiSuppressed &&
        (IsUiElementOnlyMode() || !ShouldSelfDrawWhileSuppressed()) &&
        (!taishen::IsAppContainerProcess() || IsUiElementOnlyMode())) {
        HideRemoteCandidateWindow();
    }
    taishen::DebugLog("EnsureCandidateUiElement: begun id=" +
                      std::to_string(elementId) + " show=" +
                      std::to_string(show == TRUE ? 1 : 0));
    return S_OK;
}

void CTextService::EndCandidateUiElement()
{
    ITfUIElementMgr* uiMgr = m_pUIElementMgr;
    CCandidateListUIElement* element = m_candidateUiElement;
    const DWORD elementId = m_candidateUiElementId;
    m_pUIElementMgr = nullptr;
    m_candidateUiElement = nullptr;
    m_candidateUiElementId = 0;
    m_candidateUiSuppressed = false;
    InterlockedExchange(&m_uiElementDataRead, 0);

    // 先断开 owner，防止 EndUIElement 回调或析构期间产生重入/悬垂访问
    if (element != nullptr) {
        element->DetachOwner();
    }
    if (uiMgr != nullptr) {
        const HRESULT hr = uiMgr->EndUIElement(elementId);
        taishen::DebugLogHr("EndCandidateUiElement", hr);
        uiMgr->Release();
    }
    if (element != nullptr) {
        element->Release();
    }
}

bool CTextService::ShouldSelfDrawWhileSuppressed()
{
    return taishen::AppStateShouldSelfDrawWhenSuppressed(
        m_appCfg, m_uiElementDataRead != 0);
}

void CTextService::OnCandidateUiElementShow(BOOL show)
{
    m_candidateUiSuppressed = (show == FALSE);
    if (m_candidateUiSuppressed &&
        (IsUiElementOnlyMode() || !ShouldSelfDrawWhileSuppressed()) &&
        (!taishen::IsAppContainerProcess() || IsUiElementOnlyMode())) {
        HideRemoteCandidateWindow();
    }
}

// ---------------------------------------------------------------------------
// ITfThreadMgrEventSink — 焦点切换与上下文管理
// ---------------------------------------------------------------------------

STDMETHODIMP CTextService::OnInitDocumentMgr(ITfDocumentMgr* /*pdim*/)
{
    return S_OK;
}

STDMETHODIMP CTextService::OnUninitDocumentMgr(ITfDocumentMgr* /*pdim*/)
{
    return S_OK;
}

STDMETHODIMP CTextService::OnSetFocus(ITfDocumentMgr* pdimFocus,
                                      ITfDocumentMgr* /*pdimPrevFocus*/)
{
    {
        static std::atomic<ULONGLONG> s_lastFocusProbeTick{0};
        if (TaishenShouldEmitRateLimitedLog(s_lastFocusProbeTick, 30000)) {
            taishen::ForceLog(
                "[FOCUSPROBE] OnSetFocus pid=" + std::to_string(GetCurrentProcessId()) +
                " tid=" + std::to_string(GetCurrentThreadId()) +
                " hasFocus=" + std::string(pdimFocus != nullptr ? "1" : "0") +
                " active=" + std::string(m_fActive ? "1" : "0") +
                " remote=1");
        }
    }
    m_hasLastCaretRect = false;
    m_lastCaretIsFallback = false;
    m_hasPendingShow = false;
    ++m_caretSeq;
    m_inputScopeAscii = false;
    m_lastInputScopeContext = nullptr;
    if (m_pFocusContext != nullptr) {
        m_pFocusContext->Release();
        m_pFocusContext = nullptr;
    }
    // P0-2 D1：失焦分支（pdimFocus == nullptr）仅清理本实例状态并隐藏候选 UI，
    // 禁止读取配置、触发应用记忆或向共享 TSF Compartment 写值。
    if (pdimFocus == nullptr) {
        HideCandidateUi();
        NotifyServerFocusState(true, false, false);
        return S_OK;
    }
    pdimFocus->GetTop(&m_pFocusContext);
    if (!taishen::IsAppContainerProcess()) {
        ReloadConfigIfChanged();
    }
    const bool hasThreadFocus = IsThreadHoldingFocus();
    taishen::AppStateResult appRes{};
    if (hasThreadFocus) {
        appRes = taishen::AppStateApplyRemote(m_appCfg, m_remoteState.asciiMode);
    }
    if (IsSecureMode()) {
        m_remoteState.asciiMode = true;
    }
    if (m_pFocusContext != nullptr) {
        QueryContextInputScope(m_pFocusContext);
    }
    if (hasThreadFocus) {
        m_pendingCompartmentSync = false;
        SyncCompartmentsFromState("OnSetFocus");
    } else {
        m_pendingCompartmentSync = true;
    }
    if (appRes.ascii_changed) {
        RefreshLangBarItem();
    }
    NotifyServerFocusState(true, hasThreadFocus, hasThreadFocus);
    return S_OK;
}

STDMETHODIMP CTextService::OnPushContext(ITfContext* pic)
{
    if (pic != nullptr && pic == m_pFocusContext) {
        QueryContextInputScope(pic);
    }
    return S_OK;
}

STDMETHODIMP CTextService::OnPopContext(ITfContext* /*pic*/)
{
    return S_OK;
}

// ---------------------------------------------------------------------------
// 光标获取与候选窗口显示/隐藏
// ---------------------------------------------------------------------------

void CTextService::HideRemoteCandidateWindow()
{
    m_hasPendingShow = false;
    m_pendingFirstFrame = false;
    if (m_hasLastCaretRect && !m_lastCaretIsFallback) {
        m_lastHiddenCaretRect = m_lastCaretRect;
        m_hasLastHiddenCaret = true;
    }
    // 候选窗隐藏后，缓存坐标的归属（哪一个输入框）已无法保证：同进程内切换
    // 输入目标不换 ITfContext / 宿主 HWND，缓存会残留到下一轮输入的首帧。
    // 隐藏即作废，下次显示必须重新取实时坐标。
    m_hasLastCaretRect = false;
    m_lastCaretIsFallback = false;
    ++m_caretSeq;
    m_renderClient.SendHide(m_renderSessionId);
}

void CTextService::HideCandidateUi()
{
    EndCandidateUiElement();
    HideRemoteCandidateWindow();
}

void CTextService::OnCaretRectResolved(uint64_t seq, const RECT& rect)
{
    if (seq != m_caretSeq) {
        return;
    }
    m_lastCaretRect = rect;
    m_hasLastCaretRect = true;
    m_lastCaretIsFallback = false;
    m_lastResolvedCaretSeq = seq;
    m_lastCaretHostHwnd = GetContextViewWnd(m_pFocusContext);

    if (m_hasPendingShow && m_pendingShowCaretSeq == seq) {
        m_hasPendingShow = false;
        m_pendingFirstFrame = false;
        if (!m_candidates.empty() && !m_lastDisplayPinyin.empty()) {
            m_pendingShowCmd.caret = rect;
            taishen::ForceLog(
                "[SHOW] origin=resolved caret=(" + std::to_string(rect.left) +
                "," + std::to_string(rect.top) + "," +
                std::to_string(rect.right) + "," +
                std::to_string(rect.bottom) + ") cands=" +
                std::to_string(m_candidates.size()));
            const bool sent = m_renderClient.SendShow(m_pendingShowCmd);
            if (!sent) {
                static std::atomic<ULONGLONG> s_lastDeferredShowLogTick{0};
                if (TaishenShouldEmitRateLimitedLog(s_lastDeferredShowLogTick, 30000)) {
                    taishen::ForceLog("OnCaretRectResolved: deferred SendShow failed");
                }
            }
        }
        return;
    }

    if (!m_candidates.empty() && !m_lastDisplayPinyin.empty()) {
        m_renderClient.SendMove(m_renderSessionId, rect);
    }
}

void CTextService::OnCaretRectFailed(uint64_t seq)
{
    if (seq != m_caretSeq || !m_hasPendingShow || m_pendingShowCaretSeq != seq) {
        return;
    }
    const bool firstFrame = m_pendingFirstFrame;
    m_hasPendingShow = false;
    m_pendingFirstFrame = false;
    if (m_candidates.empty() || m_lastDisplayPinyin.empty()) {
        return;
    }
    RECT caretRect = {0, 0, 0, 0};
    const bool hasTrustedCache = m_hasLastCaretRect && !m_lastCaretIsFallback;
    if (firstFrame && !hasTrustedCache) {
        // 首帧（新一次输入第一键）宿主尚未就绪：getTextExt 拿不到矩形，GUI caret
        // 也读不到（Chromium 不设置系统 caret）。此时用鼠标坐标兜底会让候选窗先
        // 闪在鼠标所在输入框，下一键才跳回真实光标。宁可这一帧不画，等下一次
        // UpdateCandidateWindow 重新取坐标后显示。
        taishen::ForceLog(
            "[CARET] first-frame caret unavailable, skip frame (no mouse fallback)");
        return;
    }
    if (GetCaretRectFromGuiThread(m_pFocusContext, &caretRect)) {
        m_lastCaretRect = caretRect;
        m_hasLastCaretRect = true;
        m_lastCaretIsFallback = false;
        m_lastCaretHostHwnd = GetContextViewWnd(m_pFocusContext);
    } else {
        POINT pt = {};
        GetCursorPos(&pt);
        caretRect.left = pt.x;
        caretRect.top = pt.y;
        caretRect.right = pt.x;
        caretRect.bottom = pt.y;
        // 标记为临时兜底坐标：不锁定 m_hasLastCaretRect，后续有效 Move/Resolve 无条件覆盖。
        m_lastCaretIsFallback = true;
    }
    m_pendingShowCmd.caret = caretRect;
    taishen::ForceLog(
        "[SHOW] origin=failed caret=(" + std::to_string(caretRect.left) + "," +
        std::to_string(caretRect.top) + "," + std::to_string(caretRect.right) +
        "," + std::to_string(caretRect.bottom) + ") cands=" +
        std::to_string(m_candidates.size()));
    m_renderClient.SendShow(m_pendingShowCmd);
}

HRESULT CTextService::GetCaretRectFromContext(ITfContext* pic, RECT* pRect,
                                              bool forceAsync)
{
    if (pic == nullptr || pRect == nullptr) {
        return E_POINTER;
    }

    const uint64_t seq = ++m_caretSeq;
    CEditSessionGetCaret* pSession =
        new (std::nothrow) CEditSessionGetCaret(this, pic, seq);
    if (pSession == nullptr) {
        return E_OUTOFMEMORY;
    }

    const DWORD flags =
        (taishen::IsAppContainerProcess() || forceAsync)
            ? (TF_ES_ASYNC | TF_ES_READ)
            : (TF_ES_ASYNCDONTCARE | TF_ES_READ);
    HRESULT hrSession = E_FAIL;
    const HRESULT hr = pic->RequestEditSession(m_tid, pSession, flags, &hrSession);
    pSession->Release();
    if (FAILED(hr)) {
        return hr;
    }
    if (m_lastResolvedCaretSeq == seq && m_hasLastCaretRect) {
        *pRect = m_lastCaretRect;
        return S_OK;
    }
    if (hrSession == TF_S_ASYNC) {
        return TF_S_ASYNC;
    }
    return FAILED(hrSession) ? hrSession : E_FAIL;
}

void CTextService::UpdateCandidateWindow(ITfContext* caretContext)
{
    if (IsSecureMode()) {
        HideCandidateUi();
        return;
    }
    if (m_pinyin.empty() && m_candidates.empty()) {
        HideCandidateUi();
        return;
    }
    if (m_candidates.empty()) {
        HideCandidateUi();
        return;
    }

    const HRESULT uiElementHr = EnsureCandidateUiElement();
    if (FAILED(uiElementHr)) {
        taishen::DebugLogHr("UpdateCandidateWindow: EnsureCandidateUiElement", uiElementHr);
    } else if (m_pUIElementMgr != nullptr) {
        const HRESULT updateHr = m_pUIElementMgr->UpdateUIElement(m_candidateUiElementId);
        taishen::DebugLogHr("UpdateCandidateWindow: UpdateUIElement", updateHr);
        if (m_candidateUiElement != nullptr) {
            m_candidateUiElement->ClearUpdatedFlags();
        }
    }

    const bool isContainer = taishen::IsAppContainerProcess();
    if (m_candidateUiSuppressed &&
        (IsUiElementOnlyMode() || !ShouldSelfDrawWhileSuppressed())) {
        if (!isContainer || IsUiElementOnlyMode()) {
            HideRemoteCandidateWindow();
            return;
        }
        taishen::ForceLog("UpdateCandidateWindow(AC): suppressed=1 read=" +
                          std::to_string(m_uiElementDataRead != 0 ? 1 : 0) +
                          " bypass suppress for remote render");
    }

    std::string displayPinyin = m_pinyin;
    const bool inCompose = m_remoteState.inCompose;
    if (inCompose) {
        displayPinyin = BuildCompositionText(m_remoteState.syllableDisplay);
    }
    {
        std::string preview;
        for (size_t i = 0; i < m_candidates.size() && i < 3; ++i) {
            if (i) {
                preview += " / ";
            }
            preview += m_candidates[i];
        }
        taishen::DebugLog("UpdateCandidateWindow: pinyin=" + m_pinyin +
                          " cands=" + std::to_string(m_candidates.size()) +
                          " first3=" + preview);
    }

    const int page = m_remoteState.page;
    const int totalPages = m_remoteState.totalPages;
    const bool inlinePreedit =
        taishen::AppStateInlinePreeditEnabled(m_appCfg) &&
        taishen::g_inlineCompositionReadable;
    const int cursorPos = inCompose ? -1 : m_remoteState.cursor;

    m_lastDisplayPinyin = displayPinyin;
    m_lastPage = page;
    m_lastTotalPages = totalPages;

    taishen::ipc::RenderCommand cmd;
    cmd.op = taishen::ipc::RenderOp::Show;
    cmd.sessionId = m_renderSessionId;
    cmd.hostPid = GetCurrentProcessId();
    cmd.pinyin = displayPinyin;
    cmd.candidates = m_candidates;
    cmd.page = page;
    cmd.totalPages = totalPages;
    cmd.selectedIndex = 0;
    cmd.cursorPos = cursorPos;
    cmd.inlinePreedit = inlinePreedit;
    cmd.multiRow = m_multiRowExpanded;

    RECT caretRect = {0, 0, 0, 0};
    bool gotCaret = false;
    HRESULT hrCaret = E_FAIL;
    const char* caretSrc = "mouse";  // [CARET-PROBE] 坐标来源
    ITfContext* caretCtx =
        (caretContext != nullptr) ? caretContext : m_pFocusContext;
    if (caretCtx != nullptr) {
        hrCaret = GetCaretRectFromContext(caretCtx, &caretRect);
        if (hrCaret == S_OK) {
            gotCaret = true;
            caretSrc = "tsf";
            m_lastCaretIsFallback = false;
            m_hasPendingShow = false;
            m_lastCaretHostHwnd = GetContextViewWnd(caretCtx);
        }
    }
    // 首帧坐标可能过期：宿主在同一 WebContents 内切页面（Electron 路由切换）既不换
    // ITfContext 也不换宿主 HWND，TSF 的 GetTextExt 仍会返回旧页面的 selection 矩形
    // ——查得到、但不反映新输入框。交服务端按住 400ms：期间同轮第二键带来的新坐标
    // 直接生效，既不闪在旧位置，也不会因为跳过本帧而丢掉首字母候选窗。
    if (gotCaret && !m_remoteState.inCompose &&
        m_remoteState.rawPinyin.size() <= 1) {
        cmd.holdFirstFrame = true;
    }
    // P1-3 第三分支：缓存坐标必须属于当前上下文窗口。
    // OnSetFocus 可能晚于首个按键到达，此时 m_hasLastCaretRect 仍是上一个窗口的坐标；
    // 直接采用会让首帧 SendShow 落在旧位置（A 点闪一帧），随后 SendMove 才修正到正确位置。
    if (!gotCaret && m_hasLastCaretRect) {
        const HWND currentHost = GetContextViewWnd(caretCtx);
        if (currentHost != nullptr && m_lastCaretHostHwnd != nullptr &&
            !IsSameHostWindow(m_lastCaretHostHwnd, currentHost)) {
            m_hasLastCaretRect = false;
            m_lastCaretIsFallback = false;
            taishen::DebugLog(
                "UpdateCandidateWindow: drop stale caret cache from another window");
        }
    }
    // P1-3：切窗首键（无有效缓存光标）且宿主异步返回光标坐标时，
    // 暂存本帧 Show 命令等待 OnCaretRectResolved 一次性精准展示，杜绝首帧先闪在旧位置/鼠标处再跳回。
    if (!gotCaret && hrCaret == TF_S_ASYNC && !m_hasLastCaretRect) {
        m_pendingShowCmd = std::move(cmd);
        m_pendingShowCaretSeq = m_caretSeq;
        m_hasPendingShow = true;
        m_pendingFirstFrame = true;
        taishen::ForceLog(
            "[CARET] defer hr=" + std::to_string(static_cast<long>(hrCaret)) +
            " py=" + std::to_string(m_remoteState.rawPinyin.size()) +
            " cands=" + std::to_string(m_candidates.size()));
        return;
    }
    // 首帧同步取坐标失败（宿主刚切换输入目标时 selection 尚未就绪，GetTextExt
    // 返回空矩形 → E_FAIL）。此时若直接走下面的兜底，就会先按鼠标坐标画一帧，
    // 等下一键才跳回真实位置——也就是切页面后首字候选窗"闪在旧位置"。
    // 改为强制异步重排一次，等宿主回调给出真实坐标后再显示。
    if (!gotCaret && hrCaret != TF_S_ASYNC && caretCtx != nullptr &&
        !m_hasLastCaretRect && m_remoteState.rawPinyin.size() <= 1) {
        const HRESULT hrAsync =
            GetCaretRectFromContext(caretCtx, &caretRect, /*forceAsync=*/true);
        if (hrAsync == TF_S_ASYNC) {
            m_pendingShowCmd = std::move(cmd);
            m_pendingShowCaretSeq = m_caretSeq;
            m_hasPendingShow = true;
            m_pendingFirstFrame = true;
            taishen::ForceLog(
                "[CARET] defer(sync-fail) hr=" +
                std::to_string(static_cast<long>(hrCaret)) +
                " py=" + std::to_string(m_remoteState.rawPinyin.size()));
            return;
        }
    }
    m_hasPendingShow = false;
    m_pendingFirstFrame = false;
    if (!gotCaret && m_hasLastCaretRect && !m_lastCaretIsFallback) {
        caretRect = m_lastCaretRect;
        gotCaret = true;
        caretSrc = "cache";
    }
    if (!gotCaret && GetCaretRectFromGuiThread(caretCtx, &caretRect)) {
        m_lastCaretRect = caretRect;
        m_hasLastCaretRect = true;
        m_lastCaretIsFallback = false;
        m_lastCaretHostHwnd = GetContextViewWnd(caretCtx);
        gotCaret = true;
        caretSrc = "guithread";
    }
    if (!gotCaret && m_hasLastCaretRect) {
        caretRect = m_lastCaretRect;
        gotCaret = true;
        caretSrc = "cache-fb";
    }
    if (!gotCaret) {
        POINT pt = {};
        GetCursorPos(&pt);
        caretRect.left = pt.x;
        caretRect.top = pt.y;
        caretRect.bottom = pt.y;
        caretRect.right = pt.x;
        // 鼠标位置仅作临时兜底，后续任一有效 Move/Resolve 无条件覆盖。
        m_lastCaretIsFallback = true;
    }
    // 探针：每条 SendShow 都记录来源，复测时与服务端 Show 逐条对齐。
    taishen::ForceLog(
        "[SHOW] origin=update src=" + std::string(caretSrc) +
        " hr=" + std::to_string(static_cast<long>(hrCaret)) +
        " cache=" + std::to_string(m_hasLastCaretRect ? 1 : 0) +
        " py=" + std::to_string(m_remoteState.rawPinyin.size()) +
        " compose=" + std::to_string(m_remoteState.inCompose ? 1 : 0) +
        " cands=" + std::to_string(m_candidates.size()) +
        " caret=(" + std::to_string(caretRect.left) + "," +
        std::to_string(caretRect.top) + "," +
        std::to_string(caretRect.right) + "," +
        std::to_string(caretRect.bottom) + ")");
    taishen::DebugLog("UpdateCandidateWindow: gotCaret=" +
                      std::string(gotCaret ? "T" : "F") + " remote=1 caret=(" +
                      std::to_string(caretRect.left) + "," +
                      std::to_string(caretRect.top) + ")");

    cmd.caret = caretRect;
    const bool sent = m_renderClient.SendShow(cmd);
    if (isContainer) {
        taishen::ForceLog(
            "UpdateCandidateWindow(AC): suppressed=" +
            std::to_string(m_candidateUiSuppressed ? 1 : 0) +
            " read=" + std::to_string(m_uiElementDataRead != 0 ? 1 : 0) +
            " gotCaret=" + std::to_string(gotCaret ? 1 : 0) +
            " caret=(" + std::to_string(caretRect.left) + "," +
            std::to_string(caretRect.top) + "," +
            std::to_string(caretRect.right) + "," +
            std::to_string(caretRect.bottom) + ")" +
            " cands=" + std::to_string(m_candidates.size()) +
            " sendShow=" + (sent ? "1" : "0"));
        return;
    }
    if (!sent) {
        static std::atomic<ULONGLONG> s_lastRenderFallbackLogTick{0};
        if (TaishenShouldEmitRateLimitedLog(s_lastRenderFallbackLogTick, 30000)) {
            taishen::ForceLog("UpdateCandidateWindow: remote SendShow failed");
        }
    }
}
