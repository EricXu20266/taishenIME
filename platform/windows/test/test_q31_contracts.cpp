/// Q3.1 TSF 契约补全综合自动化测试
///
/// 覆盖 5 项契约与关联路径：
///   1. 纯逻辑单测（InputScope / ConversionMode 1025↔0 / ActivateEx dwFlags / Reconvert）
///   2. 真实 taishen_ime.dll COM 实例化与 QueryInterface / GetFunction 校验
///   3. 模拟 COM TSF 宿主交互（SecureMode/COMLess、Compartment 双向同步、IS_PASSWORD、Reconversion）
///   4. Rust engine_reconvert FFI + render_ipc.h reconvert JSON 协议往返
///   5. CCandidateWindow UIA Provider（Root/Item 结构、ISelectionProvider、Select 选词）

#include <windows.h>
#include <UIAutomation.h>
#include <ctffunc.h>
#include <inputscope.h>
#include <msctf.h>

#include <cstdio>
#include <map>
#include <string>
#include <vector>

#include "candidate_window.h"
#include "ime_ids.h"
#include "render_ipc.h"
#include "runtime_bridge.h"
#include "tsf_contracts.h"

namespace {

int g_fails = 0;

void Check(bool ok, const char* msg)
{
    if (!ok) {
        std::printf("[FAIL] %s\n", msg);
        ++g_fails;
    }
}

struct GuidLess {
    bool operator()(const GUID& a, const GUID& b) const
    {
        return memcmp(&a, &b, sizeof(GUID)) < 0;
    }
};

// ---------------------------------------------------------------------------
// Mock TSF COM 宿主环境
// ---------------------------------------------------------------------------

class MockInputScope final : public ITfInputScope {
public:
    explicit MockInputScope(InputScope s) : m_cRef(1), m_scope(s) {}
    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfInputScope)) {
            *ppv = static_cast<ITfInputScope*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }
    STDMETHODIMP GetInputScopes(InputScope** pprg, UINT* pc) override
    {
        if (!pprg || !pc) return E_POINTER;
        auto* arr = static_cast<InputScope*>(CoTaskMemAlloc(sizeof(InputScope)));
        *arr = m_scope;
        *pprg = arr;
        *pc = 1;
        return S_OK;
    }
    STDMETHODIMP GetPhrase(BSTR**, UINT* pc) override { if (pc) *pc = 0; return E_NOTIMPL; }
    STDMETHODIMP GetRegularExpression(BSTR*) override { return E_NOTIMPL; }
    STDMETHODIMP GetSRGS(BSTR*) override { return E_NOTIMPL; }
    STDMETHODIMP GetXML(BSTR*) override { return E_NOTIMPL; }

private:
    LONG m_cRef;
    InputScope m_scope;
};

class MockRange final : public ITfRange {
public:
    MockRange(ITfContext* ctx, std::wstring text)
        : m_cRef(1), m_ctx(ctx), m_text(std::move(text))
    {
    }
    const std::wstring& Text() const { return m_text; }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfRange)) {
            *ppv = static_cast<ITfRange*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }
    STDMETHODIMP GetText(TfEditCookie, DWORD, WCHAR* pch, ULONG cchMax, ULONG* pcch) override
    {
        ULONG n = static_cast<ULONG>(m_text.size());
        if (n > cchMax) n = cchMax;
        if (pch && n > 0) wmemcpy(pch, m_text.c_str(), n);
        if (pcch) *pcch = n;
        return S_OK;
    }
    STDMETHODIMP SetText(TfEditCookie, DWORD, const WCHAR* pch, LONG cch) override
    {
        if (cch < 0 || !pch) m_text.clear();
        else m_text.assign(pch, static_cast<size_t>(cch));
        return S_OK;
    }
    STDMETHODIMP GetFormattedText(TfEditCookie, IDataObject**) override { return E_NOTIMPL; }
    STDMETHODIMP GetEmbedded(TfEditCookie, REFGUID, REFIID, IUnknown**) override { return E_NOTIMPL; }
    STDMETHODIMP InsertEmbedded(TfEditCookie, DWORD, IDataObject*) override { return E_NOTIMPL; }
    STDMETHODIMP ShiftStart(TfEditCookie, LONG, LONG* pc, const TF_HALTCOND*) override { if (pc) *pc = 0; return S_OK; }
    STDMETHODIMP ShiftEnd(TfEditCookie, LONG, LONG* pc, const TF_HALTCOND*) override { if (pc) *pc = 0; return S_OK; }
    STDMETHODIMP ShiftStartToRange(TfEditCookie, ITfRange*, TfAnchor) override { return S_OK; }
    STDMETHODIMP ShiftEndToRange(TfEditCookie, ITfRange*, TfAnchor) override { return S_OK; }
    STDMETHODIMP ShiftStartRegion(TfEditCookie, TfShiftDir, BOOL*) override { return S_OK; }
    STDMETHODIMP ShiftEndRegion(TfEditCookie, TfShiftDir, BOOL*) override { return S_OK; }
    STDMETHODIMP IsEmpty(TfEditCookie, BOOL* pf) override { if (pf) *pf = m_text.empty() ? TRUE : FALSE; return S_OK; }
    STDMETHODIMP Collapse(TfEditCookie, TfAnchor) override { return S_OK; }
    STDMETHODIMP IsEqualStart(TfEditCookie, ITfRange*, TfAnchor, BOOL* pf) override { if (pf) *pf = TRUE; return S_OK; }
    STDMETHODIMP IsEqualEnd(TfEditCookie, ITfRange*, TfAnchor, BOOL* pf) override { if (pf) *pf = TRUE; return S_OK; }
    STDMETHODIMP CompareStart(TfEditCookie, ITfRange*, TfAnchor, LONG* pl) override { if (pl) *pl = 0; return S_OK; }
    STDMETHODIMP CompareEnd(TfEditCookie, ITfRange*, TfAnchor, LONG* pl) override { if (pl) *pl = 0; return S_OK; }
    STDMETHODIMP AdjustForInsert(TfEditCookie, ULONG, BOOL* pf) override { if (pf) *pf = TRUE; return S_OK; }
    STDMETHODIMP GetGravity(TfGravity* ps, TfGravity* pe) override { if (ps) *ps = TF_GRAVITY_BACKWARD; if (pe) *pe = TF_GRAVITY_FORWARD; return S_OK; }
    STDMETHODIMP SetGravity(TfEditCookie, TfGravity, TfGravity) override { return S_OK; }
    STDMETHODIMP Clone(ITfRange** ppClone) override
    {
        if (!ppClone) return E_POINTER;
        *ppClone = new MockRange(m_ctx, m_text);
        return S_OK;
    }
    STDMETHODIMP GetContext(ITfContext** ppCtx) override
    {
        if (!ppCtx) return E_POINTER;
        *ppCtx = m_ctx;
        if (m_ctx) m_ctx->AddRef();
        return S_OK;
    }

private:
    LONG m_cRef;
    ITfContext* m_ctx;
    std::wstring m_text;
};

class MockProperty final : public ITfProperty {
public:
    MockProperty(ITfContext* ctx, InputScope scope)
        : m_cRef(1), m_ctx(ctx), m_scope(scope)
    {
    }
    void SetScope(InputScope s) { m_scope = s; }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) ||
            IsEqualIID(riid, IID_ITfReadOnlyProperty) ||
            IsEqualIID(riid, IID_ITfProperty)) {
            *ppv = static_cast<ITfProperty*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }
    STDMETHODIMP GetType(GUID* pg) override { if (pg) *pg = taishen::kGuidPropInputScope; return S_OK; }
    STDMETHODIMP EnumRanges(TfEditCookie, IEnumTfRanges**, ITfRange*) override { return E_NOTIMPL; }
    STDMETHODIMP GetValue(TfEditCookie, ITfRange*, VARIANT* pv) override
    {
        if (!pv) return E_POINTER;
        VariantInit(pv);
        pv->vt = VT_UNKNOWN;
        pv->punkVal = new MockInputScope(m_scope);
        return S_OK;
    }
    STDMETHODIMP GetContext(ITfContext** ppCtx) override
    {
        if (!ppCtx) return E_POINTER;
        *ppCtx = m_ctx;
        if (m_ctx) m_ctx->AddRef();
        return S_OK;
    }
    STDMETHODIMP FindRange(TfEditCookie, ITfRange*, ITfRange**, TfAnchor) override { return E_NOTIMPL; }
    STDMETHODIMP SetValueStore(TfEditCookie, ITfRange*, ITfPropertyStore*) override { return E_NOTIMPL; }
    STDMETHODIMP SetValue(TfEditCookie, ITfRange*, const VARIANT*) override { return E_NOTIMPL; }
    STDMETHODIMP Clear(TfEditCookie, ITfRange*) override { return E_NOTIMPL; }

private:
    LONG m_cRef;
    ITfContext* m_ctx;
    InputScope m_scope;
};

class MockCompartment final : public ITfCompartment, public ITfSource {
public:
    explicit MockCompartment(REFGUID guid) : m_cRef(1), m_guid(guid)
    {
        VariantInit(&m_val);
    }
    ~MockCompartment()
    {
        for (auto& kv : m_sinks) kv.second->Release();
        VariantClear(&m_val);
    }

