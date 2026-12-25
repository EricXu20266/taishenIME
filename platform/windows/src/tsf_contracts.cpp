/// Windows TSF IME — Q3.1 契约补全（ITfCompartment / ITfInputScope / ActivateEx dwFlags）
///
/// 覆盖 DEV-TRACKER: Q3.1

#include "tsf_text_service.h"

#include <cstdio>
#include <mutex>
#include <new>

#include "app_container.h"
#include "app_state.h"
#include "debug_log.h"
#include "ime_ids.h"

namespace {

/// P0-2 [IMESTATE] 限频门控：5 秒滑动窗口内最多输出 40 条，
/// 既完整记录切窗/切换事件对（OPENCLOSE + CONVERSION），又杜绝异常风暴刷屏。
bool ShouldEmitImeStateLog()
{
    static std::mutex s_mu;
    static ULONGLONG s_windowStart = 0;
    static int s_countInWindow = 0;
    const ULONGLONG now = GetTickCount64();
    std::lock_guard<std::mutex> lock(s_mu);
    if (s_windowStart == 0 || (now - s_windowStart) >= 5000) {
        s_windowStart = now;
        s_countInWindow = 1;
        return true;
    }
    if (s_countInWindow < 40) {
        ++s_countInWindow;
        return true;
    }
    return false;
}

const char* CompartmentGuidTag(REFGUID rguid)
{
    if (IsEqualGUID(rguid, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)) {
        return "OPENCLOSE";
    }
    if (IsEqualGUID(rguid, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION)) {
        return "CONV";
    }
    return "OTHER";
}

std::string FormatFgOwner()
{
    const HWND fg = GetForegroundWindow();
    if (fg == nullptr) {
        return "0-0";
    }
    DWORD fgPid = 0;
    const DWORD fgTid = GetWindowThreadProcessId(fg, &fgPid);
    return std::to_string(fgPid) + "-" + std::to_string(fgTid);
}

std::string FormatHrHex(HRESULT hr)
{
    char buf[24] = {0};
    std::snprintf(buf, sizeof(buf), "0x%08lX", static_cast<unsigned long>(hr));
    return std::string(buf);
}

class ScopedBoolFlag {
public:
    explicit ScopedBoolFlag(bool& target) : m_target(target), m_prev(target)
    {
        m_target = true;
    }
    ~ScopedBoolFlag() { m_target = m_prev; }

