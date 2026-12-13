/// Windows TSF IME — ITfKeyEventSink、快捷键本地快判与远程 IPC 转发
///
/// 对应 DEV-TRACKER: V4.1–V4.2

#include "tsf_text_service.h"

#include <algorithm>

#include "app_container.h"
#include "app_state.h"
#include "debug_log.h"

// ---------------------------------------------------------------------------
// ITfKeyEventSink — 预判与焦点同步
// ---------------------------------------------------------------------------

STDMETHODIMP CTextService::OnSetFocus(BOOL fForeground)
{
    taishen::DebugLog(std::string("OnSetFocus(fForeground=") +
                      (fForeground ? "TRUE" : "FALSE") + ")");
    const bool isContainer = taishen::IsAppContainerProcess();
    if (!fForeground) {
        m_hasLastCaretRect = false;
        m_lastCaretIsFallback = false;
        m_hasPendingShow = false;
        ++m_caretSeq;
        m_editState.afterDigit = false;
        if (m_editState.HasBuffer() || m_editState.inCompose) {
            if (m_pFocusContext != nullptr && m_composition.IsActive()) {
                RunCompositionOp(m_pFocusContext,
                                 CEditSessionComposition::Op::Commit, "");
            }
            SendRemoteResetCommit();
            ClearRemoteState();
        }
        HideCandidateUi();
        NotifyServerFocusState(true, false, false);
        return S_OK;
    }
    if (!isContainer) {
        // P0-2 D3：仅在获焦时检查配置变更，失焦不再触发热重载/共享 Compartment 回写
        ReloadConfigIfChanged();
    }
    if (m_pendingCompartmentSync && IsThreadHoldingFocus()) {
        m_pendingCompartmentSync = false;
        SyncCompartmentsFromState("OnKeySinkFocus");
    }
    NotifyServerFocusState(true, true, true);
    return S_OK;
}

STDMETHODIMP CTextService::OnTestKeyDown(ITfContext* pic, WPARAM wParam,
                                         LPARAM lParam, BOOL* pfEaten)
{
    if (GetMessageExtraInfo() == taishen::kSynthesizedExtraInfo ||
        IsSecureMode()) {
        if (pfEaten != nullptr) {
            *pfEaten = FALSE;
        }
        return S_OK;
    }
    if (pic != nullptr && pic != m_lastInputScopeContext) {
        QueryContextInputScope(pic);
    }
    if (m_inputScopeAscii || IsContextKeyboardDisabled(pic)) {
        if (pfEaten != nullptr) {
            *pfEaten = FALSE;
        }
        return S_OK;
    }

    const int rawVk = static_cast<int>(wParam);
    const int effVk = taishen::NormalizeKeypad(rawVk);
    const bool vimPass = taishen::AppStateIsVimForeground(m_appCfg);
    if (m_renderClient.IsProtocolIncompatible()) {
        m_renderClient.TryReconnectIfMismatchDue();
    }
    const bool shiftRaw = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
    const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
    const bool superDown = ((GetKeyState(VK_LWIN) & 0x8000) != 0) ||
                           ((GetKeyState(VK_RWIN) & 0x8000) != 0);
    const bool keypad = taishen::IsKeypadKey(rawVk);
    const bool capsLock = (GetKeyState(VK_CAPITAL) & 0x0001) != 0;

    uint32_t mods = 0;
    uint32_t caps = taishen::kInterpCapsLower;
    taishen::BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown, superDown,
                                    keypad, capsLock, mods, caps);

    taishen::EditStateCache snap = m_editState;
    snap.SetVimApp(vimPass);
    snap.SetSecure(IsSecureMode());

    const uint8_t verdict = m_renderClient.ClassifyKey(
        snap, static_cast<uint32_t>(rawVk), mods, caps, m_renderSessionId);
    const bool eat = (verdict != taishen::kKeyVerdictPass);
    const bool shiftDown = shiftRaw || taishen::KeypadShiftEquivalent(rawVk);
    if (!eat) {
        taishen::UpdateAfterDigitOnPassthrough(
            m_editState.afterDigit, effVk, rawVk, shiftDown, ctrlDown, altDown);
    }
    taishen::DebugLog("OnTestKeyDown vk=" + std::to_string(wParam) +
                      " eat=" + (eat ? "T" : "F"));
    if (pfEaten != nullptr) {
        *pfEaten = eat ? TRUE : FALSE;
    }
    return S_OK;
}

STDMETHODIMP CTextService::OnTestKeyUp(ITfContext* /*pic*/, WPARAM wParam,
                                       LPARAM /*lParam*/, BOOL* pfEaten)
{
    if (GetMessageExtraInfo() == taishen::kSynthesizedExtraInfo) {
        if (pfEaten != nullptr) {
            *pfEaten = FALSE;
        }
        return S_OK;
    }

    if (m_renderClient.IsProtocolIncompatible()) {
        if (pfEaten != nullptr) {
            *pfEaten = FALSE;
        }
        return S_OK;
    }

    const bool vimPass = taishen::AppStateIsVimForeground(m_appCfg);
    if (pfEaten != nullptr) {
        *pfEaten = (wParam == VK_SHIFT || wParam == VK_LSHIFT || wParam == VK_RSHIFT) ||
                   (vimPass && taishen::IsVimModeKey(static_cast<int>(wParam)))
                       ? TRUE
                       : FALSE;
    }
    return S_OK;
}

// ---------------------------------------------------------------------------
// 远程引擎状态镜像与提交辅助
// ---------------------------------------------------------------------------