    size_t SinkCount() const { return m_sinks.size(); }
    int SetCount() const { return m_setCount; }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfCompartment)) {
            *ppv = static_cast<ITfCompartment*>(this);
        } else if (IsEqualIID(riid, IID_ITfSource)) {
            *ppv = static_cast<ITfSource*>(this);
        } else {
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }

    STDMETHODIMP SetValue(TfClientId, const VARIANT* pv) override
    {
        if (!pv) return E_POINTER;
        ++m_setCount;
        VariantClear(&m_val);
        VariantCopy(&m_val, pv);
        auto copy = m_sinks;
        for (auto& kv : copy) {
            kv.second->OnChange(m_guid);
        }
        return S_OK;
    }
    STDMETHODIMP GetValue(VARIANT* pv) override
    {
        if (!pv) return E_POINTER;
        VariantInit(pv);
        return VariantCopy(pv, &m_val);
    }

    STDMETHODIMP AdviseSink(REFIID riid, IUnknown* punk, DWORD* pdwCookie) override
    {
        if (!punk || !pdwCookie) return E_POINTER;
        if (!IsEqualIID(riid, IID_ITfCompartmentEventSink)) return E_INVALIDARG;
        ITfCompartmentEventSink* sink = nullptr;
        if (FAILED(punk->QueryInterface(IID_ITfCompartmentEventSink,
                                        reinterpret_cast<void**>(&sink)))) {
            return E_NOINTERFACE;
        }
        DWORD cookie = ++m_nextCookie;
        m_sinks[cookie] = sink;
        *pdwCookie = cookie;
        return S_OK;
    }
    STDMETHODIMP UnadviseSink(DWORD dwCookie) override
    {
        auto it = m_sinks.find(dwCookie);
        if (it == m_sinks.end()) return E_INVALIDARG;
        it->second->Release();
        m_sinks.erase(it);
        return S_OK;
    }

private:
    LONG m_cRef;
    GUID m_guid;
    VARIANT m_val;
    DWORD m_nextCookie = 0;
    int m_setCount = 0;
    std::map<DWORD, ITfCompartmentEventSink*> m_sinks;
};

class MockCompartmentStore {
public:
    ~MockCompartmentStore()
    {
        for (auto& kv : m_map) kv.second->Release();
    }
    MockCompartment* Get(REFGUID rguid)
    {
        auto it = m_map.find(rguid);
        if (it == m_map.end()) {
            auto* c = new MockCompartment(rguid);
            m_map[rguid] = c;
            it = m_map.find(rguid);
        }
        it->second->AddRef();
        return it->second;
    }
    MockCompartment* Find(REFGUID rguid) const
    {
        auto it = m_map.find(rguid);
        return it == m_map.end() ? nullptr : it->second;
    }

private:
    std::map<GUID, MockCompartment*, GuidLess> m_map;
};

class MockComposition final : public ITfComposition {
public:
    MockComposition(MockRange* range, int* endCount)
        : m_cRef(1), m_range(range), m_endCount(endCount)
    {
        if (m_range) m_range->AddRef();
    }
    ~MockComposition()
    {
        if (m_range) m_range->Release();
    }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfComposition)) {
            *ppv = static_cast<ITfComposition*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }

    STDMETHODIMP GetRange(ITfRange** ppRange) override
    {
        if (!ppRange) return E_POINTER;
        *ppRange = m_range;
        if (m_range) m_range->AddRef();
        return m_range ? S_OK : E_FAIL;
    }
    STDMETHODIMP ShiftStart(TfEditCookie, ITfRange*) override { return S_OK; }
    STDMETHODIMP ShiftEnd(TfEditCookie, ITfRange*) override { return S_OK; }
    STDMETHODIMP EndComposition(TfEditCookie) override
    {
        if (m_endCount) {
            ++(*m_endCount);
        }
        return S_OK;
    }

private:
    LONG m_cRef;
    MockRange* m_range;
    int* m_endCount;
};

class MockContext final : public ITfContext,
                          public ITfCompartmentMgr,
                          public ITfContextComposition {
public:
    explicit MockContext(InputScope scope)
        : m_cRef(1), m_range(new MockRange(this, L"")),
          m_prop(new MockProperty(this, scope))
    {
    }
    ~MockContext()
    {
        m_range->Release();
        m_prop->Release();
    }
    void SetScope(InputScope s) { m_prop->SetScope(s); }
    MockCompartment* Compartment(REFGUID g) { return m_comps.Get(g); }
    MockRange* Range() const { return m_range; }
    int CompEndCount() const { return m_compEndCount; }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfContext)) {
            *ppv = static_cast<ITfContext*>(this);
        } else if (IsEqualIID(riid, IID_ITfCompartmentMgr)) {
            *ppv = static_cast<ITfCompartmentMgr*>(this);
        } else if (IsEqualIID(riid, IID_ITfContextComposition)) {
            *ppv = static_cast<ITfContextComposition*>(this);
        } else {
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }

    STDMETHODIMP RequestEditSession(TfClientId, ITfEditSession* pes,
                                    DWORD, HRESULT* phrSession) override
    {
        if (!pes || !phrSession) return E_POINTER;
        *phrSession = pes->DoEditSession(1);
        return S_OK;
    }
    STDMETHODIMP InWriteSession(TfClientId, BOOL* pf) override { if (pf) *pf = FALSE; return S_OK; }
    STDMETHODIMP GetSelection(TfEditCookie, ULONG, ULONG ulCount, TF_SELECTION* pSel, ULONG* pc) override
    {
        if (!pSel || !pc || ulCount == 0) return E_INVALIDARG;
        pSel[0].range = m_range;
        m_range->AddRef();
        pSel[0].style.ase = TF_AE_NONE;
        pSel[0].style.fInterimChar = FALSE;
        *pc = 1;
        return S_OK;
    }
    STDMETHODIMP SetSelection(TfEditCookie, ULONG, const TF_SELECTION*) override { return S_OK; }
    STDMETHODIMP GetStart(TfEditCookie, ITfRange** pp) override { if (!pp) return E_POINTER; *pp = m_range; m_range->AddRef(); return S_OK; }
    STDMETHODIMP GetEnd(TfEditCookie, ITfRange** pp) override { if (!pp) return E_POINTER; *pp = m_range; m_range->AddRef(); return S_OK; }
    STDMETHODIMP GetActiveView(ITfContextView** pp) override { if (pp) *pp = nullptr; return E_FAIL; }
    STDMETHODIMP EnumViews(IEnumTfContextViews**) override { return E_NOTIMPL; }
    STDMETHODIMP GetStatus(TF_STATUS* pdcs) override { if (pdcs) *pdcs = {}; return S_OK; }
    STDMETHODIMP GetProperty(REFGUID guidProp, ITfProperty** ppProp) override
    {
        if (!ppProp) return E_POINTER;
        *ppProp = nullptr;
        if (IsEqualGUID(guidProp, taishen::kGuidPropInputScope)) {
            *ppProp = m_prop;
            m_prop->AddRef();
            return S_OK;
        }
        return E_FAIL;
    }
    STDMETHODIMP GetAppProperty(REFGUID, ITfReadOnlyProperty**) override { return E_NOTIMPL; }
    STDMETHODIMP TrackProperties(const GUID**, ULONG, const GUID**, ULONG, ITfReadOnlyProperty**) override { return E_NOTIMPL; }
    STDMETHODIMP EnumProperties(IEnumTfProperties**) override { return E_NOTIMPL; }
    STDMETHODIMP GetDocumentMgr(ITfDocumentMgr**) override { return E_NOTIMPL; }
    STDMETHODIMP CreateRangeBackup(TfEditCookie, ITfRange*, ITfRangeBackup**) override { return E_NOTIMPL; }

    STDMETHODIMP GetCompartment(REFGUID rguid, ITfCompartment** ppcomp) override
    {
        if (!ppcomp) return E_POINTER;
        *ppcomp = m_comps.Get(rguid);
        return S_OK;
    }
    STDMETHODIMP ClearCompartment(TfClientId, REFGUID) override { return S_OK; }
    STDMETHODIMP EnumCompartments(IEnumGUID**) override { return E_NOTIMPL; }

    // ITfContextComposition
    STDMETHODIMP StartComposition(TfEditCookie, ITfRange*, ITfCompositionSink*,
                                  ITfComposition** ppComposition) override
    {
        if (!ppComposition) return E_POINTER;
        *ppComposition = new MockComposition(m_range, &m_compEndCount);
        return S_OK;
    }
    STDMETHODIMP EnumCompositions(IEnumITfCompositionView**) override { return E_NOTIMPL; }
    STDMETHODIMP FindComposition(TfEditCookie, ITfRange*, IEnumITfCompositionView**) override { return E_NOTIMPL; }
    STDMETHODIMP TakeOwnership(TfEditCookie, ITfCompositionView*, ITfCompositionSink*, ITfComposition**) override { return E_NOTIMPL; }

private:
    LONG m_cRef;
    MockRange* m_range;
    MockProperty* m_prop;
    MockCompartmentStore m_comps;
    int m_compEndCount = 0;
};

class MockDocumentMgr final : public ITfDocumentMgr {
public:
    explicit MockDocumentMgr(MockContext* ctx) : m_cRef(1), m_ctx(ctx)
    {
        if (m_ctx) m_ctx->AddRef();
    }
    ~MockDocumentMgr()
    {
        if (m_ctx) m_ctx->Release();
    }
    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfDocumentMgr)) {
            *ppv = static_cast<ITfDocumentMgr*>(this);
            AddRef();
            return S_OK;
        }
        return E_NOINTERFACE;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }
    STDMETHODIMP CreateContext(TfClientId, DWORD, IUnknown*, ITfContext**, TfEditCookie*) override { return E_NOTIMPL; }
    STDMETHODIMP Push(ITfContext*) override { return S_OK; }
    STDMETHODIMP Pop(DWORD) override { return S_OK; }
    STDMETHODIMP GetTop(ITfContext** ppic) override
    {
        if (!ppic) return E_POINTER;
        *ppic = m_ctx;
        if (m_ctx) m_ctx->AddRef();
        return S_OK;
    }
    STDMETHODIMP GetBase(ITfContext** ppic) override { return GetTop(ppic); }
    STDMETHODIMP EnumContexts(IEnumTfContexts**) override { return E_NOTIMPL; }