    ScopedBoolFlag(const ScopedBoolFlag&) = delete;
    ScopedBoolFlag& operator=(const ScopedBoolFlag&) = delete;

private:
    bool& m_target;
    bool m_prev;
};

bool HasPasswordWindowStyle(HWND hwnd)
{
    if (hwnd == nullptr || !IsWindow(hwnd)) {
        return false;
    }
    const LONG_PTR style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    return (style & ES_PASSWORD) != 0;
}

bool GetCompartmentInt(ITfCompartmentMgr* pMgr, REFGUID rguid, LONG& outVal)
{
    if (pMgr == nullptr) {
        return false;
    }
    ITfCompartment* pComp = nullptr;
    if (FAILED(pMgr->GetCompartment(rguid, &pComp)) || pComp == nullptr) {
        return false;
    }
    VARIANT var;
    VariantInit(&var);
    const HRESULT hr = pComp->GetValue(&var);
    pComp->Release();
    const bool ok = SUCCEEDED(hr) && var.vt == VT_I4;
    if (ok) {
        outVal = var.lVal;
    }
    VariantClear(&var);
    return ok;
}

bool AdviseCompartmentSink(ITfCompartmentMgr* pMgr,
                           REFGUID rguid,
                           ITfCompartmentEventSink* pSink,
                           DWORD& outCookie)
{
    outCookie = TF_INVALID_COOKIE;
    if (pMgr == nullptr || pSink == nullptr) {
        return false;
    }
    ITfCompartment* pComp = nullptr;
    if (FAILED(pMgr->GetCompartment(rguid, &pComp)) || pComp == nullptr) {
        return false;
    }
    ITfSource* pSource = nullptr;
    const HRESULT hrQi = pComp->QueryInterface(
        IID_ITfSource, reinterpret_cast<void**>(&pSource));
    pComp->Release();
    if (FAILED(hrQi) || pSource == nullptr) {
        return false;
    }
    const HRESULT hrAdv = pSource->AdviseSink(
        IID_ITfCompartmentEventSink, pSink, &outCookie);
    pSource->Release();
    if (FAILED(hrAdv)) {
        outCookie = TF_INVALID_COOKIE;
        return false;
    }
    return true;
}

void UnadviseCompartmentSink(ITfCompartmentMgr* pMgr, REFGUID rguid, DWORD& cookie)
{
    if (cookie == TF_INVALID_COOKIE) {
        return;
    }
    const DWORD saved = cookie;
    cookie = TF_INVALID_COOKIE;
    if (pMgr == nullptr) {
        return;
    }
    ITfCompartment* pComp = nullptr;
    if (FAILED(pMgr->GetCompartment(rguid, &pComp)) || pComp == nullptr) {
        return;
    }
    ITfSource* pSource = nullptr;
    if (SUCCEEDED(pComp->QueryInterface(
            IID_ITfSource, reinterpret_cast<void**>(&pSource))) &&
        pSource != nullptr) {
        pSource->UnadviseSink(saved);
        pSource->Release();
    }
    pComp->Release();
}

} // namespace

// ---------------------------------------------------------------------------
// CEditSessionInputScope — 在受控读锁内探测当前上下文的 InputScope
// ---------------------------------------------------------------------------

class CTextService::CEditSessionInputScope final : public ITfEditSession {
public:
    CEditSessionInputScope(CTextService* owner, ITfContext* pic, bool passwordStyle)
        : m_cRef(1), m_pOwner(owner), m_pic(pic), m_passwordStyle(passwordStyle)
    {
        if (m_pOwner != nullptr) {
            m_pOwner->AddRef();
        }
        if (m_pic != nullptr) {
            m_pic->AddRef();
        }
    }

    ~CEditSessionInputScope()
    {
        if (m_pic != nullptr) {
            m_pic->Release();
        }
        if (m_pOwner != nullptr) {
            m_pOwner->Release();
        }
    }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppvObj) override
    {
        if (ppvObj == nullptr) {
            return E_POINTER;
        }
        *ppvObj = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfEditSession)) {
            *ppvObj = static_cast<ITfEditSession*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }

    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }

    STDMETHODIMP_(ULONG) Release() override
    {
        const ULONG ref = InterlockedDecrement(&m_cRef);
        if (ref == 0) {
            delete this;
        }
        return ref;
    }

    STDMETHODIMP DoEditSession(TfEditCookie ec) override
    {
        bool asciiRequired = m_passwordStyle;
        if (!asciiRequired && m_pic != nullptr) {
            ITfContextView* pView = nullptr;
            if (SUCCEEDED(m_pic->GetActiveView(&pView)) && pView != nullptr) {
                HWND hwnd = nullptr;
                if (SUCCEEDED(pView->GetWnd(&hwnd)) && HasPasswordWindowStyle(hwnd)) {
                    asciiRequired = true;
                }
                pView->Release();
            }
        }

        if (!asciiRequired && m_pic != nullptr) {
            ITfProperty* pProp = nullptr;
            if (SUCCEEDED(m_pic->GetProperty(taishen::kGuidPropInputScope, &pProp)) &&
                pProp != nullptr) {
                TF_SELECTION sel{};
                ULONG fetched = 0;
                if (SUCCEEDED(m_pic->GetSelection(
                        ec, TF_DEFAULT_SELECTION, 1, &sel, &fetched)) &&
                    fetched > 0 && sel.range != nullptr) {
                    VARIANT var;
                    VariantInit(&var);
                    if (SUCCEEDED(pProp->GetValue(ec, sel.range, &var)) &&
                        var.vt == VT_UNKNOWN && var.punkVal != nullptr) {
                        ITfInputScope* pScope = nullptr;
                        if (SUCCEEDED(var.punkVal->QueryInterface(
                                IID_ITfInputScope,
                                reinterpret_cast<void**>(&pScope))) &&
                            pScope != nullptr) {
                            InputScope* pScopes = nullptr;
                            UINT cScopes = 0;
                            if (SUCCEEDED(pScope->GetInputScopes(&pScopes, &cScopes)) &&
                                pScopes != nullptr) {
                                for (UINT i = 0; i < cScopes; ++i) {
                                    if (taishen::IsAsciiRequiredInputScope(pScopes[i])) {
                                        asciiRequired = true;
                                        break;
                                    }
                                }
                                CoTaskMemFree(pScopes);
                            }
                            pScope->Release();
                        }
                    }
                    VariantClear(&var);
                    sel.range->Release();
                }
                pProp->Release();
            }
        }

        if (m_pOwner != nullptr) {
            m_pOwner->OnInputScopeResolved(m_pic, asciiRequired);
        }
        return S_OK;
    }

