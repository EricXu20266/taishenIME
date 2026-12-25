/// Windows TSF IME — CTextService 内部共享声明（V4 模块化拆分，V4.1–V4.2）
///
/// 由以下 5 个实现单元共用，不对外暴露为公共 API：
///   - tsf_text_service.cpp : 生命周期、ActivateEx/Deactivate、ApplyConfig、COM 导出与注册
///   - tsf_key_sink.cpp     : ITfKeyEventSink、远程引擎 IPC 转发与按键处理
///   - tsf_edit_session.cpp : CEditSessionComposition / CEditSessionGetCaret、组合串同步
///   - tsf_langbar.cpp      : 语言栏图标挂载与 ILangBarHost 交互入口
///   - tsf_focus_caret.cpp  : ITfThreadMgrEventSink、UIElement 协商、光标取位与候选窗同步

#pragma once

#include <windows.h>
#include <ctffunc.h>
#include <inputscope.h>
#include <msctf.h>

#include <atomic>
#include <cstdint>
#include <string>
#include <vector>

#include "config_reader.h"
#include "ipc_render_client.h"
#include "langbar_item.h"
#include "tsf_composition.h"
#include "tsf_contracts.h"
#include "tsf_keyevent.h"

// DLL 自身模块句柄（定义于 dllmain.cpp）
extern HMODULE g_hModule;

/// 获取当前 TSF DLL 的完整路径与所在目录（带尾分隔符）
std::wstring TaishenTsfGetDllPath();
std::wstring TaishenTsfGetDllDir();

/// 限频日志门控（防止高频异常日志刷屏）
bool TaishenShouldEmitRateLimitedLog(std::atomic<ULONGLONG>& lastTick,
                                     ULONGLONG intervalMs);