void CTextService::ClearRemoteState()
{
    m_editState.ClearComposition();
    m_viewCache.Clear();
    m_pinyin.clear();
    m_candidates.clear();
    m_multiRowExpanded = false;
    if (m_candidateUiElement != nullptr) {
        m_candidateUiElement->MarkUpdated(
            TF_CLUIE_COUNT | TF_CLUIE_SELECTION | TF_CLUIE_STRING |
            TF_CLUIE_PAGEINDEX | TF_CLUIE_CURRENTPAGE);
    }
}

void CTextService::SendRemoteResetCommit()
{
    taishen::ipc::CommitRequest req;
    req.sessionId = m_renderSessionId;
    req.hostPid = GetCurrentProcessId();
    m_renderClient.SendCommit(req);
}

void CTextService::SendRemoteCommitWithLog(const taishen::ipc::CommitRequest& cm)
{
    if (!m_renderClient.SendCommit(cm) && !cm.word.empty()) {
        taishen::ForceLog(
            "RemoteCommit FAILED (dropped user learning): pinyin=" + cm.pinyin +
            " word=" + cm.word + " index=" + std::to_string(cm.index));
    }
}

void CTextService::SyncRemoteModesFromPong()
{
    if (!taishen::IsAppContainerProcess() || m_remotePongSynced ||
        !m_renderClient.IsConnected()) {
        return;
    }
    const auto& pong = m_renderClient.LastPongInfo();
    if (!m_remoteTradOverride) {
        m_editState.SetTraditional(pong.traditional);
        m_appCfg.traditional_enabled = pong.traditional;
    }
    if (!m_remoteShuangpinOverride) {
        m_appCfg.shuangpin_mode = pong.shuangpin;
    }
    m_editState.SetAsciiPunct(pong.asciiPunct);
    m_appCfg.ascii_punct = pong.asciiPunct;
    m_appCfg.toolbar_enabled = pong.toolbarEnabled;
    m_remotePongSynced = true;
}

void CTextService::ApplyRemoteResponse(
    const taishen::ipc::CandidateListResponse& resp)
{
    m_editState.bufferUtf8 = resp.pinyin;
    m_editState.cursor = static_cast<uint8_t>((resp.cursor >= 0)
        ? (std::min)(static_cast<size_t>(resp.cursor), taishen::kEditStateBufferCap)
        : (std::min)(resp.pinyin.size(), taishen::kEditStateBufferCap));
    m_editState.special = (resp.inputMode >= 1 && resp.inputMode <= 3)
                              ? static_cast<uint8_t>(resp.inputMode)
                              : taishen::kSpecialModeNone;
    m_editState.semicolonActive = resp.semicolonActive;
    m_editState.inCompose = resp.inCompose;
    m_editState.pageLen = static_cast<uint8_t>(
        (std::min)(resp.candidates.size(), static_cast<size_t>(10)));
    m_editState.pageCursor =
        (resp.page > 0) ? static_cast<uint16_t>((std::min)(resp.page, 65535)) : 0u;
    m_editState.serverPostcardBytes = m_renderClient.LastServerStatePostcard();

    m_viewCache.preedit = resp.preedit;
    m_viewCache.syllableDisplay = resp.syllable;
    m_viewCache.composePrefix = resp.composePrefix;
    m_viewCache.candidates = resp.candidates;
    m_viewCache.page = resp.page;
    m_viewCache.totalPages = resp.totalPages;
    m_viewCache.totalCandidates = resp.totalCandidates;
    m_viewCache.pageSize = (resp.pageSize > 0) ? resp.pageSize : 5;
    m_viewCache.selectedIndex = resp.selectedIndex;
    m_viewCache.rawCursor = resp.cursor;
    m_viewCache.isSymbolPrefix = resp.symbolPrefix;

    m_pinyin = m_viewCache.preedit;
    m_candidates.clear();
    m_candidates.reserve(resp.candidates.size());
    for (const auto& item : resp.candidates) {
        m_candidates.push_back(item.text);
    }
    if (m_candidateUiElement != nullptr) {
        m_candidateUiElement->MarkUpdated(
            TF_CLUIE_COUNT | TF_CLUIE_SELECTION | TF_CLUIE_STRING |
            TF_CLUIE_PAGEINDEX | TF_CLUIE_CURRENTPAGE);
    }
}

void CTextService::CommitRemoteText(ITfContext* pic,
                                    const std::wstring& wideText,
                                    int caretOffset,
                                    const std::string& digitFollowText)
{
    // 全角转换已在 tsf_composition.cpp 提交路径内统一执行
    m_editState.afterDigit =
        !wideText.empty() && wideText.back() >= L'0' && wideText.back() <= L'9';
    m_committedText = wideText;
    const std::string utf8 = taishen::WideToUtf8(wideText);
    RunCompositionOp(pic, CEditSessionComposition::Op::Commit, utf8, caretOffset,
                     0, false, -1, digitFollowText);
}

// ---------------------------------------------------------------------------
// 按键主流程（本地快捷键/标点快判 + 50ms Server IPC 查询）
// ---------------------------------------------------------------------------