private:
    LONG m_cRef;
    CTextService* m_pOwner;
    ITfContext* m_pic;
    bool m_passwordStyle;
};

// ---------------------------------------------------------------------------
// ITfCompartment & ActivateEx dwFlags（P0-2 隔离 / 快照恢复 / OnChange 防御 / 埋点）
// ---------------------------------------------------------------------------

bool CTextService::IsThreadHoldingFocus() const
{
    if (m_pFocusContext == nullptr) {
        return false;
    }
    const HWND fg = GetForegroundWindow();
    if (fg == nullptr) {
        return false;
    }
    return GetWindowThreadProcessId(fg, nullptr) == GetCurrentThreadId();
}

bool CTextService::IsTaishenActiveKeyboardTip() const
{
    if (m_pThreadMgr == nullptr) {
        return false;
    }
    // 优先向 m_pThreadMgr 查询（支持单测注入 Mock ITfInputProcessorProfileMgr）；
    // 真实 TSF 宿主（支持 ITfThreadMgrEx）走标准 CLSID_TF_InputProcessorProfiles 校验。
    ITfInputProcessorProfileMgr* pProfMgr = nullptr;
    HRESULT hr = m_pThreadMgr->QueryInterface(
        IID_ITfInputProcessorProfileMgr,
        reinterpret_cast<void**>(&pProfMgr));
    if (FAILED(hr) || pProfMgr == nullptr) {
        ITfThreadMgrEx* pTmEx = nullptr;
        if (FAILED(m_pThreadMgr->QueryInterface(
                IID_ITfThreadMgrEx,
                reinterpret_cast<void**>(&pTmEx))) ||
            pTmEx == nullptr) {
            return true;
        }
        pTmEx->Release();
        if (IsComlessMode()) {
            return true;
        }
        hr = CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr,
                              CLSCTX_INPROC_SERVER,
                              IID_ITfInputProcessorProfileMgr,
                              reinterpret_cast<void**>(&pProfMgr));
        if (FAILED(hr) || pProfMgr == nullptr) {
            return true;
        }
    }
    TF_INPUTPROCESSORPROFILE prof{};
    hr = pProfMgr->GetActiveProfile(GUID_TFCAT_TIP_KEYBOARD, &prof);
    pProfMgr->Release();
    if (FAILED(hr)) {
        return true;
    }
    return prof.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR &&
           IsEqualCLSID(prof.clsid, CLSID_TAISHEN_IME);
}