// ---------------------------------------------------------------------------
// CTextService — TSF Text Service 核心
// ---------------------------------------------------------------------------
class CTextService : public ITfTextInputProcessorEx,
                     public ITfKeyEventSink,
                     public ITfThreadMgrEventSink,
                     public ITfDisplayAttributeProvider,
                     public ITfCompartmentEventSink,
                     public ITfFunctionProvider,
                     public ILangBarHost
{
public:
    CTextService();
    virtual ~CTextService();

    // IUnknown
    STDMETHODIMP QueryInterface(REFIID riid, void** ppvObj) override;
    STDMETHODIMP_(ULONG) AddRef() override;
    STDMETHODIMP_(ULONG) Release() override;

    // ITfDisplayAttributeProvider（V0.6.x）：组合串分段着色
    STDMETHODIMP EnumDisplayAttributeInfo(
        IEnumTfDisplayAttributeInfo** ppEnum) override;
    STDMETHODIMP GetDisplayAttributeInfo(
        REFGUID guid, ITfDisplayAttributeInfo** ppInfo) override;

    // ITfTextInputProcessorEx
    STDMETHODIMP Activate(ITfThreadMgr* ptim, TfClientId tid) override;
    STDMETHODIMP ActivateEx(ITfThreadMgr* ptim, TfClientId tid,
                            DWORD dwFlags) override;
    STDMETHODIMP Deactivate() override;

    // ITfKeyEventSink
    STDMETHODIMP OnSetFocus(BOOL fForeground) override;
    STDMETHODIMP OnTestKeyDown(ITfContext* pic, WPARAM wParam,
                               LPARAM lParam, BOOL* pfEaten) override;
    STDMETHODIMP OnTestKeyUp(ITfContext* pic, WPARAM wParam,
                             LPARAM lParam, BOOL* pfEaten) override;
    STDMETHODIMP OnKeyDown(ITfContext* pic, WPARAM wParam,
                           LPARAM lParam, BOOL* pfEaten) override;
    STDMETHODIMP OnKeyUp(ITfContext* pic, WPARAM wParam,
                         LPARAM lParam, BOOL* pfEaten) override;
    STDMETHODIMP OnPreservedKey(ITfContext* pic, REFGUID rguid,
                                BOOL* pfEaten) override;

    // ITfThreadMgrEventSink
    STDMETHODIMP OnInitDocumentMgr(ITfDocumentMgr* pdim) override;
    STDMETHODIMP OnUninitDocumentMgr(ITfDocumentMgr* pdim) override;
    STDMETHODIMP OnSetFocus(ITfDocumentMgr* pdimFocus,
                            ITfDocumentMgr* pdimPrevFocus) override;
    STDMETHODIMP OnPushContext(ITfContext* pic) override;
    STDMETHODIMP OnPopContext(ITfContext* pic) override;

    // ITfCompartmentEventSink（Q3.1）
    STDMETHODIMP OnChange(REFGUID rguid) override;

    // ITfFunctionProvider（Q3.1 ITfFnReconversion）
    STDMETHODIMP GetType(GUID* pguid) override;
    STDMETHODIMP GetDescription(BSTR* pbstrDesc) override;
    STDMETHODIMP GetFunction(REFGUID rguid, REFIID riid,
                             IUnknown** ppunk) override;

private:
    // 组合串唯一拼装点（V0.6.x）：
    //   组词态 → 引擎已选前缀 + 待选后缀 pending
    //   普通输入 → pending（引擎拼音显示串）
    std::string BuildCompositionText(const std::string& pending) const;
    void SyncComposition(ITfContext* pic, const std::string& pending,
                         bool forceStart = false);
    void UpdateCandidateWindow(ITfContext* caretContext = nullptr);
    /// forceAsync=true 时强制走 TF_ES_ASYNC：宿主刚切换输入目标、selection
    /// 尚未就绪时同步读取会拿到空矩形，异步排队到宿主处理好之后再回调。
    HRESULT GetCaretRectFromContext(ITfContext* pic, RECT* pRect,
                                    bool forceAsync = false);
    void OnCaretRectResolved(uint64_t seq, const RECT& rect);
    void OnCaretRectFailed(uint64_t seq);
    // 关闭全部候选 UI：结束宿主托管的 ITfUIElement 并隐藏进程外候选窗
    void HideCandidateUi();
    // 仅隐藏进程外自绘候选窗，保留宿主托管的 ITfUIElement（用于宿主接管绘制时避免误关）
    void HideRemoteCandidateWindow();

    // 服务端引擎镜像清理/同步/异步提交与远端按键主流程
    void ClearRemoteState();
    void SendRemoteResetCommit();
    void SendRemoteCommitWithLog(const taishen::ipc::CommitRequest& cm);
    void SyncRemoteModesFromPong();
    void ApplyRemoteResponse(const taishen::ipc::CandidateListResponse& resp);
    void CommitRemoteText(ITfContext* pic, const std::wstring& wideText,
                          int caretOffset = -1);
    HRESULT HandleRemoteKeyDown(ITfContext* pic, WPARAM wParam, LPARAM lParam,
                                BOOL* pfEaten);

    // TSF UILess 候选 UIElement 协商
    class CCandidateListUIElement final : public ITfCandidateListUIElement
    {
    public:
        explicit CCandidateListUIElement(CTextService* owner);

        STDMETHODIMP QueryInterface(REFIID riid, void** ppvObj) override;
        STDMETHODIMP_(ULONG) AddRef() override;
        STDMETHODIMP_(ULONG) Release() override;
        STDMETHODIMP GetDescription(BSTR* pbstrDescription) override;
        STDMETHODIMP GetGUID(GUID* pguid) override;
        STDMETHODIMP Show(BOOL bShow) override;
        STDMETHODIMP IsShown(BOOL* pbShow) override;
        STDMETHODIMP GetUpdatedFlags(DWORD* pdwFlags) override;
        STDMETHODIMP GetDocumentMgr(ITfDocumentMgr** ppdim) override;
        STDMETHODIMP GetCount(UINT* puCount) override;
        STDMETHODIMP GetSelection(UINT* puIndex) override;
        STDMETHODIMP GetString(UINT uIndex, BSTR* pstr) override;
        STDMETHODIMP GetPageIndex(UINT* pIndex, UINT uSize,
                                  UINT* puPageCnt) override;
        STDMETHODIMP SetPageIndex(UINT* pIndex, UINT uPageCnt) override;
        STDMETHODIMP GetCurrentPage(UINT* puPage) override;

        void MarkUpdated(DWORD flags);
        void ClearUpdatedFlags();
        void SetShown(BOOL show);
        void DetachOwner();

    private:
        LONG m_cRef;
        CTextService* m_owner;
        BOOL m_shown;
        DWORD m_updatedFlags;
    };

    HRESULT EnsureCandidateUiElement();
    void EndCandidateUiElement();
    void OnCandidateUiElementShow(BOOL show);
    bool ShouldSelfDrawWhileSuppressed();

    // 内部编辑会话：更新组合（Start/Update/Commit，不使用 TF_ES_SYNC）
    class CEditSessionComposition final : public ITfEditSession
    {
    public:
        enum class Op { Start, Update, Commit };

        CEditSessionComposition(CTextService* owner,
                                ITfContext* pic, Op op,
                                const std::string& text,
                                taishen::CTsfComposition* comp,
                                int caretOffset = -1,
                                LONG convertedChars = 0,
                                bool forceStart = false,
                                int cursorChars = -1);
        ~CEditSessionComposition();

        STDMETHODIMP QueryInterface(REFIID riid, void** ppvObj) override;
        STDMETHODIMP_(ULONG) AddRef() override;
        STDMETHODIMP_(ULONG) Release() override;
        STDMETHODIMP DoEditSession(TfEditCookie ec) override;

    private:
        LONG m_cRef;
        CTextService* m_pOwner;
        ITfContext* m_pic;
        Op m_op;
        std::string m_text;
        taishen::CTsfComposition* m_pComp;
        int m_caretOffset;
        LONG m_convertedChars;
        bool m_forceStart;
        int m_cursorChars;
    };

    HRESULT RunCompositionOp(ITfContext* pic, CEditSessionComposition::Op op,
                             const std::string& text, int caretOffset = -1,
                             LONG convertedChars = 0, bool forceStart = false,
                             int cursorChars = -1);

    // 内部编辑会话：获取光标屏幕坐标（异步安全）
    class CEditSessionGetCaret final : public ITfEditSession
    {
    public:
        CEditSessionGetCaret(CTextService* owner, ITfContext* pic, uint64_t seq);
        ~CEditSessionGetCaret();

        STDMETHODIMP QueryInterface(REFIID riid, void** ppvObj) override;
        STDMETHODIMP_(ULONG) AddRef() override;
        STDMETHODIMP_(ULONG) Release() override;
        STDMETHODIMP DoEditSession(TfEditCookie ec) override;

    private:
        LONG m_cRef;
        CTextService* m_pOwner;
        ITfContext* m_pic;
        uint64_t m_seq;
    };

    // TSF 核心状态
    LONG m_cRef;
    ITfThreadMgr* m_pThreadMgr;
    TfClientId m_tid;
    DWORD m_dwThreadMgrEventSinkCookie;
    ITfContext* m_pFocusContext;
    ITfUIElementMgr* m_pUIElementMgr;
    CCandidateListUIElement* m_candidateUiElement;
    DWORD m_candidateUiElementId;
    bool m_candidateUiSuppressed;
    LONG m_uiElementDataRead;

    // 组合与候选状态
    taishen::CTsfComposition m_composition;
    std::string m_pinyin;
    std::vector<std::string> m_candidates;
    std::wstring m_committedText;
    BOOL m_fActive;

    // S0.5-5：极薄语义状态缓存（供冻结 interp 判定吞键）与纯 UI 视图缓存分离
    taishen::EditStateCache m_editState;
    taishen::PresentationViewCache m_viewCache;
    uint64_t m_ipcKeySeq = 0;
    bool m_remoteTradOverride = false;
    bool m_remoteShuangpinOverride = false;
    bool m_remotePongSynced = false;

    // 语言栏按钮（输入指示器 + 中英切换）
    CLangBarItemButton* m_pLangBarItem;
    CLangBarItemButton* m_pModeItem;
    ITfLangBarItemMgr* m_langBarMgr = nullptr;
    bool m_brandAttached = false;
    bool m_modeAttached = false;

    // 配置热加载（对标 rime-ice 重新部署）
    std::wstring m_configPath;
    FILETIME m_configMtime = {};
    taishen::ImeConfig m_appCfg;

    // 异步光标缓存与进程外候选窗渲染客户端
    taishen::CRenderIpcClient m_renderClient;
    uint64_t m_renderSessionId = 0;
    uint64_t m_caretSeq = 0;
    uint64_t m_lastResolvedCaretSeq = 0;
    RECT m_lastCaretRect = {0, 0, 0, 0};
    bool m_hasLastCaretRect = false;
    bool m_lastCaretIsFallback = false;
    /// 缓存坐标所属的宿主窗口（用于切窗后作废旧窗口坐标，防止首帧闪在旧位置）
    HWND m_lastCaretHostHwnd = nullptr;
    bool m_hasPendingShow = false;
    /// 本次待显示帧属于「新一次输入的首帧」：坐标解析失败时禁止用鼠标坐标兜底，
    /// 否则候选窗会先闪在鼠标所在输入框。等下一次 UpdateCandidateWindow 重取坐标。
    bool m_pendingFirstFrame = false;
    /// 本轮输入是否已经显示过候选窗（新一轮由隐藏重置）。用于精确判定「首帧」，
    /// 不再用拼音长度推断（单字母拼音的翻页/选词也会走到 py<=1）。
    bool m_shownThisRound = false;
    /// 本轮是否已经尝试过首帧按住。每轮只尝试一次：按住超时丢弃后本轮不再按住，
    /// 避免坐标恒定（inline 组合起点固定）时整轮候选窗被自己的逻辑扣住。
    bool m_holdAttemptedThisRound = false;
    uint64_t m_pendingShowCaretSeq = 0;
    taishen::ipc::RenderCommand m_pendingShowCmd;
    std::string m_lastDisplayPinyin;
    int m_lastPage = 0;
    int m_lastTotalPages = 0;

    // 语言栏与状态切换入口
    void AttachLangBarItem();
    void DetachLangBarItem();
    void RefreshLangBarItem();
    void OnLangBarToggleAscii() override;
    bool IsAsciiMode() const override;
    bool IsTraditionalMode() const override;
    bool IsShuangpinMode() const override;
    bool IsAsciiPunctMode() const override;
    bool IsToolbarEnabled() const override;
    void OnLangBarNeedRefresh() override;
    void OnLangBarToggleTraditional() override;
    void OnLangBarToggleShuangpin() override;
    void OnLangBarToggleAsciiPunct() override;
    void OnLangBarToggleToolbar() override;
    void OnLangBarOpenSettings(int tabIndex = 0) override;
    bool OnLangBarShowQuickMenu(POINT pt) override;
    void OpenSettingsWindow(int tabIndex = 0);
    void ToggleAsciiMode();
    void ToggleTraditional();
    void ToggleShuangpin();

    // 服务端工具栏/自绘右键菜单协同：STA 隐藏消息窗 + 焦点状态上报
    void EnsureNotifyWindow();
    void DestroyNotifyWindow();
    uint64_t NotifyHwndValue() const;
    void NotifyServerFocusState(bool active, bool focused, bool allowConnect = true);
    void OnServerHostCommand(uint32_t cmd);
    static LRESULT CALLBACK NotifyWndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp);
    HWND m_notifyHwnd = nullptr;

    // 配置热加载
    void ApplyConfig(const taishen::ImeConfig& cfg, const std::wstring& dllDir);
    void StartConfigWatch();
    void StopConfigWatch();
    void ReloadConfigIfChanged();

    // Q3.1 / P0-2 契约：Compartment / InputScope / ActivateEx dwFlags / Reconversion
    void InitCompartments();
    void UninitCompartments();
    void SyncCompartmentsFromState(const char* source = "SyncCompartmentsFromState");
    bool WriteCompartmentInt(ITfCompartmentMgr* pMgr, REFGUID rguid, LONG val,
                             const char* source, bool trackLastWritten = true);
    bool IsThreadHoldingFocus() const;
    bool IsTaishenActiveKeyboardTip() const;
    void ApplyExternalAsciiMode(bool wantAscii, bool syncOpenClose, bool syncConv,
                                bool refreshLangBar = true);
    void ScheduleRefreshLangBarItem();
    /// 延迟同步 Compartment（PostMessage 到通知窗，不在 TSF 回调链内执行）：
    /// OnChange 后不能同步写 Compartment（会重入 ctfmon），但切换输入法时也无按键/焦点
    /// 回调可兜底，必须把 pending 同步落到消息循环，否则 OPENCLOSE/CONVERSION 失配残留给
    /// 下一个输入法（切回微软拼音后进入非常规模式）。
    void ScheduleCompartmentSync();
    bool ResetCompartmentIfValue(ITfCompartmentMgr* pMgr, REFGUID rguid, LONG expected,
                                 const char* source);
    void MarkLastWritten(REFGUID rguid, LONG val);
    bool IsContextKeyboardDisabled(ITfContext* pic) const;
    void QueryContextInputScope(ITfContext* pic);
    void OnInputScopeResolved(ITfContext* pic, bool asciiRequired);
    bool IsEffectiveAsciiMode() const;
    bool IsSecureMode() const { return taishen::IsSecureActivateFlags(m_dwActivateFlags); }
    bool IsUiElementOnlyMode() const { return taishen::IsUiElementOnlyActivateFlags(m_dwActivateFlags); }
    bool IsComlessMode() const { return taishen::IsComlessActivateFlags(m_dwActivateFlags); }
    void InitFunctionProvider();
    void UninitFunctionProvider();
    bool ReadRangeText(ITfRange* pRange, std::wstring& outText);
    bool QueryReconvertCandidates(const std::wstring& text,
                                  std::string& outPinyin,
                                  std::vector<std::wstring>& outCands);
    HRESULT ReplaceRangeText(ITfRange* pRange, const std::wstring& text);

    class CEditSessionInputScope;
    class CEditSessionReadRange;
    class CEditSessionReplaceRange;
    class CTsfReconversion;
    class CTsfCandidateList;

    DWORD m_dwActivateFlags = 0;
    DWORD m_dwOpenCloseSinkCookie = TF_INVALID_COOKIE;
    DWORD m_dwConvModeSinkCookie = TF_INVALID_COOKIE;
    bool m_updatingCompartments = false;
    // P0-2 D4: Compartment 原值快照与泰深最后写入值（Deactivate 时仅在未被他人修改时恢复）
    bool m_hasOpenCloseSnapshot = false;
    LONG m_openCloseSnapshot = 0;
    bool m_hasLastWrittenOpenClose = false;
    LONG m_lastWrittenOpenClose = 0;
    bool m_hasConvModeSnapshot = false;
    LONG m_convModeSnapshot = 0;
    bool m_hasLastWrittenConvMode = false;
    LONG m_lastWrittenConvMode = 0;
    // P0-2 D3: 非焦点实例热加载配置后推迟同步，待下次获焦时补齐
    bool m_pendingCompartmentSync = false;
    bool m_inputScopeAscii = false;
    ITfContext* m_lastInputScopeContext = nullptr;
    bool m_funcProviderAdvised = false;

    // 按键交互辅助状态
    bool m_multiRowExpanded;
    bool m_shiftTapArmed;
    bool m_shiftComboUsed;
    bool m_shiftActive;
    DWORD m_shiftDownTick;
};