private:
    LONG m_cRef;
    MockContext* m_ctx;
};

class MockThreadMgr final : public ITfThreadMgr,
                            public ITfCompartmentMgr,
                            public ITfSource,
                            public ITfSourceSingle,
                            public ITfKeystrokeMgr,
                            public ITfUIElementMgr,
                            public ITfInputProcessorProfileMgr {
public:
    MockThreadMgr()
        : m_cRef(1), m_doc(nullptr), m_funcProv(nullptr), m_keySink(nullptr),
          m_activeUiElement(nullptr), m_lastUiElement(nullptr),
          m_activeProfileClsid(CLSID_TAISHEN_IME)
    {
    }
    ~MockThreadMgr()
    {
        if (m_doc) m_doc->Release();
        if (m_funcProv) m_funcProv->Release();
        if (m_keySink) m_keySink->Release();
        if (m_activeUiElement) m_activeUiElement->Release();
        if (m_lastUiElement) m_lastUiElement->Release();
        for (auto& kv : m_tmSinks) kv.second->Release();
    }
    void SetDocMgr(MockDocumentMgr* d)
    {
        if (m_doc) m_doc->Release();
        m_doc = d;
        if (m_doc) m_doc->AddRef();
    }
    void SetThreadFocus(BOOL f) { m_threadFocus = f; }
    void SetActiveProfileClsid(REFCLSID clsid) { m_activeProfileClsid = clsid; }
    MockCompartment* Compartment(REFGUID g) { return m_comps.Get(g); }
    MockCompartment* FindCompartment(REFGUID g) const { return m_comps.Find(g); }
    ITfFunctionProvider* AdvisedFunctionProvider() const { return m_funcProv; }
    size_t TmSinkCount() const { return m_tmSinks.size(); }
    int UiBeginCount() const { return m_uiBeginCount; }
    int UiUpdateCount() const { return m_uiUpdateCount; }
    int UiEndCount() const { return m_uiEndCount; }
    int UiActiveCount() const { return m_uiActiveCount; }
    UINT LastCandCount() const { return m_lastCandCount; }
    const std::wstring& LastFirstCandidate() const { return m_lastFirstCandidate; }
    bool LastFlagsMatch() const { return m_lastFlagsMatch; }
    bool LastBeginShow() const { return m_lastBeginShow != FALSE; }
    bool LastUpdateValid() const { return m_lastUpdateValid; }
    bool LastEndValid() const { return m_lastEndValid; }
    UINT LastEndCountSnapshot() const { return m_lastEndCountSnapshot; }
    ITfUIElement* RetainLastUiElement() const
    {
        if (m_lastUiElement) m_lastUiElement->AddRef();
        return m_lastUiElement;
    }

    STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv) return E_POINTER;
        *ppv = nullptr;
        if (IsEqualIID(riid, IID_IUnknown) || IsEqualIID(riid, IID_ITfThreadMgr)) {
            *ppv = static_cast<ITfThreadMgr*>(this);
        } else if (IsEqualIID(riid, IID_ITfCompartmentMgr)) {
            *ppv = static_cast<ITfCompartmentMgr*>(this);
        } else if (IsEqualIID(riid, IID_ITfSource)) {
            *ppv = static_cast<ITfSource*>(this);
        } else if (IsEqualIID(riid, IID_ITfSourceSingle)) {
            *ppv = static_cast<ITfSourceSingle*>(this);
        } else if (IsEqualIID(riid, IID_ITfKeystrokeMgr)) {
            *ppv = static_cast<ITfKeystrokeMgr*>(this);
        } else if (IsEqualIID(riid, IID_ITfUIElementMgr)) {
            *ppv = static_cast<ITfUIElementMgr*>(this);
        } else if (IsEqualIID(riid, IID_ITfInputProcessorProfileMgr)) {
            *ppv = static_cast<ITfInputProcessorProfileMgr*>(this);
        } else {
            return E_NOINTERFACE;
        }
        AddRef();
        return S_OK;
    }
    STDMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&m_cRef); }
    STDMETHODIMP_(ULONG) Release() override
    {
        ULONG r = InterlockedDecrement(&m_cRef);
        if (r == 0) delete this;
        return r;
    }

    // ITfThreadMgr
    STDMETHODIMP Activate(TfClientId* ptid) override { if (ptid) *ptid = 1; return S_OK; }
    STDMETHODIMP Deactivate() override { return S_OK; }
    STDMETHODIMP CreateDocumentMgr(ITfDocumentMgr**) override { return E_NOTIMPL; }
    STDMETHODIMP EnumDocumentMgrs(IEnumTfDocumentMgrs**) override { return E_NOTIMPL; }
    STDMETHODIMP GetFocus(ITfDocumentMgr** ppdim) override
    {
        if (!ppdim) return E_POINTER;
        *ppdim = m_doc;
        if (m_doc) m_doc->AddRef();
        return m_doc ? S_OK : S_FALSE;
    }
    STDMETHODIMP SetFocus(ITfDocumentMgr*) override { return S_OK; }
    STDMETHODIMP AssociateFocus(HWND, ITfDocumentMgr*, ITfDocumentMgr**) override { return S_OK; }
    STDMETHODIMP IsThreadFocus(BOOL* pf) override { if (pf) *pf = m_threadFocus; return S_OK; }
    STDMETHODIMP GetFunctionProvider(REFCLSID, ITfFunctionProvider** pp) override
    {
        if (!pp) return E_POINTER;
        *pp = m_funcProv;
        if (m_funcProv) m_funcProv->AddRef();
        return m_funcProv ? S_OK : E_FAIL;
    }
    STDMETHODIMP EnumFunctionProviders(IEnumTfFunctionProviders**) override { return E_NOTIMPL; }
    STDMETHODIMP GetGlobalCompartment(ITfCompartmentMgr** pp) override { return QueryInterface(IID_ITfCompartmentMgr, reinterpret_cast<void**>(pp)); }

    // ITfCompartmentMgr
    STDMETHODIMP GetCompartment(REFGUID rguid, ITfCompartment** ppcomp) override
    {
        if (!ppcomp) return E_POINTER;
        *ppcomp = m_comps.Get(rguid);
        return S_OK;
    }
    STDMETHODIMP ClearCompartment(TfClientId, REFGUID) override { return S_OK; }
    STDMETHODIMP EnumCompartments(IEnumGUID**) override { return E_NOTIMPL; }

    // ITfSource
    STDMETHODIMP AdviseSink(REFIID riid, IUnknown* punk, DWORD* pdwCookie) override
    {
        if (!punk || !pdwCookie) return E_POINTER;
        if (IsEqualIID(riid, IID_ITfThreadMgrEventSink)) {
            punk->AddRef();
            DWORD c = ++m_nextCookie;
            m_tmSinks[c] = punk;
            *pdwCookie = c;
            return S_OK;
        }
        return E_INVALIDARG;
    }
    STDMETHODIMP UnadviseSink(DWORD dwCookie) override
    {
        auto it = m_tmSinks.find(dwCookie);
        if (it == m_tmSinks.end()) return E_INVALIDARG;
        it->second->Release();
        m_tmSinks.erase(it);
        return S_OK;
    }

    // ITfSourceSingle
    STDMETHODIMP AdviseSingleSink(TfClientId, REFIID riid, IUnknown* punk) override
    {
        if (!IsEqualIID(riid, IID_ITfFunctionProvider) || !punk) return E_INVALIDARG;
        if (m_funcProv) m_funcProv->Release();
        return punk->QueryInterface(IID_ITfFunctionProvider,
                                    reinterpret_cast<void**>(&m_funcProv));
    }
    STDMETHODIMP UnadviseSingleSink(TfClientId, REFIID riid) override
    {
        if (IsEqualIID(riid, IID_ITfFunctionProvider) && m_funcProv) {
            m_funcProv->Release();
            m_funcProv = nullptr;
        }
        return S_OK;
    }

    // ITfKeystrokeMgr
    STDMETHODIMP AdviseKeyEventSink(TfClientId, ITfKeyEventSink* pSink, BOOL) override
    {
        if (m_keySink) m_keySink->Release();
        m_keySink = pSink;
        if (m_keySink) m_keySink->AddRef();
        return S_OK;
    }
    STDMETHODIMP UnadviseKeyEventSink(TfClientId) override
    {
        if (m_keySink) { m_keySink->Release(); m_keySink = nullptr; }
        return S_OK;
    }
    STDMETHODIMP GetForeground(CLSID*) override { return E_NOTIMPL; }
    STDMETHODIMP TestKeyDown(WPARAM, LPARAM, BOOL*) override { return E_NOTIMPL; }
    STDMETHODIMP TestKeyUp(WPARAM, LPARAM, BOOL*) override { return E_NOTIMPL; }
    STDMETHODIMP KeyDown(WPARAM, LPARAM, BOOL*) override { return E_NOTIMPL; }
    STDMETHODIMP KeyUp(WPARAM, LPARAM, BOOL*) override { return E_NOTIMPL; }
    STDMETHODIMP GetPreservedKey(ITfContext*, const TF_PRESERVEDKEY*, GUID*) override { return E_NOTIMPL; }
    STDMETHODIMP IsPreservedKey(REFGUID, const TF_PRESERVEDKEY*, BOOL*) override { return E_NOTIMPL; }
    STDMETHODIMP PreserveKey(TfClientId, REFGUID, const TF_PRESERVEDKEY*, const WCHAR*, ULONG) override { return E_NOTIMPL; }
    STDMETHODIMP UnpreserveKey(REFGUID, const TF_PRESERVEDKEY*) override { return E_NOTIMPL; }
    STDMETHODIMP SetPreservedKeyDescription(REFGUID, const WCHAR*, ULONG) override { return E_NOTIMPL; }
    STDMETHODIMP GetPreservedKeyDescription(REFGUID, BSTR*) override { return E_NOTIMPL; }
    STDMETHODIMP SimulatePreservedKey(ITfContext*, REFGUID, BOOL*) override { return E_NOTIMPL; }

    // ITfUIElementMgr
    STDMETHODIMP BeginUIElement(ITfUIElement* pElement, BOOL* pbShow, DWORD* pdwUIElementId) override
    {
        if (!pElement || !pbShow || !pdwUIElementId) return E_POINTER;
        if (m_activeUiElement) {
            m_activeUiElement->Release();
            m_activeUiElement = nullptr;
        }
        *pbShow = FALSE;
        m_lastBeginShow = *pbShow;
        const DWORD id = ++m_nextUiElementId;
        *pdwUIElementId = id;
        m_activeUiElementId = id;
        m_activeUiElement = pElement;
        m_activeUiElement->AddRef();
        if (m_lastUiElement) {
            m_lastUiElement->Release();
        }
        m_lastUiElement = pElement;
        m_lastUiElement->AddRef();
        ++m_uiBeginCount;
        ++m_uiActiveCount;

        ITfCandidateListUIElement* pCand = nullptr;
        if (SUCCEEDED(pElement->QueryInterface(IID_ITfCandidateListUIElement,
                                               reinterpret_cast<void**>(&pCand))) && pCand) {
            UINT cnt = 0;
            if (SUCCEEDED(pCand->GetCount(&cnt))) {
                m_lastCandCount = cnt;
            }
            pCand->Release();
        }
        return S_OK;
    }
    STDMETHODIMP UpdateUIElement(DWORD dwUIElementId) override
    {
        ++m_uiUpdateCount;
        if (dwUIElementId != m_activeUiElementId || !m_activeUiElement) {
            m_lastUpdateValid = false;
            return E_INVALIDARG;
        }
        ITfCandidateListUIElement* pCand = nullptr;
        if (SUCCEEDED(m_activeUiElement->QueryInterface(IID_ITfCandidateListUIElement,
                                                        reinterpret_cast<void**>(&pCand))) && pCand) {
            DWORD flags1 = 0;
            DWORD flags2 = 0;
            const HRESULT hr1 = pCand->GetUpdatedFlags(&flags1);
            const HRESULT hr2 = pCand->GetUpdatedFlags(&flags2);
            if (FAILED(hr1) || FAILED(hr2) || flags1 == 0 || flags1 != flags2) {
                m_lastFlagsMatch = false;
            }
            UINT cnt = 0;
            if (SUCCEEDED(pCand->GetCount(&cnt))) {
                m_lastCandCount = cnt;
            }
            BSTR first = nullptr;
            if (cnt > 0 && SUCCEEDED(pCand->GetString(0, &first)) && first != nullptr) {
                m_lastFirstCandidate.assign(first, SysStringLen(first));
                SysFreeString(first);
            } else {
                m_lastFirstCandidate.clear();
            }
            pCand->Release();
        }
        return S_OK;
    }
    STDMETHODIMP EndUIElement(DWORD dwUIElementId) override
    {
        ++m_uiEndCount;
        if (dwUIElementId != m_activeUiElementId || m_uiActiveCount <= 0 || !m_activeUiElement) {
            m_lastEndValid = false;
            return E_INVALIDARG;
        }
        ITfCandidateListUIElement* pCand = nullptr;
        if (SUCCEEDED(m_activeUiElement->QueryInterface(IID_ITfCandidateListUIElement,
                                                        reinterpret_cast<void**>(&pCand))) && pCand) {
            UINT cnt = 999;
            if (SUCCEEDED(pCand->GetCount(&cnt))) {
                m_lastEndCountSnapshot = cnt;
            } else {
                m_lastEndCountSnapshot = 999;
            }
            pCand->Release();
        }
        --m_uiActiveCount;
        m_activeUiElement->Release();
        m_activeUiElement = nullptr;
        m_activeUiElementId = 0;
        return S_OK;
    }
    STDMETHODIMP GetUIElement(DWORD dwUIElementId, ITfUIElement** ppElement) override
    {
        if (!ppElement) return E_POINTER;
        *ppElement = nullptr;
        if (dwUIElementId == m_activeUiElementId && m_activeUiElement) {
            *ppElement = m_activeUiElement;
            m_activeUiElement->AddRef();
            return S_OK;
        }
        return E_INVALIDARG;
    }
    STDMETHODIMP EnumUIElements(IEnumTfUIElements**) override { return E_NOTIMPL; }

    // ITfInputProcessorProfileMgr
    STDMETHODIMP ActivateProfile(DWORD, LANGID, REFCLSID, REFGUID, HKL, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP DeactivateProfile(DWORD, LANGID, REFCLSID, REFGUID, HKL, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP GetProfile(DWORD, LANGID, REFCLSID, REFGUID, HKL, TF_INPUTPROCESSORPROFILE*) override { return E_NOTIMPL; }
    STDMETHODIMP EnumProfiles(LANGID, IEnumTfInputProcessorProfiles**) override { return E_NOTIMPL; }
    STDMETHODIMP ReleaseInputProcessor(REFCLSID, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP RegisterProfile(REFCLSID, LANGID, REFGUID, const WCHAR*, ULONG, const WCHAR*, ULONG, ULONG, HKL, DWORD, BOOL, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP UnregisterProfile(REFCLSID, LANGID, REFGUID, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP GetActiveProfile(REFGUID /*catid*/, TF_INPUTPROCESSORPROFILE* pProfile) override
    {
        if (!pProfile) return E_POINTER;
        ZeroMemory(pProfile, sizeof(*pProfile));
        pProfile->dwProfileType = TF_PROFILETYPE_INPUTPROCESSOR;
        pProfile->clsid = m_activeProfileClsid;
        return S_OK;
    }

private:
    LONG m_cRef;
    MockDocumentMgr* m_doc;
    MockCompartmentStore m_comps;
    DWORD m_nextCookie = 0;
    std::map<DWORD, IUnknown*> m_tmSinks;
    ITfFunctionProvider* m_funcProv;
    ITfKeyEventSink* m_keySink;
    ITfUIElement* m_activeUiElement;
    ITfUIElement* m_lastUiElement;
    CLSID m_activeProfileClsid;
    BOOL m_threadFocus = TRUE;
    DWORD m_nextUiElementId = 0;
    DWORD m_activeUiElementId = 0;
    int m_uiBeginCount = 0;
    int m_uiUpdateCount = 0;
    int m_uiEndCount = 0;
    int m_uiActiveCount = 0;
    UINT m_lastCandCount = 0;
    std::wstring m_lastFirstCandidate;
    bool m_lastFlagsMatch = true;
    BOOL m_lastBeginShow = TRUE;
    bool m_lastUpdateValid = true;
    bool m_lastEndValid = true;
    UINT m_lastEndCountSnapshot = 0;
};

LONG ReadCompInt(MockCompartment* comp, LONG fallback = -1)
{
    if (!comp) return fallback;
    VARIANT v;
    VariantInit(&v);
    LONG out = fallback;
    if (SUCCEEDED(comp->GetValue(&v)) && v.vt == VT_I4) {
        out = v.lVal;
    }
    VariantClear(&v);
    return out;
}

void WriteCompInt(MockCompartment* comp, LONG val)
{
    VARIANT v;
    VariantInit(&v);
    v.vt = VT_I4;
    v.lVal = val;
    comp->SetValue(99, &v);
    VariantClear(&v);
}

std::wstring GetCurrentExeDir()
{
    wchar_t path[MAX_PATH] = {0};
    const DWORD len = GetModuleFileNameW(nullptr, path, MAX_PATH);
    std::wstring s(path, len);
    const size_t slash = s.find_last_of(L"\\/");
    return (slash != std::wstring::npos) ? s.substr(0, slash + 1) : L"";
}

bool WaitForServerDictReady(const std::wstring& pipeName, DWORD maxWaitMs)
{
    const ULONGLONG deadline = GetTickCount64() + maxWaitMs;
    while (GetTickCount64() <= deadline) {
        HANDLE hPipe = CreateFileW(
            pipeName.c_str(),
            GENERIC_READ | GENERIC_WRITE,
            0, nullptr, OPEN_EXISTING, 0, nullptr);
        if (hPipe != INVALID_HANDLE_VALUE) {
            const std::string ping = taishen::ipc::EncodePingCommand(0, GetCurrentProcessId());
            std::string reply;
            taishen::ipc::PongInfo pong;
            const bool ok = taishen::ipc::WritePipeFrame(hPipe, ping) &&
                            taishen::ipc::ReadPipeFrame(hPipe, reply) &&
                            taishen::ipc::DecodePong(reply, pong) &&
                            pong.ok && pong.dictReady;
            CloseHandle(hPipe);
            if (ok) {
                return true;
            }
        } else if (GetLastError() == ERROR_PIPE_BUSY) {
            WaitNamedPipeW(pipeName.c_str(), 50);
        }
        Sleep(25);
    }
    return false;
}

void TestStep1PureHelpers()
{
    Check(taishen::IsAsciiRequiredInputScope(IS_PASSWORD), "IS_PASSWORD -> ascii");
    Check(taishen::IsAsciiRequiredInputScope(IS_NUMERIC_PASSWORD), "IS_NUMERIC_PASSWORD -> ascii");
    Check(taishen::IsAsciiRequiredInputScope(IS_ALPHANUMERIC_PIN), "IS_ALPHANUMERIC_PIN -> ascii");
    Check(!taishen::IsAsciiRequiredInputScope(IS_DEFAULT), "IS_DEFAULT keeps CN");
    Check(!taishen::IsAsciiRequiredInputScope(IS_URL), "IS_URL keeps CN");
    Check(!taishen::IsAsciiRequiredInputScope(IS_SEARCH), "IS_SEARCH keeps CN");

    Check(taishen::ComputeConversionMode({ false, false, false }) == 1025, "CN default = 1025");
    Check(taishen::ComputeConversionMode({ true, false, false }) == 0, "EN default = 0");

    const auto after0 = taishen::ApplyExternalConversionMode(0, { false, false, false });
    Check(after0.asciiMode && !after0.asciiPunct, "im-select 0 preserves asciiPunct");
    const auto after1025 = taishen::ApplyExternalConversionMode(1025, after0);
    Check(!after1025.asciiMode && !after1025.asciiPunct, "im-select 1025 returns CN + punct");
    const auto noSym = taishen::ApplyExternalConversionMode(TF_CONVERSIONMODE_NATIVE, after1025);
    Check(!noSym.asciiMode && noSym.asciiPunct, "toggling SYMBOL off sets asciiPunct");

    Check(taishen::IsSecureActivateFlags(TF_TMAE_SECUREMODE), "secure flag");
    Check(taishen::IsUiElementOnlyActivateFlags(TF_TMAE_UIELEMENTENABLEDONLY), "uielement flag");
    Check(taishen::IsComlessActivateFlags(TF_TMAE_COMLESS), "comless flag");
    Check(taishen::IsConvertibleReconvertText(L"你好"), "CN convertible");
    Check(!taishen::IsConvertibleReconvertText(L"hello"), "EN not convertible");
    std::printf("STEP1 Pure Helpers OK\n");
}

void TestStep2And3ComContracts()
{
    const std::wstring dir = GetCurrentExeDir();
    const std::wstring serverExe = dir + L"taishen_server.exe";
    const std::wstring testPipe =
        L"\\\\.\\pipe\\taishen-ime-test-q31-" + std::to_wstring(GetCurrentProcessId());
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
            Sleep(120);
        }
    }
    struct ServerGuard {
        HANDLE& proc;
        ~ServerGuard()
        {
            if (proc != nullptr) {
                TerminateProcess(proc, 0);
                WaitForSingleObject(proc, 2000);
                CloseHandle(proc);
                proc = nullptr;
            }
            SetEnvironmentVariableW(L"TAISHEN_TEST_PIPE_NAME", nullptr);
        }
    } serverGuard{spawnedServer};

    HMODULE hDll = LoadLibraryW(L"taishen_ime.dll");
    Check(hDll != nullptr, "LoadLibraryW(taishen_ime.dll)");
    if (!hDll) return;

    using FnGetClass = HRESULT(STDAPICALLTYPE*)(REFCLSID, REFIID, LPVOID*);
    auto pGetClass = reinterpret_cast<FnGetClass>(GetProcAddress(hDll, "DllGetClassObject"));
    Check(pGetClass != nullptr, "DllGetClassObject resolved");
    if (!pGetClass) { FreeLibrary(hDll); return; }

    IClassFactory* pFactory = nullptr;
    Check(SUCCEEDED(pGetClass(CLSID_TAISHEN_IME, IID_IClassFactory,
                              reinterpret_cast<void**>(&pFactory))) && pFactory,
          "DllGetClassObject(CLSID_TAISHEN_IME)");
    if (!pFactory) { FreeLibrary(hDll); return; }

    // A) ActivateEx(TF_TMAE_SECUREMODE | TF_TMAE_COMLESS)
    {
        ITfTextInputProcessorEx* pTip = nullptr;
        Check(SUCCEEDED(pFactory->CreateInstance(nullptr, IID_ITfTextInputProcessorEx,
                                                 reinterpret_cast<void**>(&pTip))),
              "CreateInstance ITfTextInputProcessorEx");

        ITfCompartmentEventSink* pCompSink = nullptr;
        ITfFunctionProvider* pFuncProv = nullptr;
        Check(SUCCEEDED(pTip->QueryInterface(IID_ITfCompartmentEventSink,
                                             reinterpret_cast<void**>(&pCompSink))) && pCompSink,
              "QI ITfCompartmentEventSink");
        Check(SUCCEEDED(pTip->QueryInterface(IID_ITfFunctionProvider,
                                             reinterpret_cast<void**>(&pFuncProv))) && pFuncProv,
              "QI ITfFunctionProvider");
        if (pCompSink) pCompSink->Release();
        if (pFuncProv) pFuncProv->Release();

        auto* tm = new MockThreadMgr();
        auto* ctx = new MockContext(IS_DEFAULT);
        auto* doc = new MockDocumentMgr(ctx);
        tm->SetDocMgr(doc);

        Check(SUCCEEDED(pTip->ActivateEx(tm, 7, TF_TMAE_SECUREMODE | TF_TMAE_COMLESS)),
              "ActivateEx(SECUREMODE|COMLESS)");
        ITfKeyEventSink* pKey = nullptr;
        Check(SUCCEEDED(pTip->QueryInterface(IID_ITfKeyEventSink, reinterpret_cast<void**>(&pKey))),
              "QI ITfKeyEventSink");
        BOOL eaten = TRUE;
        Check(SUCCEEDED(pKey->OnTestKeyDown(ctx, 'A', 0, &eaten)) && eaten == FALSE,
              "SecureMode OnTestKeyDown('A') -> FALSE");
        pKey->Release();

        Check(SUCCEEDED(pTip->Deactivate()), "Deactivate after SecureMode");
        auto* oc = tm->FindCompartment(GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        Check(!oc || oc->SinkCount() == 0, "OPENCLOSE sink unadvised");
        Check(tm->TmSinkCount() == 0 && tm->AdvisedFunctionProvider() == nullptr,
              "All TSF sinks cleanly unadvised");

        doc->Release();
        ctx->Release();
        tm->Release();
        pTip->Release();
    }

    // B) Compartment, InputScope, & Reconversion under normal ActivateEx(0)
    {
        ITfTextInputProcessorEx* pTip = nullptr;
        Check(SUCCEEDED(pFactory->CreateInstance(nullptr, IID_ITfTextInputProcessorEx,
                                                 reinterpret_cast<void**>(&pTip))),
              "CreateInstance #2");
        auto* tm = new MockThreadMgr();
        auto* ctx = new MockContext(IS_DEFAULT);
        auto* doc = new MockDocumentMgr(ctx);
        tm->SetDocMgr(doc);

        Check(SUCCEEDED(pTip->ActivateEx(tm, 8, 0)), "ActivateEx(0)");
        MockCompartment* oc = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        MockCompartment* conv = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION);
        Check(ReadCompInt(oc) == 1, "Initial OPENCLOSE == 1");
        Check(ReadCompInt(conv) == 1025, "Initial CONVERSION == 1025");

        // External write CONVERSION=0 (im-select 0 -> English)
        // OnChange 只改内部态、不回写另一 Compartment（防 TSF 回调重入 / ctfmon 空转）
        WriteCompInt(conv, 0);
        Check(ReadCompInt(oc) == 1,
              "OnChange(CONVERSION) must not write back OPENCLOSE (no TSF re-entrancy)");
        ITfKeyEventSink* pKey = nullptr;
        ITfThreadMgrEventSink* pTmSink = nullptr;
        pTip->QueryInterface(IID_ITfKeyEventSink, reinterpret_cast<void**>(&pKey));
        pTip->QueryInterface(IID_ITfThreadMgrEventSink, reinterpret_cast<void**>(&pTmSink));
        BOOL eaten = TRUE;
        pKey->OnTestKeyDown(ctx, 'A', 0, &eaten);
        Check(eaten == FALSE, "English compartment OnTestKeyDown('A') -> FALSE");

        // External write CONVERSION=1025 (im-select 1025 -> Chinese)
        WriteCompInt(conv, 1025);
        Check(ReadCompInt(oc) == 1, "OPENCLOSE stays 1 after external CONVERSION=1025");

        // Context GUID_COMPARTMENT_KEYBOARD_DISABLED=1
        MockCompartment* ctxDis = ctx->Compartment(GUID_COMPARTMENT_KEYBOARD_DISABLED);
        WriteCompInt(ctxDis, 1);
        eaten = TRUE;
        pKey->OnTestKeyDown(ctx, 'A', 0, &eaten);
        Check(eaten == FALSE, "Disabled context passes key through");
        ctxDis->Release();
        WriteCompInt(ctxDis = ctx->Compartment(GUID_COMPARTMENT_KEYBOARD_DISABLED), 0);
        ctxDis->Release();

        // Password InputScope on fresh context leaves global OPENCLOSE=1 untouched
        auto* pwCtx = new MockContext(IS_PASSWORD);
        auto* pwDoc = new MockDocumentMgr(pwCtx);
        pTmSink->OnSetFocus(pwDoc, doc);
        eaten = TRUE;
        pKey->OnTestKeyDown(pwCtx, 'A', 0, &eaten);
        Check(eaten == FALSE, "IS_PASSWORD context OnTestKeyDown('A') -> FALSE");
        Check(ReadCompInt(oc) == 1, "Global OPENCLOSE stays 1 during password box");
        pTmSink->OnSetFocus(doc, pwDoc);

        // ITfFnReconversion via advised ITfFunctionProvider
        ITfFunctionProvider* fp = tm->AdvisedFunctionProvider();
        Check(fp != nullptr, "Advised ITfFunctionProvider present");
        if (fp) {
            ITfFnReconversion* pReconv = nullptr;
            Check(SUCCEEDED(fp->GetFunction(GUID_NULL, IID_ITfFnReconversion,
                                            reinterpret_cast<IUnknown**>(&pReconv))) && pReconv,
                  "GetFunction(IID_ITfFnReconversion)");
            if (pReconv) {
                auto* rangeCn = new MockRange(ctx, L"你好");
                auto* rangeEn = new MockRange(ctx, L"hello");
                BOOL convCn = FALSE, convEn = TRUE;
                ITfRange* newRange = nullptr;
                Check(SUCCEEDED(pReconv->QueryRange(rangeCn, &newRange, &convCn)) && convCn == TRUE && newRange != nullptr,
                      "QueryRange CN == TRUE");
                if (newRange) newRange->Release();
                Check(SUCCEEDED(pReconv->QueryRange(rangeEn, nullptr, &convEn)) && convEn == FALSE,
                      "QueryRange EN == FALSE");

                ITfCandidateList* pCandList = nullptr;
                Check(SUCCEEDED(pReconv->GetReconversion(rangeCn, &pCandList)) && pCandList != nullptr,
                      "GetReconversion succeeds");
                if (pCandList) {
                    ULONG cnt = 0;
                    pCandList->GetCandidateNum(&cnt);
                    Check(cnt >= 1, "GetCandidateNum >= 1");
                    Check(SUCCEEDED(pCandList->SetResult(0, CAND_FINALIZED)),
                          "SetResult(0, CAND_FINALIZED)");
                    Check(!rangeCn->Text().empty(), "Range updated after reconvert SetResult");
                    pCandList->Release();
                }
                rangeCn->Release();
                rangeEn->Release();
                pReconv->Release();
            }
        }

        oc->Release();
        conv->Release();
        pwDoc->Release();
        pwCtx->Release();
        pTmSink->Release();
        pKey->Release();
        pTip->Deactivate();
        doc->Release();
        ctx->Release();
        tm->Release();
        pTip->Release();
    }

    // C) UILess 模式（TF_TMAE_UIELEMENTENABLEDONLY / LOL 回归）
    {
        ITfTextInputProcessorEx* pTip = nullptr;
        Check(SUCCEEDED(pFactory->CreateInstance(nullptr, IID_ITfTextInputProcessorEx,
                                                 reinterpret_cast<void**>(&pTip))) && pTip,
              "CreateInstance #3 (UILess)");
        auto* tm = new MockThreadMgr();
        auto* ctx = new MockContext(IS_DEFAULT);
        auto* doc = new MockDocumentMgr(ctx);
        tm->SetDocMgr(doc);

        Check(SUCCEEDED(pTip->ActivateEx(tm, 9, TF_TMAE_UIELEMENTENABLEDONLY)),
              "ActivateEx(TF_TMAE_UIELEMENTENABLEDONLY)");
        Check(WaitForServerDictReady(testPipe, 6000),
              "Server pipe dictReady before UILess key regression");

        MockCompartment* conv = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION);
        WriteCompInt(conv, 1025);

        ITfKeyEventSink* pKey = nullptr;
        ITfThreadMgrEventSink* pTmSink = nullptr;
        Check(SUCCEEDED(pTip->QueryInterface(IID_ITfKeyEventSink, reinterpret_cast<void**>(&pKey))) && pKey,
              "UILess QI ITfKeyEventSink");
        Check(SUCCEEDED(pTip->QueryInterface(IID_ITfThreadMgrEventSink, reinterpret_cast<void**>(&pTmSink))) && pTmSink,
              "UILess QI ITfThreadMgrEventSink");

        auto sendEatenKey = [&](WPARAM vk) -> bool {
            BOOL testEaten = FALSE;
            BOOL keyEaten = FALSE;
            const HRESULT hrTest = pKey->OnTestKeyDown(ctx, vk, 0, &testEaten);
            const HRESULT hrKey = pKey->OnKeyDown(ctx, vk, 0, &keyEaten);
            return SUCCEEDED(hrTest) && SUCCEEDED(hrKey) && testEaten == TRUE && keyEaten == TRUE;
        };

        // 1. 输入 ni -> 校验 UIElement 开启与多 Sink flags 一致；空格选词 -> EndUIElement
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess type N+I eaten");
        Check(tm->UiBeginCount() == 1 && tm->UiActiveCount() == 1 && tm->UiUpdateCount() >= 2,
              "UILess N+I began and updated UIElement");
        Check(!tm->LastBeginShow() && tm->LastUpdateValid() && tm->LastFlagsMatch() &&
              tm->LastCandCount() >= 1 && !tm->LastFirstCandidate().empty(),
              "UILess BeginUIElement pbShow=FALSE, multi-sink flags consistent, candidates non-empty");
        const int prevCompEnds = ctx->CompEndCount();
        Check(sendEatenKey(VK_SPACE), "UILess Space commit eaten");
        Check(!ctx->Range()->Text().empty() && ctx->CompEndCount() == prevCompEnds + 1,
              "UILess Space committed text and ended composition");
        Check(tm->UiEndCount() == 1 && tm->UiActiveCount() == 0 && tm->LastEndValid() &&
              tm->LastEndCountSnapshot() == 0,
              "UILess Space ended UIElement (endCount=1, active=0)");

        // 2. 输入 ni -> 数字 '1' 选词 -> EndUIElement
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess #2 type N+I eaten");
        Check(tm->UiBeginCount() == 2 && tm->UiActiveCount() == 1,
              "UILess #2 began UIElement");
        Check(sendEatenKey('1'), "UILess '1' commit eaten");
        Check(!ctx->Range()->Text().empty() && tm->UiEndCount() == 2 && tm->UiActiveCount() == 0 &&
              tm->LastEndValid() && tm->LastEndCountSnapshot() == 0,
              "UILess '1' ended UIElement (endCount=2, active=0)");

        // 3. 输入 ni -> Esc 取消 -> EndUIElement（E1 口径：非 Vim 组字期 Esc 吞键取消）
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess #3 type N+I eaten");
        Check(tm->UiBeginCount() == 3 && tm->UiActiveCount() == 1,
              "UILess #3 began UIElement");
        Check(sendEatenKey(VK_ESCAPE), "UILess Esc cancel eaten");
        Check(tm->UiEndCount() == 3 && tm->UiActiveCount() == 0 && tm->LastEndValid() &&
              tm->LastEndCountSnapshot() == 0,
              "UILess Esc ended UIElement (endCount=3, active=0)");

        // 4. 输入 ni -> Return 提交拼音 -> EndUIElement
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess #4 type N+I eaten");
        Check(tm->UiBeginCount() == 4 && tm->UiActiveCount() == 1,
              "UILess #4 began UIElement");
        Check(sendEatenKey(VK_RETURN), "UILess Return commit eaten");
        Check(ctx->Range()->Text() == L"ni" && tm->UiEndCount() == 4 && tm->UiActiveCount() == 0 &&
              tm->LastEndValid() && tm->LastEndCountSnapshot() == 0,
              "UILess Return ended UIElement (endCount=4, active=0)");

        // 5. 输入 n -> Backspace 清空 -> EndUIElement
        Check(sendEatenKey('N'), "UILess #5 type N eaten");
        Check(tm->UiBeginCount() == 5 && tm->UiActiveCount() == 1,
              "UILess #5 began UIElement");
        Check(sendEatenKey(VK_BACK), "UILess Backspace eaten");
        Check(tm->UiEndCount() == 5 && tm->UiActiveCount() == 0 && tm->LastEndValid() &&
              tm->LastEndCountSnapshot() == 0,
              "UILess Backspace empty ended UIElement (endCount=5, active=0)");

        // 6. 输入 ni -> '\' (VK_OEM_5) 提交前缀+顿号 -> EndUIElement
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess #6 type N+I eaten");
        Check(tm->UiBeginCount() == 6 && tm->UiActiveCount() == 1,
              "UILess #6 began UIElement");
        Check(sendEatenKey(VK_OEM_5), "UILess VK_OEM_5 punct commit eaten");
        Check(ctx->Range()->Text().find(L"\x3001") != std::wstring::npos &&
              tm->UiEndCount() == 6 && tm->UiActiveCount() == 0 &&
              tm->LastEndValid() && tm->LastEndCountSnapshot() == 0,
              "UILess punct commit ended UIElement (endCount=6, active=0)");

        // 7a. 输入 ni -> KeyEventSink::OnSetFocus(FALSE) -> EndUIElement
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess #7a type N+I eaten");
        Check(tm->UiBeginCount() == 7 && tm->UiActiveCount() == 1,
              "UILess #7a began UIElement");
        Check(SUCCEEDED(pKey->OnSetFocus(FALSE)), "UILess OnSetFocus(FALSE)");
        Check(tm->UiEndCount() == 7 && tm->UiActiveCount() == 0 && tm->LastEndValid() &&
              tm->LastEndCountSnapshot() == 0,
              "UILess KeyEventSink::OnSetFocus(FALSE) ended UIElement (endCount=7, active=0)");

        // 7b. 重新输入 ni -> ThreadMgrEventSink::OnSetFocus(nullptr, doc) -> EndUIElement
        Check(SUCCEEDED(pKey->OnSetFocus(TRUE)), "UILess OnSetFocus(TRUE)");
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess #7b type N+I eaten");
        Check(tm->UiBeginCount() == 8 && tm->UiActiveCount() == 1,
              "UILess #7b began UIElement");
        Check(SUCCEEDED(pTmSink->OnSetFocus(nullptr, doc)), "UILess ThreadMgr::OnSetFocus(nullptr)");
        Check(tm->UiEndCount() == 8 && tm->UiActiveCount() == 0 && tm->LastEndValid() &&
              tm->LastEndCountSnapshot() == 0,
              "UILess ThreadMgr::OnSetFocus(nullptr) ended UIElement (endCount=8, active=0)");

        // 8. 恢复焦点并激活 UIElement，额外 AddRef 保留 ITfUIElement*；Deactivate 并释放 pTip 后 GetCount() 仍安全返回 S_OK 且为 0
        Check(SUCCEEDED(pTmSink->OnSetFocus(doc, nullptr)), "UILess restore doc focus");
        Check(sendEatenKey('N') && sendEatenKey('I'), "UILess #8 type N+I eaten");
        Check(tm->UiBeginCount() == 9 && tm->UiActiveCount() == 1,
              "UILess #8 began UIElement");
        ITfUIElement* retainedElem = tm->RetainLastUiElement();
        Check(retainedElem != nullptr, "Retained last ITfUIElement*");

        conv->Release();
        pTmSink->Release();
        pKey->Release();
        Check(SUCCEEDED(pTip->Deactivate()), "UILess Deactivate");
        Check(tm->UiEndCount() == 9 && tm->UiActiveCount() == 0 && tm->LastEndValid() &&
              tm->LastEndCountSnapshot() == 0,
              "UILess Deactivate ended active UIElement (endCount=9, active=0)");
        pTip->Release();
        doc->Release();
        ctx->Release();
        tm->Release();

        if (retainedElem) {
            ITfCandidateListUIElement* retainedCand = nullptr;
            Check(SUCCEEDED(retainedElem->QueryInterface(IID_ITfCandidateListUIElement,
                                                         reinterpret_cast<void**>(&retainedCand))) && retainedCand,
                  "Retained UIElement QI ITfCandidateListUIElement");
            if (retainedCand) {
                UINT staleCnt = 999;
                Check(retainedCand->GetCount(&staleCnt) == S_OK && staleCnt == 0,
                      "Detached UIElement GetCount() returns S_OK with 0 after pTip destroyed");
                retainedCand->Release();
            }
            retainedElem->Release();
        }
    }

    // D) P0-2 跨 IME 共享 Compartment 防污染（D1 失焦不写 / D4 快照与条件还原 / OnChange 活跃 TIP 防御）
    {
        static const CLSID kOtherImeClsid = {
            0x11111111, 0x2222, 0x3333,
            {0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB}};

        // D-1 & D-4a & OnChange 防御
        ITfTextInputProcessorEx* pTip = nullptr;
        Check(SUCCEEDED(pFactory->CreateInstance(nullptr, IID_ITfTextInputProcessorEx,
                                                 reinterpret_cast<void**>(&pTip))) && pTip,
              "P0-2 CreateInstance #4");
        auto* tm = new MockThreadMgr();
        auto* ctx = new MockContext(IS_DEFAULT);
        auto* doc = new MockDocumentMgr(ctx);
        tm->SetDocMgr(doc);
        MockCompartment* oc = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        MockCompartment* conv = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION);
        // 激活前预设其它 IME 留下的状态（含扩展位 1041 = 1025 | 0x10）
        WriteCompInt(oc, 1);
        WriteCompInt(conv, 1041);

        Check(SUCCEEDED(pTip->ActivateEx(tm, 10, 0)), "P0-2 ActivateEx(0)");
        // InitCompartments 记录快照（1, 1041）并将 CONV 归一写入 1025
        Check(ReadCompInt(oc) == 1 && ReadCompInt(conv) == 1025,
              "P0-2 ActivateEx normalizes CONV 1041 -> 1025 while snapshotting");

        ITfThreadMgrEventSink* pTmSink = nullptr;
        Check(SUCCEEDED(pTip->QueryInterface(IID_ITfThreadMgrEventSink,
                                             reinterpret_cast<void**>(&pTmSink))) && pTmSink,
              "P0-2 QI ITfThreadMgrEventSink");

        // D1：OnSetFocus(nullptr) 失焦分支绝对不写 Compartment
        const int ocWritesBeforeBlur = oc->SetCount();
        const int convWritesBeforeBlur = conv->SetCount();
        Check(SUCCEEDED(pTmSink->OnSetFocus(nullptr, doc)), "P0-2 OnSetFocus(nullptr)");
        Check(oc->SetCount() == ocWritesBeforeBlur && conv->SetCount() == convWritesBeforeBlur,
              "P0-2 D1 OnSetFocus(nullptr) performs 0 compartment writes");
        Check(SUCCEEDED(pTmSink->OnSetFocus(doc, nullptr)), "P0-2 restore focus");

        // OnChange 活跃 TIP 防御：当系统活跃 TIP 不是泰深时，忽略外部写入，不回写 OPENCLOSE
        tm->SetActiveProfileClsid(kOtherImeClsid);
        const int ocWritesBeforeOther = oc->SetCount();
        WriteCompInt(conv, 0);
        Check(oc->SetCount() == ocWritesBeforeOther && ReadCompInt(oc) == 1,
              "P0-2 OnChange ignored when active TIP != Taishen");

        // 切回活跃 TIP = 泰深，验证 OnChange 重新生效并恢复 CONV=1025（等于泰深最后写入值）
        tm->SetActiveProfileClsid(CLSID_TAISHEN_IME);
        WriteCompInt(conv, 1025);
        Check(ReadCompInt(oc) == 1 && ReadCompInt(conv) == 1025,
              "P0-2 OnChange active again when TIP == Taishen");

        // D4a：若失活前 CONV 仍等于泰深最后写入值（1025），Deactivate 条件还原至激活前快照（1041）
        pTmSink->Release();
        Check(SUCCEEDED(pTip->Deactivate()), "P0-2 Deactivate #1");
        Check(ReadCompInt(oc) == 1 && ReadCompInt(conv) == 1041,
              "P0-2 D4a Deactivate restores pre-activation snapshot 1041 when untouched");
        oc->Release();
        conv->Release();
        pTip->Release();
        doc->Release();
        ctx->Release();
        tm->Release();

        // D4b：若失活前新 IME 已接管并改写 Compartment，Deactivate 不得回覆盖
        ITfTextInputProcessorEx* pTip2 = nullptr;
        Check(SUCCEEDED(pFactory->CreateInstance(nullptr, IID_ITfTextInputProcessorEx,
                                                 reinterpret_cast<void**>(&pTip2))) && pTip2,
              "P0-2 CreateInstance #5");
        auto* tm2 = new MockThreadMgr();
        auto* ctx2 = new MockContext(IS_DEFAULT);
        auto* doc2 = new MockDocumentMgr(ctx2);
        tm2->SetDocMgr(doc2);
        MockCompartment* oc2 = tm2->Compartment(GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        MockCompartment* conv2 = tm2->Compartment(GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION);
        WriteCompInt(oc2, 1);
        WriteCompInt(conv2, 1041);

        Check(SUCCEEDED(pTip2->ActivateEx(tm2, 11, 0)), "P0-2 ActivateEx #2");
        Check(ReadCompInt(conv2) == 1025, "P0-2 ActivateEx #2 writes CONV=1025");
        // 模拟切换到另一 IME 后对方将 CONV 设为 9
        tm2->SetActiveProfileClsid(kOtherImeClsid);
        WriteCompInt(conv2, 9);
        Check(SUCCEEDED(pTip2->Deactivate()), "P0-2 Deactivate #2");
        Check(ReadCompInt(conv2) == 9,
              "P0-2 D4b Deactivate does NOT clobber value modified by incoming IME");
        oc2->Release();
        conv2->Release();
        pTip2->Release();
        doc2->Release();
        ctx2->Release();
        tm2->Release();
    }

    pFactory->Release();
    FreeLibrary(hDll);
    std::printf("STEP2-3 COM Contracts OK\n");
}

void TestStep4EngineAndIpc()
{
    Check(taishen::rt::InitDict(nullptr, true), "rt::InitDict(nullptr)");
    std::string py;
    std::vector<std::string> cands;
    const bool ok = taishen::rt::Reconvert("\xE5\x86\x8D\xE8\xA7\x81", 9, py, cands);
    bool found = false;
    for (const auto& c : cands) {
        if (c == "\xE5\x86\x8D\xE8\xA7\x81") {
            found = true;
            break;
        }
    }
    Check(ok && py == "zaijian" && found, "rt::Reconvert UTF-8 再见 roundtrip");

    taishen::ipc::ReconvertRequest req;
    req.sessionId = 42;
    req.hostPid = 1234;
    req.text = "\xE4\xBD\xA0\xE5\xA5\xBD";
    req.maxCount = 5;
    taishen::ipc::ReconvertRequest decReq;
    Check(taishen::ipc::DecodeReconvertRequest(taishen::ipc::EncodeReconvertRequest(req), decReq) &&
              decReq.text == req.text && decReq.maxCount == 5,
          "IPC ReconvertRequest JSON roundtrip");

    taishen::ipc::ReconvertResponse resp;
    resp.ok = true;
    resp.pinyin = "nihao";
    resp.candidates = { "\xE4\xBD\xA0\xE5\xA5\xBD", "\xE4\xBD\xA0\xE8\xB1\xAA" };
    taishen::ipc::ReconvertResponse decResp;
    Check(taishen::ipc::DecodeReconvertResponse(taishen::ipc::EncodeReconvertResponse(resp), decResp) &&
              decResp.ok && decResp.candidates.size() == 2,
          "IPC ReconvertResponse JSON roundtrip");
    taishen::rt::Shutdown();
    std::printf("STEP4 Engine + IPC Reconvert OK\n");
}

void TestStep5CandidateUia()
{
    taishen::CCandidateWindow win;
    int clicked = -1;
    win.SetClickCallback([&](int idx) { clicked = idx; });
    int outW = 0, outH = 0;
    win.PrepareLayoutForTest(
        "nihao", { "\xE4\xBD\xA0\xE5\xA5\xBD", "\xE6\x8B\x9F\xE5\xA5\xBD" }, 0, 1, outW, outH);
    win.SetSelectedIndex(1);

    IRawElementProviderSimple* pRoot = nullptr;
    Check(SUCCEEDED(win.GetUiaProviderForTest(&pRoot)) && pRoot != nullptr,
          "GetUiaProviderForTest");
    if (!pRoot) return;

    VARIANT vt{};
    pRoot->GetPropertyValue(UIA_ControlTypePropertyId, &vt);
    Check(vt.vt == VT_I4 && vt.lVal == UIA_ListControlTypeId, "UIA root == ListControl");
    VariantClear(&vt);

    IUnknown* pUnkSel = nullptr;
    ISelectionProvider* pSelProv = nullptr;
    Check(SUCCEEDED(pRoot->GetPatternProvider(UIA_SelectionPatternId, &pUnkSel)) && pUnkSel,
          "Root SelectionPatternId");
    if (pUnkSel) {
        pUnkSel->QueryInterface(IID_ISelectionProvider, reinterpret_cast<void**>(&pSelProv));
        pUnkSel->Release();
    }
    if (pSelProv) {
        SAFEARRAY* sa = nullptr;
        Check(SUCCEEDED(pSelProv->GetSelection(&sa)) && sa != nullptr, "GetSelection");
        if (sa) SafeArrayDestroy(sa);
        pSelProv->Release();
    }

    IRawElementProviderFragment* pRootFrag = nullptr;
    IRawElementProviderFragment* pChild0 = nullptr;
    IRawElementProviderFragment* pChild1 = nullptr;
    pRoot->QueryInterface(IID_IRawElementProviderFragment, reinterpret_cast<void**>(&pRootFrag));
    if (pRootFrag) {
        pRootFrag->Navigate(NavigateDirection_FirstChild, &pChild0);
        if (pChild0) pChild0->Navigate(NavigateDirection_NextSibling, &pChild1);
        pRootFrag->Release();
    }
    Check(pChild0 != nullptr && pChild1 != nullptr, "Navigate FirstChild -> NextSibling");
    if (pChild1) {
        ISelectionItemProvider* pItemSel = nullptr;
        IUnknown* pUnkItem = nullptr;
        IRawElementProviderSimple* pChildSimple = nullptr;
        pChild1->QueryInterface(IID_IRawElementProviderSimple, reinterpret_cast<void**>(&pChildSimple));
        if (pChildSimple) {
            pChildSimple->GetPatternProvider(UIA_SelectionItemPatternId, &pUnkItem);
            if (pUnkItem) {
                pUnkItem->QueryInterface(IID_ISelectionItemProvider,
                                         reinterpret_cast<void**>(&pItemSel));
                pUnkItem->Release();
            }
            pChildSimple->Release();
        }
        BOOL selected = FALSE;
        Check(pItemSel != nullptr && SUCCEEDED(pItemSel->get_IsSelected(&selected)) && selected == TRUE,
              "Child 1 IsSelected == TRUE");
        if (pItemSel) {
            Check(SUCCEEDED(pItemSel->Select()) && clicked == 1, "UIA Select() fires click callback");
            pItemSel->Release();
        }
    }
    if (pChild0) pChild0->Release();
    if (pChild1) pChild1->Release();
    pRoot->Release();
    std::printf("STEP5 UIA Provider OK\n");
}

// ---------------------------------------------------------------------------
// STEP6：微软输入法 → 泰深 → 微软输入法 切换回归（P0-2 / accb077 回归锁）
//
// 背景：2026-12-01（accb077）修过「切回其他输入法后进入特殊输入状态」；
// 2026-12-17（8dbdde1）为修 ctfmon 空转把 OnChange 的同步回写去掉、改为 pending，
// 但 pending 只在按键/焦点回调落地 —— 切换输入法时两者都没有，失配状态
// （OPENCLOSE=0 / CONVERSION=1）留在该线程，被下一个激活的输入法继承。
// ---------------------------------------------------------------------------

void PumpMessagesFor(DWORD ms)
{
    const ULONGLONG deadline = GetTickCount64() + ms;
    MSG msg;
    while (GetTickCount64() < deadline) {
        while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Sleep(5);
    }
}

void TestStep6SwitchRoundTripCompartments()
{
    HMODULE hDll = LoadLibraryW(L"taishen_ime.dll");
    Check(hDll != nullptr, "STEP6 LoadLibraryW(taishen_ime.dll)");
    if (!hDll) return;
    using FnGetClass = HRESULT(STDAPICALLTYPE*)(REFCLSID, REFIID, LPVOID*);
    auto pGetClass = reinterpret_cast<FnGetClass>(GetProcAddress(hDll, "DllGetClassObject"));
    IClassFactory* pFactory = nullptr;
    if (pGetClass != nullptr) {
        pGetClass(CLSID_TAISHEN_IME, IID_IClassFactory, reinterpret_cast<void**>(&pFactory));
    }
    Check(pFactory != nullptr, "STEP6 DllGetClassObject(CLSID_TAISHEN_IME)");
    if (pFactory == nullptr) {
        FreeLibrary(hDll);
        return;
    }

    // 场景 A：激活前线程上是微软中文状态（OPENCLOSE=1 / CONVERSION=1041）
    //   → 泰深激活 → 切换外部只写 OPENCLOSE=0 → 延迟同步（消息循环）把 CONV 也拉成 0
    //   → Deactivate 恢复激活前快照 1 / 1041
    {
        ITfTextInputProcessorEx* pTip = nullptr;
        Check(SUCCEEDED(pFactory->CreateInstance(nullptr, IID_ITfTextInputProcessorEx,
                                                 reinterpret_cast<void**>(&pTip))) && pTip,
              "STEP6A CreateInstance");
        auto* tm = new MockThreadMgr();
        auto* ctx = new MockContext(IS_DEFAULT);
        auto* doc = new MockDocumentMgr(ctx);
        tm->SetDocMgr(doc);

        MockCompartment* oc = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        MockCompartment* conv = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION);
        WriteCompInt(oc, 1);
        WriteCompInt(conv, 1041);

        Check(SUCCEEDED(pTip->ActivateEx(tm, 11, 0)), "STEP6A ActivateEx");
        Check(ReadCompInt(oc) == 1, "STEP6A 初始 OPENCLOSE 保持 1");
        Check(ReadCompInt(conv) == 1025, "STEP6A 激活后 CONV 规范化为 1025");

        // 模拟切换输入法时系统/另一 TIP 只写了一半状态（实机 [IMESTATE] 日志的 0 / 1）
        WriteCompInt(oc, 0);
        // 12-17 约束：OnChange 回调内不得同步回写（防 ctfmon 重入）
        Check(ReadCompInt(conv) == 1025,
              "STEP6A OnChange 回调内不得同步回写 CONV");

        // 消息循环里落地延迟同步：两个 Compartment 必须一致
        PumpMessagesFor(150);
        Check(ReadCompInt(oc) == 0 && ReadCompInt(conv) == 0,
              "STEP6A 延迟同步后 OPENCLOSE/CONV 一致（0/0 英文）");

        // 切回微软：Deactivate 必须恢复激活前快照，不把残留给下一个输入法
        Check(SUCCEEDED(pTip->Deactivate()), "STEP6A Deactivate");
        Check(ReadCompInt(oc) == 1, "STEP6A Deactivate 恢复 OPENCLOSE 快照 1");
        Check(ReadCompInt(conv) == 1041, "STEP6A Deactivate 恢复 CONV 快照 1041");

        doc->Release();
        ctx->Release();
        tm->Release();
        pTip->Release();
    }

    // 场景 B：首次激活无快照（Compartment 原值为空）→ 泰深切英文 → Deactivate 清回空
    {
        ITfTextInputProcessorEx* pTip = nullptr;
        Check(SUCCEEDED(pFactory->CreateInstance(nullptr, IID_ITfTextInputProcessorEx,
                                                 reinterpret_cast<void**>(&pTip))) && pTip,
              "STEP6B CreateInstance");
        auto* tm = new MockThreadMgr();
        auto* ctx = new MockContext(IS_DEFAULT);
        auto* doc = new MockDocumentMgr(ctx);
        tm->SetDocMgr(doc);

        MockCompartment* oc = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        MockCompartment* conv = tm->Compartment(GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION);

        Check(SUCCEEDED(pTip->ActivateEx(tm, 12, 0)), "STEP6B ActivateEx");
        Check(ReadCompInt(oc) == 1 && ReadCompInt(conv) == 1025,
              "STEP6B 首次激活写入中文态 1/1025");

        WriteCompInt(oc, 0);
        PumpMessagesFor(150);
        Check(ReadCompInt(oc) == 0 && ReadCompInt(conv) == 0,
              "STEP6B 切英文后 OPENCLOSE/CONV 同步为 0/0");

        Check(SUCCEEDED(pTip->Deactivate()), "STEP6B Deactivate");
        Check(ReadCompInt(oc, -1) == -1, "STEP6B 无快照 Deactivate 清空 OPENCLOSE");
        Check(ReadCompInt(conv, -1) == -1, "STEP6B 无快照 Deactivate 清空 CONV");

        doc->Release();
        ctx->Release();
        tm->Release();
        pTip->Release();
    }

    pFactory->Release();
    FreeLibrary(hDll);
    std::printf("STEP6 Switch Round-Trip Compartments OK\n");
}

} // namespace

int wmain()
{
    CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    TestStep1PureHelpers();
    TestStep2And3ComContracts();
    TestStep4EngineAndIpc();
    TestStep5CandidateUia();
    TestStep6SwitchRoundTripCompartments();
    CoUninitialize();
    if (g_fails == 0) {
        std::printf("ALL TESTS PASSED\n");
        return 0;
    }
    std::printf("FAILED: %d checks\n", g_fails);
    return 1;
}