bool CTextService::WriteCompartmentInt(ITfCompartmentMgr* pMgr,
                                       REFGUID rguid,
                                       LONG val,
                                       const char* source,
                                       bool trackLastWritten)
{
    if (pMgr == nullptr) {
        return false;
    }
    ITfCompartment* pComp = nullptr;
    if (FAILED(pMgr->GetCompartment(rguid, &pComp)) || pComp == nullptr) {
        return false;
    }
    VARIANT cur;
    VariantInit(&cur);
    const HRESULT hrGet = pComp->GetValue(&cur);
    const bool hasOld = SUCCEEDED(hrGet) && cur.vt == VT_I4;
    const LONG oldVal = hasOld ? cur.lVal : 0;
    VariantClear(&cur);
    if (hasOld && oldVal == val) {
        pComp->Release();
        // 值已相等（如 OnChange 已先收到外部写入）也必须登记 lastWritten：
        // 否则 Deactivate 快照恢复会因「从未写入」而跳过该 Compartment，
        // 把外部写下的值（如 OPENCLOSE=0）原样留给下一个输入法。
        if (trackLastWritten) {
            MarkLastWritten(rguid, val);
        }
        return true;
    }
    VARIANT next;
    VariantInit(&next);
    next.vt = VT_I4;
    next.lVal = val;
    const HRESULT hrSet = pComp->SetValue(m_tid, &next);
    VariantClear(&next);
    pComp->Release();
    if (SUCCEEDED(hrSet) && trackLastWritten) {
        MarkLastWritten(rguid, val);
    }
    if (ShouldEmitImeStateLog()) {
        taishen::ForceLog(
            std::string("[IMESTATE] write src=") +
            (source != nullptr ? source : "unknown") +
            " pid=" + std::to_string(GetCurrentProcessId()) +
            " tid=" + std::to_string(GetCurrentThreadId()) +
            " focus=" + (IsThreadHoldingFocus() ? "1" : "0") +
            " fg=" + FormatFgOwner() +
            " guid=" + CompartmentGuidTag(rguid) +
            " val=" + (hasOld ? std::to_string(oldVal) : std::string("empty")) +
            "->" + std::to_string(val) +
            " hr=" + FormatHrHex(hrSet));
    }
    return SUCCEEDED(hrSet);
}

void CTextService::MarkLastWritten(REFGUID rguid, LONG val)
{
    if (IsEqualGUID(rguid, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)) {
        m_hasLastWrittenOpenClose = true;
        m_lastWrittenOpenClose = val;
    } else if (IsEqualGUID(rguid, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION)) {
        m_hasLastWrittenConvMode = true;
        m_lastWrittenConvMode = val;
    }
}

bool CTextService::ResetCompartmentIfValue(ITfCompartmentMgr* pMgr,
                                           REFGUID rguid,
                                           LONG expected,
                                           const char* source)
{
    if (pMgr == nullptr) {
        return false;
    }
    ITfCompartment* pComp = nullptr;
    if (FAILED(pMgr->GetCompartment(rguid, &pComp)) || pComp == nullptr) {
        return false;
    }
    VARIANT cur;
    VariantInit(&cur);
    const HRESULT hrGet = pComp->GetValue(&cur);
    const bool matches = SUCCEEDED(hrGet) && cur.vt == VT_I4 && cur.lVal == expected;
    VariantClear(&cur);
    if (!matches) {
        // 值已被其他输入法/宿主改写，不覆盖
        pComp->Release();
        return false;
    }
    VARIANT empty;
    VariantInit(&empty);
    const HRESULT hrSet = pComp->SetValue(m_tid, &empty);
    pComp->Release();
    if (ShouldEmitImeStateLog()) {
        taishen::ForceLog(
            std::string("[IMESTATE] write src=") +
            (source != nullptr ? source : "unknown") +
            " pid=" + std::to_string(GetCurrentProcessId()) +
            " tid=" + std::to_string(GetCurrentThreadId()) +
            " focus=" + (IsThreadHoldingFocus() ? "1" : "0") +
            " fg=" + FormatFgOwner() +
            " guid=" + CompartmentGuidTag(rguid) +
            " val=" + std::to_string(expected) + "->empty" +
            " hr=" + FormatHrHex(hrSet));
    }
    return SUCCEEDED(hrSet);
}