HRESULT CTextService::HandleRemoteKeyDown(ITfContext* pic, WPARAM wParam,
                                          LPARAM /*lParam*/, BOOL* pfEaten)
{
    auto finish = [pfEaten](bool eaten) -> HRESULT {
        if (pfEaten != nullptr) {
            *pfEaten = eaten ? TRUE : FALSE;
        }
        return S_OK;
    };

    if (pic != nullptr && pic != m_pFocusContext) {
        pic->AddRef();
        if (m_pFocusContext != nullptr) {
            m_pFocusContext->Release();
        }
        m_pFocusContext = pic;
        m_hasLastCaretRect = false;
        m_lastCaretIsFallback = false;
        m_hasPendingShow = false;
        ++m_caretSeq;
        m_inputScopeAscii = false;
        m_lastInputScopeContext = nullptr;
        taishen::DebugLog("OnKeyDown(remote): focus context synced from key event");
    }

    // 同进程内切换输入目标（Electron 页面路由、浏览器标签内切换表单）既不换
    // ITfContext 也不换宿主 HWND，OnSetFocus 不会触发，m_lastCaretRect 仍指向上
    // 一轮输入的输入框。新一轮输入的第一键必须作废该缓存，否则首帧 SendShow
    // 会先闪在旧位置，再由 SendMove 修正。判据用「上一轮已收尾」而非窗口变化：
    // 连续输入时 rawPinyin 非空，缓存保留（异步返回前仍可沿用上一帧坐标）。
    if (m_hasLastCaretRect && !m_editState.HasBuffer() &&
        !m_editState.inCompose) {
        m_hasLastCaretRect = false;
        m_lastCaretIsFallback = false;
        m_hasPendingShow = false;
        m_pendingFirstFrame = false;
        ++m_caretSeq;
        static std::atomic<ULONGLONG> s_lastStaleCaretLogTick{0};
        if (TaishenShouldEmitRateLimitedLog(s_lastStaleCaretLogTick, 5000)) {
            taishen::ForceLog("OnKeyDown: drop caret cache at new input start");
        }
    }

    if (IsSecureMode() || IsContextKeyboardDisabled(pic)) {
        HideCandidateUi();
        return finish(false);
    }
    if (pic != nullptr && pic != m_lastInputScopeContext) {
        QueryContextInputScope(pic);
    }
    if (m_inputScopeAscii) {
        if (m_editState.HasBuffer() || m_editState.inCompose) {
            SendRemoteResetCommit();
            ClearRemoteState();
        }
        HideCandidateUi();
        return finish(false);
    }

    const bool isContainer = taishen::IsAppContainerProcess();
    if (!isContainer) {
        ReloadConfigIfChanged();
    }

    const int rawVk = static_cast<int>(wParam);
    if (rawVk == VK_SHIFT || rawVk == VK_LSHIFT || rawVk == VK_RSHIFT) {
        if (!m_shiftActive) {
            m_shiftActive = true;
            m_shiftTapArmed = true;
            m_shiftComboUsed = false;
            m_shiftDownTick = GetTickCount();
        }
    } else {
        if (m_shiftActive) {
            m_shiftComboUsed = true;
        }
        m_shiftTapArmed = false;
    }

    if (IsThreadHoldingFocus()) {
        bool ascii = m_editState.IsAscii();
        taishen::AppStateApplyRemote(m_appCfg, ascii);
        m_editState.SetAscii(ascii);
        if (m_pendingCompartmentSync) {
            m_pendingCompartmentSync = false;
            SyncCompartmentsFromState("OnKeyDownPending");
        }
    }
    const bool inlinePreedit = taishen::AppStateInlinePreeditEnabled(m_appCfg);

    const int effVk = taishen::NormalizeKeypad(rawVk);
    const bool keypad = taishen::IsKeypadKey(rawVk);
    const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
    const bool superDown = ((GetKeyState(VK_LWIN) & 0x8000) != 0) ||
                           ((GetKeyState(VK_RWIN) & 0x8000) != 0);
    const bool shiftRaw = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
    const bool shiftDown = shiftRaw || taishen::KeypadShiftEquivalent(rawVk);
    const bool capsLock = (GetKeyState(VK_CAPITAL) & 0x0001) != 0;
    const auto& kb = taishen::GetKeyBindings();

    if (taishen::AppStateIsVimForeground(m_appCfg) &&
        taishen::IsVimModeKey(rawVk)) {
        return finish(false);
    }

    if (rawVk == VK_SHIFT || rawVk == VK_LSHIFT || rawVk == VK_RSHIFT) {
        return finish(false);
    }

    if (m_renderClient.IsProtocolIncompatible()) {
        if (m_editState.HasBuffer() && pic != nullptr &&
            m_composition.IsActive()) {
            RunCompositionOp(pic, CEditSessionComposition::Op::Commit,
                             m_editState.bufferUtf8);
        } else if (pic != nullptr && m_composition.IsActive()) {
            RunCompositionOp(pic, CEditSessionComposition::Op::Commit, "");
        }
        ClearRemoteState();
        HideCandidateUi();
        return finish(false);
    }

    // 本地快捷键（0 IPC 往返）
    if (effVk == VK_SPACE && ctrlDown && kb.toggleAsciiCtrlSpace) {
        if (m_editState.HasBuffer() || m_editState.inCompose) {
            if (pic != nullptr && m_composition.IsActive()) {
                RunCompositionOp(pic, CEditSessionComposition::Op::Commit, "");
            }
            SendRemoteResetCommit();
            ClearRemoteState();
        }
        const bool nextAscii = !m_editState.IsAscii();
        m_editState.SetAscii(nextAscii);
        if (IsThreadHoldingFocus()) {
            taishen::AppStateSetAsciiRemote(nextAscii);
        }
        SyncCompartmentsFromState("CtrlSpace");
        RefreshLangBarItem();
        HideCandidateUi();
        m_shiftTapArmed = false;
        return finish(true);
    }

    if (effVk == VK_SPACE && shiftDown && !ctrlDown && kb.toggleFullwidth == 1) {
        m_editState.SetFullWidth(!m_editState.IsFullWidth());
        SyncCompartmentsFromState("ShiftSpace");
        m_shiftTapArmed = false;
        return finish(true);
    }

    if (effVk == VK_OEM_PERIOD && ctrlDown && !shiftDown && kb.togglePunct == 1) {
        m_editState.SetAsciiPunct(!m_editState.IsAsciiPunct());
        SyncCompartmentsFromState("CtrlPeriod");
        return finish(true);
    }

    if (kb.toggleTraditionalKey != 0 && effVk == kb.toggleTraditionalKey &&
        ctrlDown && shiftDown) {
        ToggleTraditional();
        return finish(true);
    }

    if (effVk >= '1' && effVk <= '9' && ctrlDown && shiftDown) {
        return finish(true);
    }

    auto consumePrefixForPunct = [&](std::string& outPrefixUtf8) {
        outPrefixUtf8.clear();
        if (m_editState.inCompose) {
            outPrefixUtf8 = m_viewCache.composePrefix;
            SendRemoteResetCommit();
            ClearRemoteState();
        } else if (!m_viewCache.candidates.empty()) {
            // 经服务端实时选词，避免候选窗右键置顶/降权/删词后本地缓存过期导致标点带出旧首词
            taishen::ipc::CandidateListResponse resp;
            bool haveResp = false;
            // S4-2c-2b：投机消费——VK_SPACE(Confirm) 命中缓存投机帧时跳过 server 重算；
            // 任何异常无损落回下方原 KeyInput 路径。
            std::vector<uint8_t> specIntent;
            const uint8_t specVerdict = m_renderClient.ClassifyKey(
                m_editState, static_cast<uint32_t>(VK_SPACE), 0,
                taishen::kInterpCapsLower, m_renderSessionId, &specIntent);
            if (specVerdict == taishen::kKeyVerdictEatAndStep && !specIntent.empty() &&
                m_renderClient.TrySpecMatch(specIntent.data(), specIntent.size()) >= 0) {
                // Why: 同主路径——IPC 通不等于命中，consumed=false 时须回落 KeyInput。
                taishen::ipc::CandidateListResponse consumedResp;
                if (m_renderClient.SendHostConsumed(m_renderClient.LastStateHash(), specIntent,
                                                    m_renderSessionId, consumedResp) &&
                    consumedResp.eaten) {
                    resp = std::move(consumedResp);
                    haveResp = true;
                }
            }
            if (!haveResp) {
                taishen::ipc::KeyInputRequest req;
                req.seq = ++m_ipcKeySeq;
                req.sessionId = m_renderSessionId;
                req.hostPid = GetCurrentProcessId();
                req.vk = VK_SPACE;
                req.rawVk = VK_SPACE;
                req.asciiMode = m_editState.IsAscii();
                req.fresh = false;
                req.flags = 0;
                if (!isContainer || m_remoteTradOverride) {
                    req.flags |= taishen::ipc::kFlagHasTraditional;
                    if (m_editState.IsTraditional()) {
                        req.flags |= taishen::ipc::kFlagTraditional;
                    }
                }
                if (!isContainer || m_remoteShuangpinOverride) {
                    req.flags |= taishen::ipc::kFlagHasShuangpin;
                    if (m_appCfg.shuangpin_mode) {
                        req.flags |= taishen::ipc::kFlagShuangpin;
                    }
                }
                haveResp = m_renderClient.SendKeyInput(req, resp, 200);
            }
            if (haveResp && resp.eaten) {
                if (!resp.committed.empty() && !resp.inCompose) {
                    outPrefixUtf8 = resp.committed;
                } else if (resp.inCompose && !resp.composePrefix.empty()) {
                    outPrefixUtf8 = resp.composePrefix;
                    SendRemoteResetCommit();
                } else if (!resp.candidates.empty()) {
                    outPrefixUtf8 = resp.candidates[0].text;
                    SendRemoteResetCommit();
                }
                ClearRemoteState();
            } else {
                outPrefixUtf8 = m_viewCache.candidates[0].text;
                const bool isPrefix =
                    (m_viewCache.candidates[0].reasons &
                     taishen::ipc::kReasonPrefixWord) != 0;
                taishen::ipc::CommitRequest cm;
                cm.sessionId = m_renderSessionId;
                cm.hostPid = GetCurrentProcessId();
                cm.pinyin = m_editState.bufferUtf8;
                cm.word = outPrefixUtf8;
                cm.index = isPrefix ? -1 : 0;
                SendRemoteCommitWithLog(cm);
                ClearRemoteState();
            }
        } else if (m_editState.HasBuffer()) {
            SendRemoteResetCommit();
            ClearRemoteState();
        }
    };

    auto tryHandleRemotePunct = [&]() -> bool {
        if (m_editState.IsAscii() || m_editState.IsAsciiPunct() ||
            ctrlDown || altDown || (effVk >= 'A' && effVk <= 'Z')) {
            return false;
        }
        uint32_t mods = 0;
        uint32_t caps = taishen::kInterpCapsLower;
        taishen::BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown, superDown,
                                        keypad, capsLock, mods, caps);

        auto evalPunct = [&](bool afterDigitFlag,
                             taishen::DecodedKeyIntent& decoded) -> bool {
            taishen::EditStateCache probe = m_editState;
            probe.ClearComposition();
            probe.SetVimApp(false);
            probe.SetSecure(false);
            probe.afterDigit = afterDigitFlag;
            std::vector<uint8_t> intentBytes;
            const uint8_t verdict = m_renderClient.ClassifyKey(
                probe, static_cast<uint32_t>(rawVk), mods, caps,
                m_renderSessionId, &intentBytes);
            if (verdict != taishen::kKeyVerdictEatAndStep || intentBytes.empty()) {
                return false;
            }
            if (!taishen::DecodeKeyIntentPostcard(
                    intentBytes.data(), intentBytes.size(), decoded)) {
                taishen::ForceLog(
                    "tsf_key_sink: DecodeKeyIntentPostcard failed (unknown/invalid KeyIntent tag=" +
                    std::to_string(decoded.variant) +
                    " vk=" + std::to_string(rawVk) +
                    " bytes=" + std::to_string(intentBytes.size()) + ")");
                return false;
            }
            return decoded.IsTextOutput();
        };

        const bool hadDigitBefore = m_editState.afterDigit;
        const bool hasActiveInput = m_editState.HasBuffer() ||
                                    m_editState.inCompose ||
                                    !m_viewCache.candidates.empty();
        taishen::DecodedKeyIntent probeIntent;
        if (!evalPunct(hadDigitBefore, probeIntent)) {
            return false;
        }

        std::string prefix;
        if (hasActiveInput) {
            consumePrefixForPunct(prefix);
        }
        const bool evalAfterDigit =
            hasActiveInput
                ? (!prefix.empty() && prefix.back() >= '0' && prefix.back() <= '9')
                : hadDigitBefore;
        taishen::DecodedKeyIntent finalIntent = probeIntent;
        if (evalAfterDigit != hadDigitBefore) {
            evalPunct(evalAfterDigit, finalIntent);
        }

        const std::string finalUtf8 = finalIntent.TextUtf8();
        // 无拼音前缀且当前 afterDigit=false 时，向 interp 探测 afterDigit=true 对应输出；
        // 若与正常输出不同（仅小数点 '.' vs '。'），作为 digitFollowText 传入编辑会话核对光标前真实字符。
        std::string digitFallback;
        if (prefix.empty() && !evalAfterDigit) {
            taishen::DecodedKeyIntent digitIntent;
            if (evalPunct(true, digitIntent)) {
                const std::string digitUtf8 = digitIntent.TextUtf8();
                if (!digitUtf8.empty() && digitUtf8 != finalUtf8) {
                    digitFallback = digitUtf8;
                }
            }
        }

        taishen::UpdatePunctStateFromDecodedIntent(m_editState, finalIntent);
        const std::wstring committed =
            taishen::Utf8ToWide(prefix) + taishen::Utf8ToWide(finalUtf8);
        CommitRemoteText(pic, committed, finalIntent.CaretOffset(), digitFallback);
        HideCandidateUi();
        m_shiftTapArmed = false;
        return true;
    };

    // hard backoff 或服务端词库未就绪且无活跃输入时直接透传
    if ((m_renderClient.IsInHardBackoff() || !m_renderClient.IsServerDictReady()) &&
        !m_editState.HasBuffer() && !m_editState.inCompose) {
        return finish(false);
    }

    bool routeToServer = false;
    bool isPaginationKey = false;
    bool collapseMultiRow = false;

    if (m_editState.inCompose &&
        (effVk == VK_RETURN || (effVk == VK_BACK && !ctrlDown))) {
        routeToServer = true;
    }

    if (!routeToServer &&
        (m_editState.special == taishen::kSpecialModeCalculator ||
         m_editState.special == taishen::kSpecialModeNumberUpper ||
         m_editState.special == taishen::kSpecialModeUnicode)) {
        const bool isSpecialDigit =
            (!shiftRaw || effVk == '8' || effVk == '9' || effVk == '0') &&
            (effVk >= '0' && effVk <= '9');
        const bool isSpecialCalcOp =
            (m_editState.special == taishen::kSpecialModeCalculator ||
             m_editState.special == taishen::kSpecialModeNumberUpper) &&
            ((keypad &&
              (rawVk == VK_ADD || rawVk == VK_SUBTRACT ||
               rawVk == VK_MULTIPLY || rawVk == VK_DIVIDE ||
               rawVk == VK_DECIMAL || rawVk == VK_SEPARATOR)) ||
             (!shiftRaw &&
              (effVk == VK_OEM_PERIOD || effVk == VK_OEM_PLUS ||
               effVk == VK_OEM_MINUS || effVk == VK_OEM_2 ||
               effVk == VK_OEM_5)) ||
             (shiftRaw && effVk == '6'));
        if (isSpecialDigit || isSpecialCalcOp) {
            routeToServer = true;
        }
    }

    if (!routeToServer && !m_viewCache.candidates.empty()) {
        const bool plusMinus =
            (effVk == VK_OEM_PLUS || effVk == VK_OEM_MINUS) &&
            (keypad ? kb.pageNumpad : kb.pageMinusEqual);
        const bool commaPeriod =
            (effVk == VK_OEM_COMMA || effVk == VK_OEM_PERIOD) &&
            !keypad && !shiftDown && kb.pageCommaPeriod;
        if (effVk == VK_PRIOR || effVk == VK_NEXT || plusMinus || commaPeriod) {
            routeToServer = true;
            isPaginationKey = true;
        }
    }

    if (!routeToServer && (effVk == VK_OEM_4 || effVk == VK_OEM_6) &&
        !shiftDown && kb.pageBrackets && !m_viewCache.candidates.empty()) {
        routeToServer = true;
    }

    if (!routeToServer && effVk == VK_OEM_1 && !shiftRaw &&
        m_editState.semicolonActive) {
        routeToServer = true;
        collapseMultiRow = true;
    }

    // 全拼显式隔音符 '（xi'an / fan'gan）：全拼非空输入态路由至服务端处理
    if (!routeToServer && effVk == VK_OEM_7 && !shiftRaw && !ctrlDown && !altDown &&
        !m_editState.IsAscii() && !m_appCfg.shuangpin_mode &&
        !m_editState.inCompose && m_editState.special == taishen::kSpecialModeNone &&
        m_editState.HasBuffer()) {
        routeToServer = true;
        collapseMultiRow = true;
    }

    if (!routeToServer) {
        if (tryHandleRemotePunct()) {
            return finish(true);
        }

        if (effVk >= 'A' && effVk <= 'Z') {
            if (ctrlDown || altDown || m_editState.IsAscii()) {
                return finish(false);
            }
            if (capsLock || shiftRaw) {
                std::string prefix;
                consumePrefixForPunct(prefix);
                const wchar_t ch = static_cast<wchar_t>(
                    (capsLock && shiftRaw) ? (effVk + ('a' - 'A')) : effVk);
                std::wstring committed = taishen::Utf8ToWide(prefix);
                committed.push_back(ch);
                CommitRemoteText(pic, committed, -1);
                HideCandidateUi();
                m_shiftTapArmed = false;
                return finish(true);
            }
            m_editState.afterDigit = false;
            routeToServer = true;
            collapseMultiRow = true;
        } else if (effVk == VK_UP || effVk == VK_DOWN) {
            if (m_viewCache.candidates.empty()) {
                return finish(false);
            }
            m_multiRowExpanded = (effVk == VK_DOWN);
            UpdateCandidateWindow(pic);
            return finish(true);
        } else if (effVk == VK_ESCAPE) {
            if (m_editState.HasBuffer() || m_editState.inCompose) {
                if (pic != nullptr && m_composition.IsActive()) {
                    RunCompositionOp(pic, CEditSessionComposition::Op::Commit, "");
                }
                SendRemoteResetCommit();
                ClearRemoteState();
                HideCandidateUi();
            }
            return finish(false);
        } else if (effVk == VK_RETURN) {
            if (m_editState.HasBuffer()) {
                const std::wstring pyWide =
                    taishen::Utf8ToWide(m_editState.bufferUtf8);
                CommitRemoteText(pic, pyWide, -1);
                SendRemoteResetCommit();
                ClearRemoteState();
                HideCandidateUi();
                m_shiftTapArmed = false;
                return finish(true);
            }
            return finish(false);
        } else if (effVk == VK_SPACE) {
            if (m_viewCache.candidates.empty() && !m_editState.inCompose) {
                return finish(false);
            }
            // 统一交服务端引擎实时选词，确保右键置顶/降权/删词后与候选窗所见严格一致
            routeToServer = true;
        } else if (!keypad && effVk >= '1' && effVk <= '9') {
            if (m_viewCache.isSymbolPrefix ||
                !m_viewCache.candidates.empty() ||
                m_editState.HasBuffer() ||
                m_editState.inCompose) {
                routeToServer = true;
            } else {
                taishen::UpdateAfterDigitOnPassthrough(
                    m_editState.afterDigit, effVk, rawVk, shiftDown, ctrlDown, altDown);
                return finish(false);
            }
        } else if (effVk >= '0' && effVk <= '9') {
            if (m_editState.HasBuffer() || m_editState.inCompose) {
                return finish(true);
            }
            taishen::UpdateAfterDigitOnPassthrough(
                m_editState.afterDigit, effVk, rawVk, shiftDown, ctrlDown, altDown);
            return finish(false);
        } else if (effVk == VK_BACK) {
            if (m_editState.HasBuffer() || m_editState.inCompose) {
                routeToServer = true;
                collapseMultiRow = true;
            } else {
                return finish(false);
            }
        } else if (effVk == VK_TAB) {
            if (m_editState.HasBuffer()) {
                routeToServer = true;
                collapseMultiRow = true;
            } else {
                return finish(false);
            }
        } else if (effVk == VK_LEFT || effVk == VK_RIGHT ||
                   effVk == VK_HOME || effVk == VK_END) {
            if (m_editState.HasBuffer() && !altDown) {
                routeToServer = true;
            } else {
                return finish(false);
            }
        } else if (effVk == VK_DELETE && ctrlDown) {
            if (!m_viewCache.candidates.empty()) {
                routeToServer = true;
                collapseMultiRow = true;
            } else {
                return finish(false);
            }
        } else {
            taishen::UpdateAfterDigitOnPassthrough(
                m_editState.afterDigit, effVk, rawVk, shiftDown, ctrlDown, altDown);
            return finish(false);
        }
    }

    if (!routeToServer) {
        taishen::UpdateAfterDigitOnPassthrough(
            m_editState.afterDigit, effVk, rawVk, shiftDown, ctrlDown, altDown);
        return finish(false);
    }

    // 同步 SendKeyInput（200ms 上限，兼顾神经 LM 重排与选词落盘抖动）
    taishen::ipc::KeyInputRequest req;
    req.seq = ++m_ipcKeySeq;
    req.sessionId = m_renderSessionId;
    req.hostPid = GetCurrentProcessId();
    req.vk = static_cast<uint32_t>(effVk);
    req.rawVk = static_cast<uint32_t>(rawVk);
    req.modifiers = (shiftRaw ? taishen::ipc::kModShift : 0u) |
                    (ctrlDown ? taishen::ipc::kModCtrl : 0u) |
                    (altDown ? taishen::ipc::kModAlt : 0u) |
                    (capsLock ? taishen::ipc::kModCapsLock : 0u);
    req.asciiMode = m_editState.IsAscii();
    req.fresh = !m_editState.HasBuffer() && !m_editState.inCompose;
    req.flags = 0;
    if (!isContainer || m_remoteTradOverride) {
        req.flags |= taishen::ipc::kFlagHasTraditional;
        if (m_editState.IsTraditional()) {
            req.flags |= taishen::ipc::kFlagTraditional;
        }
    }
    if (!isContainer || m_remoteShuangpinOverride) {
        req.flags |= taishen::ipc::kFlagHasShuangpin;
        if (m_appCfg.shuangpin_mode) {
            req.flags |= taishen::ipc::kFlagShuangpin;
        }
    }

    // S4-2c-2b：投机消费——本地 classify 命中缓存投机帧时跳过 server 重算；
    // 回包照常驱动渲染，任何异常无损落回下方原 KeyInput 路径。
    taishen::ipc::CandidateListResponse resp;
    bool ipcOk = false;
    std::vector<uint8_t> specIntent;
    uint32_t specMods = 0;
    uint32_t specCaps = taishen::kInterpCapsLower;
    taishen::BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown, superDown,
                                    keypad, capsLock, specMods, specCaps);
    const uint8_t specVerdict = m_renderClient.ClassifyKey(
        m_editState, static_cast<uint32_t>(rawVk), specMods, specCaps,
        m_renderSessionId, &specIntent);
    if (specVerdict == taishen::kKeyVerdictEatAndStep && !specIntent.empty() &&
        m_renderClient.TrySpecMatch(specIntent.data(), specIntent.size()) >= 0) {
        // Why: SendHostConsumed 成功只代表 IPC 通，命中与否由 runtime 裁决（路径 C 会回
        // consumed=false 且零触碰权威态）。未命中必须落回 KeyInput 重发，否则该键被吞掉丢失。
        taishen::ipc::CandidateListResponse consumedResp;
        if (m_renderClient.SendHostConsumed(m_renderClient.LastStateHash(), specIntent,
                                            m_renderSessionId, consumedResp) &&
            consumedResp.eaten) {
            resp = std::move(consumedResp);
            ipcOk = true;
        }
    }

    LARGE_INTEGER qpcFreq{}, qpcStart{}, qpcEnd{};
    QueryPerformanceFrequency(&qpcFreq);
    if (!ipcOk) {
        // F4b：投机未命中但本地 classify 已产出 EatAndStep 意图 → 随 KeyInput 带上，
        // server 走 StepEvent 直接路径；v5 旧 server 忽略此字段仍走 16 路由。
        if (specVerdict == taishen::kKeyVerdictEatAndStep && !specIntent.empty()) {
            req.intentB64 = taishen::Base64Encode(specIntent.data(), specIntent.size());
        }
        QueryPerformanceCounter(&qpcStart);
        ipcOk = m_renderClient.SendKeyInput(req, resp, 200);
        QueryPerformanceCounter(&qpcEnd);
    }
    const double elapsedMs =
        (qpcFreq.QuadPart > 0)
            ? (static_cast<double>(qpcEnd.QuadPart - qpcStart.QuadPart) * 1000.0 /
               static_cast<double>(qpcFreq.QuadPart))
            : 0.0;

    if (!ipcOk) {
        // 空格/数字选词超时时优先用本地缓存候选上屏，避免直接吐出原始拼音
        int fallbackIdx = -1;
        if (!m_editState.inCompose && !m_viewCache.isSymbolPrefix) {
            if (effVk == VK_SPACE) {
                fallbackIdx = 0;
            } else if (!keypad && effVk >= '1' && effVk <= '9') {
                fallbackIdx = static_cast<int>(effVk - '1');
            }
        }
        if (fallbackIdx >= 0 &&
            static_cast<size_t>(fallbackIdx) < m_viewCache.candidates.size()) {
            const auto& cand =
                m_viewCache.candidates[static_cast<size_t>(fallbackIdx)];
            taishen::ForceLog(
                "RemoteKeyInput FAILED/TIMEOUT vk=" + std::to_string(rawVk) +
                " fresh=" + (req.fresh ? "1" : "0") +
                " ms=" + std::to_string(static_cast<int>(elapsedMs + 0.5)) +
                " -> fallback cached candidate idx=" +
                std::to_string(fallbackIdx));
            CommitRemoteText(pic, taishen::Utf8ToWide(cand.text), -1);
            const bool isPrefix =
                (cand.reasons & taishen::ipc::kReasonPrefixWord) != 0;
            taishen::ipc::CommitRequest cm;
            cm.sessionId = m_renderSessionId;
            cm.hostPid = GetCurrentProcessId();
            cm.pinyin = m_editState.bufferUtf8;
            cm.word = cand.text;
            cm.index = isPrefix ? -1 : fallbackIdx;
            SendRemoteCommitWithLog(cm);
            ClearRemoteState();
            HideCandidateUi();
            m_shiftTapArmed = false;
            return finish(true);
        }

        taishen::ForceLog(
            "RemoteKeyInput FAILED/TIMEOUT vk=" + std::to_string(rawVk) +
            " fresh=" + (req.fresh ? "1" : "0") +
            " ms=" + std::to_string(static_cast<int>(elapsedMs + 0.5)) +
            " -> passthrough");
        if (m_editState.HasBuffer() && pic != nullptr &&
            m_composition.IsActive()) {
            RunCompositionOp(pic, CEditSessionComposition::Op::Commit,
                             m_editState.bufferUtf8);
        }
        ClearRemoteState();
        HideCandidateUi();
        return finish(false);
    }
    SyncRemoteModesFromPong();

    const std::string top1 =
        resp.candidates.empty() ? "-" : resp.candidates[0].text;
    const std::string logLine =
        "RemoteKeyInput: vk=" + std::to_string(rawVk) +
        " fresh=" + (req.fresh ? "1" : "0") +
        " eaten=" + (resp.eaten ? "1" : "0") +
        " ms=" + std::to_string(elapsedMs).substr(0, 5) +
        " cands=" + std::to_string(resp.candidates.size()) +
        " top1=" + top1;
    taishen::DebugLog(logLine);
    if (isContainer && (req.fresh || elapsedMs > 20.0)) {
        taishen::ForceLog(logLine);
    }

    if (isPaginationKey && !resp.eaten) {
        if (tryHandleRemotePunct()) {
            return finish(true);
        }
        return finish(false);
    }

    if (!resp.eaten) {
        return finish(false);
    }

    if (collapseMultiRow) {
        m_multiRowExpanded = false;
    }

    ApplyRemoteResponse(resp);

    if (!resp.committed.empty() && !resp.inCompose) {
        CommitRemoteText(pic, taishen::Utf8ToWide(resp.committed), -1);
        ClearRemoteState();
        HideCandidateUi();
        m_shiftTapArmed = false;
        return finish(true);
    }

    if (!m_pinyin.empty() || m_editState.inCompose) {
        if (inlinePreedit) {
            SyncComposition(pic, "");
        } else if (m_composition.IsActive()) {
            RunCompositionOp(pic, CEditSessionComposition::Op::Commit, "");
        }
        UpdateCandidateWindow(pic);
        return finish(true);
    }

    if (pic != nullptr && m_composition.IsActive()) {
        RunCompositionOp(pic, CEditSessionComposition::Op::Commit, "");
    }
    HideCandidateUi();
    return finish(true);
}