void CTextService::InitCompartments()
{
    m_hasOpenCloseSnapshot = false;
    m_openCloseSnapshot = 0;
    m_hasLastWrittenOpenClose = false;
    m_lastWrittenOpenClose = 0;
    m_hasConvModeSnapshot = false;
    m_convModeSnapshot = 0;
    m_hasLastWrittenConvMode = false;
    m_lastWrittenConvMode = 0;
    m_pendingCompartmentSync = false;

    if (m_pThreadMgr == nullptr) {
        return;
    }
    ITfCompartmentMgr* pMgr = nullptr;
    if (FAILED(m_pThreadMgr->QueryInterface(
            IID_ITfCompartmentMgr, reinterpret_cast<void**>(&pMgr))) ||
        pMgr == nullptr) {
        return;
    }

    // D4：写入前先快照线程原有 compartment 值，供 Deactivate 时条件恢复
    LONG snapOpenClose = 0;
    if (GetCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, snapOpenClose)) {
        m_hasOpenCloseSnapshot = true;
        m_openCloseSnapshot = snapOpenClose;
    }
    LONG snapConvMode = 0;
    if (GetCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                          snapConvMode)) {
        m_hasConvModeSnapshot = true;
        m_convModeSnapshot = snapConvMode;
    }

    AdviseCompartmentSink(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
                          static_cast<ITfCompartmentEventSink*>(this),
                          m_dwOpenCloseSinkCookie);
    AdviseCompartmentSink(pMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                          static_cast<ITfCompartmentEventSink*>(this),
                          m_dwConvModeSinkCookie);

    ScopedBoolFlag guard(m_updatingCompartments);
    const bool holdingFocus = IsThreadHoldingFocus();
    if (!IsSecureMode()) {
        if (m_hasOpenCloseSnapshot) {
            m_editState.SetAscii(m_openCloseSnapshot == 0);
            if (holdingFocus) {
                taishen::AppStateSetAsciiRemote(m_editState.IsAscii());
            }
        }
        if (m_hasConvModeSnapshot) {
            taishen::ConversionState st{};
            st.asciiMode = m_editState.IsAscii();
            st.fullWidth = m_editState.IsFullWidth();
            st.asciiPunct = m_editState.IsAsciiPunct();
            st = taishen::ApplyExternalConversionMode(m_convModeSnapshot, st);
            m_editState.SetAscii(st.asciiMode);
            m_editState.SetFullWidth(st.fullWidth);
            m_editState.SetAsciiPunct(st.asciiPunct);
            if (holdingFocus) {
                taishen::AppStateSetAsciiRemote(st.asciiMode);
            }
        }
    }

    taishen::ConversionState syncSt{};
    syncSt.asciiMode = m_editState.IsAscii() || IsSecureMode();
    syncSt.fullWidth = m_editState.IsFullWidth();
    syncSt.asciiPunct = m_editState.IsAsciiPunct();
    WriteCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
                        syncSt.asciiMode ? 0 : 1, "InitCompartments");
    WriteCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                        taishen::ComputeConversionMode(syncSt),
                        "InitCompartments");
    pMgr->Release();
}

void CTextService::UninitCompartments()
{
    if (m_pThreadMgr == nullptr) {
        m_dwOpenCloseSinkCookie = TF_INVALID_COOKIE;
        m_dwConvModeSinkCookie = TF_INVALID_COOKIE;
        m_hasOpenCloseSnapshot = false;
        m_hasLastWrittenOpenClose = false;
        m_hasConvModeSnapshot = false;
        m_hasLastWrittenConvMode = false;
        m_pendingCompartmentSync = false;
        return;
    }
    ITfCompartmentMgr* pMgr = nullptr;
    if (SUCCEEDED(m_pThreadMgr->QueryInterface(
            IID_ITfCompartmentMgr, reinterpret_cast<void**>(&pMgr))) &&
        pMgr != nullptr) {
        UnadviseCompartmentSink(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
                                m_dwOpenCloseSinkCookie);
        UnadviseCompartmentSink(pMgr,
                                GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                                m_dwConvModeSinkCookie);
        // D4：仅当当前 compartment 值仍等于泰深最后一次写入值且异于快照时恢复原值；
        // 若不等于最后写入值说明已被其他输入法/宿主改写，绝不覆盖。
        // 首次激活无快照（原值 VT_EMPTY）时：把泰深写入的值清回空，否则泰深最后的状态
        // （如英文 0/0、全角）会留在该线程，被下一个激活的输入法继承（切回微软拼音即进
        // 入非常规模式）。
        ScopedBoolFlag guard(m_updatingCompartments);
        if (m_hasOpenCloseSnapshot) {
            if (m_hasLastWrittenOpenClose) {
                LONG cur = 0;
                if (GetCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, cur) &&
                    cur == m_lastWrittenOpenClose && cur != m_openCloseSnapshot) {
                    WriteCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
                                        m_openCloseSnapshot, "DeactivateRestore",
                                        false);
                }
            }
        } else if (m_hasLastWrittenOpenClose) {
            ResetCompartmentIfValue(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
                                    m_lastWrittenOpenClose, "DeactivateReset");
        }
        if (m_hasConvModeSnapshot) {
            if (m_hasLastWrittenConvMode) {
                LONG cur = 0;
                if (GetCompartmentInt(pMgr,
                                      GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                                      cur) &&
                    cur == m_lastWrittenConvMode && cur != m_convModeSnapshot) {
                    WriteCompartmentInt(
                        pMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                        m_convModeSnapshot, "DeactivateRestore", false);
                }
            }
        } else if (m_hasLastWrittenConvMode) {
            ResetCompartmentIfValue(pMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                                    m_lastWrittenConvMode, "DeactivateReset");
        }
        pMgr->Release();
    } else {
        m_dwOpenCloseSinkCookie = TF_INVALID_COOKIE;
        m_dwConvModeSinkCookie = TF_INVALID_COOKIE;
    }
    m_hasOpenCloseSnapshot = false;
    m_hasLastWrittenOpenClose = false;
    m_hasConvModeSnapshot = false;
    m_hasLastWrittenConvMode = false;
    m_pendingCompartmentSync = false;
}

void CTextService::SyncCompartmentsFromState(const char* source)
{
    if (m_pThreadMgr == nullptr || !m_fActive || m_updatingCompartments) {
        return;
    }
    ITfCompartmentMgr* pMgr = nullptr;
    if (FAILED(m_pThreadMgr->QueryInterface(
            IID_ITfCompartmentMgr, reinterpret_cast<void**>(&pMgr))) ||
        pMgr == nullptr) {
        return;
    }
    ScopedBoolFlag guard(m_updatingCompartments);
    taishen::ConversionState st{};
    st.asciiMode = m_editState.IsAscii() || IsSecureMode();
    st.fullWidth = m_editState.IsFullWidth();
    st.asciiPunct = m_editState.IsAsciiPunct();
    WriteCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
                        st.asciiMode ? 0 : 1, source);
    WriteCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                        taishen::ComputeConversionMode(st), source);
    pMgr->Release();
}