STDMETHODIMP CTextService::OnKeyDown(ITfContext* pic, WPARAM wParam,
                                     LPARAM lParam, BOOL* pfEaten)
{
    if (GetMessageExtraInfo() == taishen::kSynthesizedExtraInfo) {
        if (pfEaten != nullptr) {
            *pfEaten = FALSE;
        }
        return S_OK;
    }

    return HandleRemoteKeyDown(pic, wParam, lParam, pfEaten);
}

STDMETHODIMP CTextService::OnKeyUp(ITfContext* pic, WPARAM wParam,
                                   LPARAM /*lParam*/, BOOL* pfEaten)
{
    if (GetMessageExtraInfo() == taishen::kSynthesizedExtraInfo) {
        if (pfEaten != nullptr) {
            *pfEaten = FALSE;
        }
        return S_OK;
    }

    // 0.2.26 Shift tap 中英切换（<500ms、无其他键、无 Ctrl/Alt 组合）
    if (wParam == VK_SHIFT || wParam == VK_LSHIFT || wParam == VK_RSHIFT) {
        const bool armed = m_shiftTapArmed;
        const bool combo = m_shiftComboUsed;
        const DWORD dur = GetTickCount() - m_shiftDownTick;
        m_shiftTapArmed = false;
        m_shiftComboUsed = false;
        m_shiftActive = false;
        const bool curAscii = m_editState.IsAscii();
        taishen::DebugLog(
            "Shift keyup: armed=" + std::to_string(armed) +
            " combo=" + std::to_string(combo) +
            " dur=" + std::to_string(dur) +
            " bind=" + std::to_string(taishen::GetKeyBindings().toggleAsciiShift) +
            " ascii=" + std::to_string(curAscii ? 1 : 0));
        if (armed && !combo) {
            const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
            const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
            if (dur < 500 && !ctrlDown && !altDown &&
                taishen::GetKeyBindings().toggleAsciiShift) {
                const bool hasPinyin =
                    m_editState.HasBuffer() || m_editState.inCompose;
                if (hasPinyin) {
                    const std::string pinyin = m_editState.bufferUtf8;
                    SendRemoteResetCommit();
                    ClearRemoteState();
                    m_editState.SetAscii(true);
                    if (IsThreadHoldingFocus()) {
                        taishen::AppStateSetAsciiRemote(true);
                    }
                    if (pic != nullptr && !pinyin.empty()) {
                        CommitRemoteText(pic, taishen::Utf8ToWide(pinyin), -1);
                    }
                    HideCandidateUi();
                } else {
                    const bool nextAscii = !m_editState.IsAscii();
                    m_editState.SetAscii(nextAscii);
                    if (IsThreadHoldingFocus()) {
                        taishen::AppStateSetAsciiRemote(nextAscii);
                    }
                    HideCandidateUi();
                }
                SyncCompartmentsFromState("ShiftTap");
                RefreshLangBarItem();
            }
        }
        m_shiftTapArmed = false;
    }

    // V0.2.36 vim_mode：vim 键（Esc/Ctrl+C/Ctrl+[）keyup 到达后切换为英文
    if (taishen::AppStateIsVimForeground(m_appCfg) &&
        taishen::IsVimModeKey(static_cast<int>(wParam))) {
        if (!m_editState.IsAscii()) {
            m_editState.SetAscii(true);
            if (IsThreadHoldingFocus()) {
                taishen::AppStateSetAsciiRemote(true);
            }
            if (m_editState.HasBuffer() || m_editState.inCompose) {
                SendRemoteResetCommit();
                ClearRemoteState();
            }
            HideCandidateUi();
            SyncCompartmentsFromState("VimEsc");
            RefreshLangBarItem();
        }
    }

    if (pfEaten != nullptr) {
        *pfEaten = FALSE;
    }
    return S_OK;
}

STDMETHODIMP CTextService::OnPreservedKey(ITfContext* /*pic*/, REFGUID /*rguid*/,
                                          BOOL* pfEaten)
{
    if (pfEaten != nullptr) {
        *pfEaten = FALSE;
    }
    return S_OK;
}