void CTextService::ApplyExternalAsciiMode(bool wantAscii,
                                          bool syncOpenClose,
                                          bool syncConv,
                                          bool refreshLangBar)
{
    if (wantAscii && (m_editState.HasBuffer() || m_editState.inCompose)) {
        if (m_pFocusContext != nullptr && m_composition.IsActive()) {
            RunCompositionOp(m_pFocusContext, CEditSessionComposition::Op::Commit, "");
        }
        SendRemoteResetCommit();
        ClearRemoteState();
        HideCandidateUi();
    }
    m_editState.SetAscii(wantAscii);
    if (IsThreadHoldingFocus()) {
        taishen::AppStateSetAsciiRemote(wantAscii);
    }

    if (m_pThreadMgr != nullptr && (syncOpenClose || syncConv)) {
        ITfCompartmentMgr* pMgr = nullptr;
        if (SUCCEEDED(m_pThreadMgr->QueryInterface(
                IID_ITfCompartmentMgr, reinterpret_cast<void**>(&pMgr))) &&
            pMgr != nullptr) {
            ScopedBoolFlag guard(m_updatingCompartments);
            taishen::ConversionState st{};
            st.asciiMode = m_editState.IsAscii() || IsSecureMode();
            st.fullWidth = m_editState.IsFullWidth();
            st.asciiPunct = m_editState.IsAsciiPunct();
            if (syncOpenClose) {
                WriteCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
                                    st.asciiMode ? 0 : 1, "OnChangeSync");
            }
            if (syncConv) {
                WriteCompartmentInt(
                    pMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
                    taishen::ComputeConversionMode(st), "OnChangeSync");
            }
            pMgr->Release();
        }
    }
    if (refreshLangBar) {
        RefreshLangBarItem();
    }
}

STDMETHODIMP CTextService::OnChange(REFGUID rguid)
{
    if (m_updatingCompartments || !m_fActive || m_pThreadMgr == nullptr ||
        IsSecureMode()) {
        return S_OK;
    }
    const bool activeTip = IsTaishenActiveKeyboardTip();
    ITfCompartmentMgr* pMgr = nullptr;
    if (FAILED(m_pThreadMgr->QueryInterface(
            IID_ITfCompartmentMgr, reinterpret_cast<void**>(&pMgr))) ||
        pMgr == nullptr) {
        return S_OK;
    }

    LONG incomingVal = 0;
    const bool hasVal = GetCompartmentInt(pMgr, rguid, incomingVal);
    if (ShouldEmitImeStateLog()) {
        taishen::ForceLog(
            std::string("[IMESTATE] OnChange pid=") +
            std::to_string(GetCurrentProcessId()) +
            " tid=" + std::to_string(GetCurrentThreadId()) +
            " focus=" + (IsThreadHoldingFocus() ? "1" : "0") +
            " fg=" + FormatFgOwner() +
            " guid=" + CompartmentGuidTag(rguid) +
            " val=" + (hasVal ? std::to_string(incomingVal) : std::string("empty")) +
            " activeTip=" + (activeTip ? "1" : "0"));
    }
    if (!activeTip) {
        pMgr->Release();
        return S_OK;
    }

    // OnChange 只更新内部状态，绝不在此回调内写 Compartment / 刷新语言栏：
    // SetValue 与 ITfLangBarItemSink::OnUpdate 都可能在 TSF 回调链内重入，
    // 两个 TIP 的 OnChange 互相回写时 ctfmon 会空转（CPU 狂飙）并令输入法切换卡死。
    if (IsEqualGUID(rguid, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)) {
        if (hasVal) {
            ApplyExternalAsciiMode(incomingVal == 0, false, false, false);
            // 不在此回调内写 Compartment：登记待同步，由通知窗消息（PostMessage，
            // TSF 回调链之外）执行 SyncCompartmentsFromState 回写；OnKeyDown/OnSetFocus
            // 仍作为双保险提前落地。切换输入法时没有按键/焦点回调，必须靠消息循环兜底，
            // 否则 OPENCLOSE/CONVERSION 失配（如 0/1）会残留给下一个输入法。
            m_pendingCompartmentSync = true;
            ScheduleCompartmentSync();
            ScheduleRefreshLangBarItem();
        }
    } else if (IsEqualGUID(rguid, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION)) {
        if (hasVal) {
            taishen::ConversionState cur{};
            cur.asciiMode = m_editState.IsAscii();
            cur.fullWidth = m_editState.IsFullWidth();
            cur.asciiPunct = m_editState.IsAsciiPunct();
            const taishen::ConversionState next =
                taishen::ApplyExternalConversionMode(incomingVal, cur);
            m_editState.SetFullWidth(next.fullWidth);
            m_editState.SetAsciiPunct(next.asciiPunct);
            m_appCfg.ascii_punct = next.asciiPunct;
            ApplyExternalAsciiMode(next.asciiMode, false, false, false);
            m_pendingCompartmentSync = true;
            ScheduleCompartmentSync();
            ScheduleRefreshLangBarItem();
        }
    }

    pMgr->Release();
    return S_OK;
}

bool CTextService::IsContextKeyboardDisabled(ITfContext* pic) const
{
    if (pic == nullptr) {
        return false;
    }
    ITfCompartmentMgr* pMgr = nullptr;
    if (FAILED(pic->QueryInterface(
            IID_ITfCompartmentMgr, reinterpret_cast<void**>(&pMgr))) ||
        pMgr == nullptr) {
        return false;
    }
    LONG val = 0;
    const bool disabled =
        (GetCompartmentInt(pMgr, GUID_COMPARTMENT_KEYBOARD_DISABLED, val) &&
         val != 0) ||
        (GetCompartmentInt(pMgr, GUID_COMPARTMENT_EMPTYCONTEXT, val) && val != 0);
    pMgr->Release();
    return disabled;
}

void CTextService::QueryContextInputScope(ITfContext* pic)
{
    if (pic == nullptr || !m_fActive) {
        m_inputScopeAscii = false;
        m_lastInputScopeContext = nullptr;
        return;
    }
    const bool passwordStyle = HasPasswordWindowStyle(GetFocus());
    auto* session = new (std::nothrow)
        CEditSessionInputScope(this, pic, passwordStyle);
    if (session == nullptr) {
        return;
    }
    const DWORD flags = taishen::IsAppContainerProcess()
                            ? (TF_ES_ASYNC | TF_ES_READ)
                            : (TF_ES_ASYNCDONTCARE | TF_ES_READ);
    HRESULT hrSession = E_FAIL;
    const HRESULT hr = pic->RequestEditSession(m_tid, session, flags, &hrSession);
    session->Release();
    if (FAILED(hr)) {
        OnInputScopeResolved(pic, passwordStyle);
    }
}

void CTextService::OnInputScopeResolved(ITfContext* pic, bool asciiRequired)
{
    if (m_pFocusContext != nullptr && pic != nullptr && pic != m_pFocusContext) {
        return;
    }
    m_lastInputScopeContext = pic;
    const bool prev = m_inputScopeAscii;
    m_inputScopeAscii = asciiRequired;
    if (asciiRequired && (m_editState.HasBuffer() || m_editState.inCompose)) {
        if (m_pFocusContext != nullptr && m_composition.IsActive()) {
            RunCompositionOp(m_pFocusContext, CEditSessionComposition::Op::Commit, "");
        }
        SendRemoteResetCommit();
        ClearRemoteState();
        HideCandidateUi();
    }
    if (prev != asciiRequired) {
        taishen::DebugLog(std::string("InputScope: asciiRequired=") +
                          (asciiRequired ? "1" : "0"));
        // 不在 TSF 编辑会话/回调内同步刷语言栏：延后到通知窗消息循环执行。
        ScheduleRefreshLangBarItem();
    }
}

bool CTextService::IsEffectiveAsciiMode() const
{
    return m_editState.IsAscii() || m_inputScopeAscii || IsSecureMode();
}
