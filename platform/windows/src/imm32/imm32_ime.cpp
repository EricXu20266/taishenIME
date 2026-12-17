/// 泰深输入法 IMM32 兼容层 — Server IPC 薄壳（V3.2）
///
/// 背景：老游戏（LOL Scaleform GFxIME / War3 / 帝国时代等）通过 IMM32 协议
/// 调用输入法，不激活 TSF。V3.2 起本 DLL 摘除内置 Rust 引擎与 D2D/DWrite，
/// 仅保留标准 IMM32 导出、HIMC 组合/结果串状态机与 `TRANSMSGLIST` 消息泵，
/// 词库查询与候选窗渲染统一经命名管道交由 `taishen_server.exe` 完成。
///
/// 安全铁律（BUG-2026-10-31-01）：
/// - winlogon/LogonUI/consent/csrss/smss/services 登录会话宿主直接拒绝服务；
/// - `DllMain(DLL_PROCESS_DETACH)` 严禁任何 UI / IPC / 非平凡析构，客户端句柄
///   采用堆上按需创建、进程退出由系统回收，绝不在 loader lock 下阻塞或触碰已卸载代码。

#include <windows.h>
#include <immdev.h>
#include <imm.h>

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <cwctype>
#include <deque>
#include <mutex>
#include <string>
#include <unordered_map>
#include <vector>

#include "config_reader.h"
#include "app_state.h"
#include "debug_log.h"
#include "imm32_ipc.h"
#include "ipc_render_client.h"
#include "render_ipc.h"
#include "tsf_keyevent.h"

#pragma comment(lib, "imm32.lib")

namespace {

std::wstring GetLayoutRegPath()
{
    return L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\E0C00804";
}

bool RegSetString(HKEY root, const std::wstring& subKey,
                  const std::wstring& name, const std::wstring& value)
{
    HKEY hKey = nullptr;
    if (RegCreateKeyExW(root, subKey.c_str(), 0, nullptr, 0, KEY_WRITE,
                        nullptr, &hKey, nullptr) != ERROR_SUCCESS) {
        return false;
    }
    const DWORD bytes = static_cast<DWORD>((value.size() + 1) * sizeof(wchar_t));
    const LSTATUS ret = RegSetValueExW(
        hKey, name.c_str(), 0, REG_SZ,
        reinterpret_cast<const BYTE*>(value.c_str()), bytes);
    RegCloseKey(hKey);
    return ret == ERROR_SUCCESS;
}

} // namespace

// ---------------------------------------------------------------------------
// IMM32 标准导出函数
// ---------------------------------------------------------------------------

BOOL WINAPI ImeInquire(LPIMEINFO lpIMEInfo, LPWSTR lpszWndCls,
                       DWORD /*dwSystemInfoFlags*/)
{
    if (IsSystemLogonHost()) {
        return FALSE;
    }
    EnsureImeWndClass();
    if (lpIMEInfo != nullptr) {
        ZeroMemory(lpIMEInfo, sizeof(IMEINFO));
        lpIMEInfo->dwPrivateDataSize = 0;
        lpIMEInfo->fdwProperty =
            IME_PROP_AT_CARET | IME_PROP_UNICODE | IME_PROP_SPECIAL_UI;
        lpIMEInfo->fdwConversionCaps = IME_CMODE_NATIVE | IME_CMODE_FULLSHAPE;
        lpIMEInfo->fdwSentenceCaps = IME_SMODE_NONE;
        lpIMEInfo->fdwUICaps = 0;
        lpIMEInfo->fdwSCSCaps = 0;
        lpIMEInfo->fdwSelectCaps = 0;
    }
    if (lpszWndCls != nullptr) {
        wcsncpy_s(lpszWndCls, IME_UI_CLASS_NAME_SIZE, kImeWndClass, _TRUNCATE);
    }
    return TRUE;
}

DWORD WINAPI ImeConversionList(HIMC /*hIMC*/, LPCWSTR /*lpSrc*/,
                               LPCANDIDATELIST lpDst, DWORD dwBufLen,
                               UINT /*uFlag*/)
{
    if (IsSystemLogonHost() || !EnsureClientReady()) {
        return 0;
    }

    std::vector<std::wstring> cands;
    int selectedIndex = 0;
    {
        std::lock_guard<std::mutex> lock(g_ipcMutex);
        if (g_viewCache.candidates.empty()) {
            return 0;
        }
        cands.reserve(g_viewCache.candidates.size());
        for (const auto& item : g_viewCache.candidates) {
            cands.push_back(taishen::Utf8ToWide(item.text));
        }
        selectedIndex = g_viewCache.selectedIndex;
    }

    DWORD needed = sizeof(CANDIDATELIST) +
                   static_cast<DWORD>((cands.size() - 1) * sizeof(DWORD));
    for (const auto& w : cands) {
        needed += static_cast<DWORD>((w.size() + 1) * sizeof(wchar_t));
    }
    if (lpDst == nullptr || dwBufLen < needed) {
        return 0;
    }

    lpDst->dwSize = needed;
    lpDst->dwStyle = 0;
    lpDst->dwCount = static_cast<DWORD>(cands.size());
    lpDst->dwSelection =
        (selectedIndex >= 0 && static_cast<size_t>(selectedIndex) < cands.size())
            ? static_cast<DWORD>(selectedIndex)
            : 0;
    lpDst->dwPageStart = 0;
    lpDst->dwPageSize = static_cast<DWORD>(cands.size());

    DWORD offset = static_cast<DWORD>(sizeof(CANDIDATELIST) +
                                      (cands.size() - 1) * sizeof(DWORD));
    for (size_t i = 0; i < cands.size(); ++i) {
        lpDst->dwOffset[i] = offset;
        wchar_t* dst = reinterpret_cast<wchar_t*>(
            reinterpret_cast<BYTE*>(lpDst) + offset);
        const size_t avail = (dwBufLen - offset) / sizeof(wchar_t);
        wcsncpy_s(dst, avail, cands[i].c_str(), _TRUNCATE);
        offset += static_cast<DWORD>((cands[i].size() + 1) * sizeof(wchar_t));
    }
    return 1;
}

BOOL WINAPI ImeConfigure(HKL /*hKL*/, HWND /*hWnd*/, DWORD /*dwMode*/,
                         LPVOID /*lpData*/)
{
    if (IsSystemLogonHost() || !EnsureClientReady()) {
        return FALSE;
    }
    std::lock_guard<std::mutex> lock(g_ipcMutex);
    return Client().SendOpenSettings(0) ? TRUE : FALSE;
}

BOOL WINAPI ImeDestroy(UINT_PTR /*uForce*/)
{
    if (IsSystemLogonHost()) {
        return TRUE;
    }
    g_composing = false;
    g_candidateOpen = false;
    g_candidateNotified = false;
    g_activeHimc = nullptr;
    {
        std::lock_guard<std::mutex> strLock(g_strMutex);
        g_compString.clear();
        g_resultString.clear();
    }
    std::lock_guard<std::mutex> ipcLock(g_ipcMutex);
    g_editState.ClearComposition();
    g_viewCache.Clear();
    if (g_clientPtr != nullptr) {
        g_clientPtr->SendHide(g_renderSessionId);
        g_clientPtr->Disconnect();
    }
    return TRUE;
}

LRESULT WINAPI ImeEscape(HIMC /*hIMC*/, UINT uEscape, LPVOID /*lpData*/)
{
    return (uEscape == IME_ESC_QUERY_SUPPORT) ? 1 : 0;
}

BOOL WINAPI ImeProcessKey(HIMC /*hIMC*/, UINT uVirKey, LPARAM /*lParam*/,
                          CONST LPBYTE lpbKeyState)
{
    if (IsSystemLogonHost() || !EnsureClientReady()) {
        return FALSE;
    }
    const int rawVk = static_cast<int>(uVirKey);
    const bool shiftRaw = KeyDownInState(VK_SHIFT, lpbKeyState);
    const bool ctrlDown = KeyDownInState(VK_CONTROL, lpbKeyState);
    const bool altDown = KeyDownInState(VK_MENU, lpbKeyState);
    const bool superDown = KeyDownInState(VK_LWIN, lpbKeyState) ||
                           KeyDownInState(VK_RWIN, lpbKeyState);
    const bool keypad = taishen::IsKeypadKey(rawVk);
    const bool capsLock = CapsLockInState(lpbKeyState);

    uint32_t mods = 0;
    uint32_t caps = taishen::kInterpCapsLower;
    taishen::BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown, superDown,
                                    keypad, capsLock, mods, caps);

    std::lock_guard<std::mutex> lock(g_ipcMutex);
    if (Client().IsProtocolIncompatible()) {
        Client().TryReconnectIfMismatchDue();
    }

    taishen::EditStateCache snap = g_editState;
    snap.SetVimApp(taishen::AppStateIsVimForeground(g_appCfg));

    const uint8_t verdict = Client().ClassifyKey(
        snap, static_cast<uint32_t>(rawVk), mods, caps, g_renderSessionId);
    const bool eat = (verdict != taishen::kKeyVerdictPass);
    // B1/F5：透传判定路径不再本地维护 afterDigit——权威 punct 状态由 core::step 维护，
    // DLL 侧镜像经 server 回包更新（ApplyRemoteResponseLocked）。
    if (!eat) {
        // B1/F5：透传事实上报——刚透传的按键成为光标前新事实（core 权威维护 punct 状态）。
        // 与 TSF OnTestKeyDown !eat 分支共用 ReportSurroundingPassthrough，补齐 IMM32 留置。
        const int effVk = taishen::NormalizeKeypad(rawVk);
        const bool shiftDown = shiftRaw || taishen::KeypadShiftEquivalent(rawVk);
        taishen::ReportSurroundingPassthrough(g_editState, Client(),
                                              g_renderSessionId, effVk, rawVk,
                                              shiftDown, ctrlDown, altDown);
    }
    return eat ? TRUE : FALSE;
}

BOOL WINAPI ImeSelect(HIMC hIMC, BOOL fSelect)
{
    if (IsSystemLogonHost()) {
        return FALSE;
    }
    if (fSelect) {
        if (!EnsureClientReady()) {
            return FALSE;
        }
        g_activeHimc = hIMC;
        std::lock_guard<std::mutex> lock(g_ipcMutex);
        ReloadConfigIfChangedLocked();
        bool ascii = g_editState.IsAscii();
        taishen::AppStateApplyRemote(g_appCfg, ascii);
        g_editState.SetAscii(ascii);
        Client().EnsureServerRunning(GetDllDir());
    } else {
        ClearPendingMessages(hIMC);
        g_composing = false;
        g_candidateOpen = false;
        g_candidateNotified = false;
        {
            std::lock_guard<std::mutex> strLock(g_strMutex);
            g_compString.clear();
            g_resultString.clear();
        }
        std::lock_guard<std::mutex> ipcLock(g_ipcMutex);
        if (g_editState.HasBuffer() || g_editState.inCompose) {
            SendRemoteResetCommitLocked();
        }
        g_editState.ClearComposition();
        g_viewCache.Clear();
        Client().SendHide(g_renderSessionId);
        g_activeHimc = nullptr;
    }
    return TRUE;
}

BOOL WINAPI ImeSetActiveContext(HIMC hIMC, BOOL fActivate)
{
    if (IsSystemLogonHost()) {
        return TRUE;
    }
    if (!fActivate) {
        ClearPendingMessages(hIMC);
        g_composing = false;
        g_candidateOpen = false;
        g_candidateNotified = false;
        {
            std::lock_guard<std::mutex> strLock(g_strMutex);
            g_compString.clear();
            g_resultString.clear();
        }
        if (g_clientInitialized) {
            std::lock_guard<std::mutex> ipcLock(g_ipcMutex);
            if (g_editState.HasBuffer() || g_editState.inCompose) {
                SendRemoteResetCommitLocked();
            }
            g_editState.ClearComposition();
            g_viewCache.Clear();
            Client().SendHide(g_renderSessionId);
        }
    }
    return TRUE;
}

UINT WINAPI ImeToAsciiEx(UINT uVirKey, UINT /*uChar*/,
                         CONST LPBYTE lpbKeyState,
                         LPTRANSMSGLIST lpTransMsgList, UINT /*fuState*/,
                         HIMC hIMC)
{
    if (IsSystemLogonHost() || !EnsureClientReady() || lpTransMsgList == nullptr) {
        return 0;
    }

    {
        std::lock_guard<std::mutex> lock(g_strMutex);
        g_resultString.clear();
    }

    const int rawVk = static_cast<int>(uVirKey);
    const int effVk = taishen::NormalizeKeypad(rawVk);
    const bool keypad = taishen::IsKeypadKey(rawVk);
    const bool ctrlDown = KeyDownInState(VK_CONTROL, lpbKeyState);
    const bool altDown = KeyDownInState(VK_MENU, lpbKeyState);
    const bool superDown = KeyDownInState(VK_LWIN, lpbKeyState) ||
                           KeyDownInState(VK_RWIN, lpbKeyState);
    const bool shiftRaw = KeyDownInState(VK_SHIFT, lpbKeyState);
    const bool shiftDown = shiftRaw || taishen::KeypadShiftEquivalent(rawVk);
    const bool capsLock = CapsLockInState(lpbKeyState);

    uint32_t mods = 0;
    uint32_t caps = taishen::kInterpCapsLower;
    taishen::BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown, superDown,
                                    keypad, capsLock, mods, caps);

    std::vector<TRANSMSG> msgs;
    bool needSyncComp = false;
    std::wstring compText;
    bool needUiUpdate = false;
    std::wstring uiPinyin;
    bool needUiHide = false;
    bool notifyOpen = g_candidateNotified;
    std::wstring commitText;
    bool commitFullWidth = false;
    bool hasCommit = false;

    {
        std::lock_guard<std::mutex> lock(g_ipcMutex);
        ReloadConfigIfChangedLocked();
        bool ascii = g_editState.IsAscii();
        taishen::AppStateApplyRemote(g_appCfg, ascii);
        g_editState.SetAscii(ascii);
        const auto& kb = taishen::GetKeyBindings();

        auto clearState = [&]() {
            g_editState.ClearComposition();
            g_viewCache.Clear();
        };

        auto scheduleClearUi = [&]() {
            needSyncComp = true;
            compText.clear();
            needUiHide = true;
            notifyOpen = false;
        };

        auto scheduleCommit = [&](const std::wstring& text) {
            commitText = text;
            commitFullWidth = g_editState.IsFullWidth();
            hasCommit = true;
            // B1/F5：不再本地维护 afterDigit——权威 punct 状态经 ApplyRemoteResponseLocked（server 回包）更新
            needSyncComp = true;
            compText.clear();
            needUiHide = true;
            notifyOpen = false;
        };

        // 1) 本地快捷键
        if (effVk == VK_SPACE && ctrlDown && kb.toggleAsciiCtrlSpace) {
            if (g_editState.HasBuffer() || g_editState.inCompose) {
                SendRemoteResetCommitLocked();
                clearState();
            }
            const bool nextAscii = !g_editState.IsAscii();
            g_editState.SetAscii(nextAscii);
            taishen::AppStateSetAsciiRemote(nextAscii);
            scheduleClearUi();
        } else if (effVk == VK_SPACE && shiftDown && !ctrlDown &&
                   kb.toggleFullwidth == 1) {
            g_editState.SetFullWidth(!g_editState.IsFullWidth());
        } else if (effVk == VK_OEM_PERIOD && ctrlDown && !shiftDown &&
                   kb.togglePunct == 1) {
            g_editState.SetAsciiPunct(!g_editState.IsAsciiPunct());
        } else if (kb.toggleTraditionalKey != 0 &&
                   effVk == kb.toggleTraditionalKey && ctrlDown && shiftDown) {
            g_editState.SetTraditional(!g_editState.IsTraditional());
        } else if ((effVk == VK_UP || effVk == VK_DOWN) &&
                   !g_viewCache.candidates.empty()) {
            g_multiRowExpanded = (effVk == VK_DOWN);
            needUiUpdate = true;
            uiPinyin = BuildDisplayPinyinWideLocked();
        } else if (Client().IsProtocolIncompatible()) {
            if (g_editState.HasBuffer()) {
                scheduleCommit(taishen::Utf8ToWide(g_editState.bufferUtf8));
            } else {
                scheduleClearUi();
            }
            clearState();
        } else {
            // E1：ClassifyKey 单通路驱动主路径——verdict 与 intent 同源一次裁决，零本地语义路由。
            // 模式切换快捷键 / Up-Down 渲染 / 协议熔断已在上方处理；此处覆盖全部 EatAndStep 键。
            taishen::EditStateCache snap = g_editState;
            snap.SetVimApp(taishen::AppStateIsVimForeground(g_appCfg));
            const std::string prevPinyin = g_editState.bufferUtf8;
            std::vector<uint8_t> intentBytes;
            const uint8_t verdict = Client().ClassifyKey(
                snap, static_cast<uint32_t>(rawVk), mods, caps,
                g_renderSessionId, &intentBytes);
            if (verdict == taishen::kKeyVerdictEatAndStep) {
                taishen::ipc::KeyInputRequest req;
                req.seq = ++g_keySeq;
                req.sessionId = g_renderSessionId;
                req.hostPid = GetCurrentProcessId();
                req.vk = static_cast<uint32_t>(effVk);
                req.rawVk = static_cast<uint32_t>(rawVk);
                req.modifiers =
                    (shiftDown ? taishen::ipc::kModShift : 0u) |
                    (ctrlDown ? taishen::ipc::kModCtrl : 0u) |
                    (altDown ? taishen::ipc::kModAlt : 0u) |
                    (capsLock ? taishen::ipc::kModCapsLock : 0u);
                req.asciiMode = g_editState.IsAscii();
                req.fresh =
                    !g_editState.HasBuffer() && !g_editState.inCompose;
                req.flags = taishen::ipc::kFlagHasTraditional |
                            taishen::ipc::kFlagHasShuangpin |
                            (g_editState.IsTraditional()
                                 ? taishen::ipc::kFlagTraditional
                                 : 0u) |
                            (g_appCfg.shuangpin_mode
                                 ? taishen::ipc::kFlagShuangpin
                                 : 0u);
                if (!intentBytes.empty()) {
                    req.intentB64 =
                        taishen::Base64Encode(intentBytes.data(), intentBytes.size());
                }

                taishen::ipc::CandidateListResponse resp;
                const bool ipcOk = Client().SendKeyInput(req, resp, 50);
                if (!ipcOk) {
                    if (g_editState.HasBuffer()) {
                        scheduleCommit(taishen::Utf8ToWide(g_editState.bufferUtf8));
                    } else {
                        scheduleClearUi();
                    }
                    clearState();
                } else if (resp.eaten) {
                    // E1：多行收起改纯视图变化判定——committed 非空或拼音变化即收起。
                    if (!resp.committed.empty() || resp.pinyin != prevPinyin) {
                        g_multiRowExpanded = false;
                    }
                    ApplyRemoteResponseLocked(resp);
                    if (!resp.committed.empty() && !resp.inCompose) {
                        clearState();
                        scheduleCommit(taishen::Utf8ToWide(resp.committed));
                    } else if (g_editState.HasBuffer() ||
                               g_editState.inCompose ||
                               !g_viewCache.candidates.empty()) {
                        const std::wstring displayPy =
                            BuildDisplayPinyinWideLocked();
                        needSyncComp = true;
                        compText = g_inlinePreedit ? displayPy : std::wstring();
                        needUiUpdate = true;
                        uiPinyin = displayPy;
                        notifyOpen = !g_viewCache.candidates.empty();
                    } else {
                        clearState();
                        scheduleClearUi();
                    }
                }
            } else if (verdict == taishen::kKeyVerdictPass) {
                // Pass 透传兜底：与 ImeProcessKey 的上报幂等，覆盖宿主未调测试阶段的路径。
                taishen::ReportSurroundingPassthrough(g_editState, Client(), g_renderSessionId,
                                                      effVk, rawVk, shiftDown, ctrlDown, altDown);
            }
        }

        if (needUiHide) {
            Client().SendHide(g_renderSessionId);
            g_candidateOpen = false;
        } else if (needUiUpdate) {
            UpdateRemoteCandidateUiLocked(uiPinyin);
            notifyOpen = g_candidateOpen;
        }
    }

    if (hasCommit) {
        CommitFinalText(hIMC, commitText, msgs, commitFullWidth);
    } else {
        if (needSyncComp) {
            SyncComposition(hIMC, compText, msgs);
        }
        SyncCandidateNotify(notifyOpen, msgs);
    }

    return FlushMessagesToList(hIMC, lpTransMsgList, msgs);
}

LRESULT WINAPI ImeGetImeMenuItems(HIMC /*hIMC*/, DWORD /*dwFlags*/,
                                  DWORD /*dwType*/,
                                  LPIMEMENUITEMINFO /*lpImeParentMenu*/,
                                  LPIMEMENUITEMINFO /*lpImeMenu*/,
                                  DWORD /*dwSize*/)
{
    return 0;
}

BOOL WINAPI ImeRegisterWord(LPCTSTR /*lpszReading*/, DWORD /*dwStyle*/,
                            LPCTSTR /*lpszString*/)
{
    return FALSE;
}

BOOL WINAPI ImeUnregisterWord(LPCTSTR /*lpszReading*/, DWORD /*dwStyle*/,
                              LPCTSTR /*lpszString*/)
{
    return FALSE;
}

UINT WINAPI ImeGetRegisterWordStyle(UINT /*nItem*/, LPSTYLEBUFW /*lpStyleBuf*/)
{
    return 0;
}

UINT WINAPI ImeEnumRegisterWord(REGISTERWORDENUMPROCW /*lpfnEnumProc*/,
                                LPCWSTR /*lpszReading*/, DWORD /*dwStyle*/,
                                LPCWSTR /*lpszString*/, LPVOID /*lpData*/)
{
    return 0;
}

BOOL WINAPI ImeSetCompositionString(HIMC /*hIMC*/, DWORD /*dwIndex*/,
                                    LPCVOID /*lpComp*/, DWORD /*dwCompSize*/,
                                    LPCVOID /*lpRead*/, DWORD /*dwReadSize*/)
{
    return TRUE;
}

LONG WINAPI ImeGetCompositionStringW(HIMC /*hIMC*/, DWORD dwIndex,
                                     LPVOID lpBuf, DWORD dwBufLen)
{
    std::lock_guard<std::mutex> lock(g_strMutex);
    switch (dwIndex) {
    case GCS_CURSORPOS:
        return static_cast<LONG>(g_compString.size());
    case GCS_DELTASTART:
        return 0;
    case GCS_COMPSTR: {
        const DWORD bytes =
            static_cast<DWORD>(g_compString.size() * sizeof(wchar_t));
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(bytes);
        }
        const DWORD copyLen = (std::min)(dwBufLen, bytes);
        memcpy(lpBuf, g_compString.data(), copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_RESULTSTR: {
        const DWORD bytes =
            static_cast<DWORD>(g_resultString.size() * sizeof(wchar_t));
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(bytes);
        }
        const DWORD copyLen = (std::min)(dwBufLen, bytes);
        memcpy(lpBuf, g_resultString.data(), copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_COMPATTR: {
        const DWORD count = static_cast<DWORD>(g_compString.size());
        if (count == 0) {
            return 0;
        }
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(count);
        }
        const DWORD copyLen = (std::min)(dwBufLen, count);
        memset(lpBuf, 0, copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_COMPCLAUSE: {
        if (g_compString.empty()) {
            return 0;
        }
        const DWORD clause[2] = {0, static_cast<DWORD>(g_compString.size())};
        constexpr DWORD needed = static_cast<DWORD>(sizeof(clause));
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(needed);
        }
        const DWORD copyLen = (std::min)(dwBufLen, needed);
        memcpy(lpBuf, clause, copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_RESULTCLAUSE: {
        if (g_resultString.empty()) {
            return 0;
        }
        const DWORD clause[2] = {0, static_cast<DWORD>(g_resultString.size())};
        constexpr DWORD needed = static_cast<DWORD>(sizeof(clause));
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(needed);
        }
        const DWORD copyLen = (std::min)(dwBufLen, needed);
        memcpy(lpBuf, clause, copyLen);
        return static_cast<LONG>(copyLen);
    }
    default:
        return 0;
    }
}

LONG WINAPI ImeGetCompositionStringA(HIMC /*hIMC*/, DWORD dwIndex,
                                     LPVOID lpBuf, DWORD dwBufLen)
{
    std::wstring compWide;
    std::wstring resultWide;
    {
        std::lock_guard<std::mutex> lock(g_strMutex);
        compWide = g_compString;
        resultWide = g_resultString;
    }

    auto toAnsi = [](const std::wstring& w) -> std::string {
        if (w.empty()) {
            return std::string();
        }
        const int need = WideCharToMultiByte(CP_ACP, 0, w.c_str(),
                                             static_cast<int>(w.size()),
                                             nullptr, 0, nullptr, nullptr);
        if (need <= 0) {
            return std::string();
        }
        std::string s(static_cast<size_t>(need), '\0');
        WideCharToMultiByte(CP_ACP, 0, w.c_str(), static_cast<int>(w.size()),
                            &s[0], need, nullptr, nullptr);
        return s;
    };

    switch (dwIndex) {
    case GCS_CURSORPOS:
        return static_cast<LONG>(toAnsi(compWide).size());
    case GCS_DELTASTART:
        return 0;
    case GCS_COMPSTR: {
        const std::string s = toAnsi(compWide);
        const DWORD bytes = static_cast<DWORD>(s.size());
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(bytes);
        }
        const DWORD copyLen = (std::min)(dwBufLen, bytes);
        memcpy(lpBuf, s.data(), copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_RESULTSTR: {
        const std::string s = toAnsi(resultWide);
        const DWORD bytes = static_cast<DWORD>(s.size());
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(bytes);
        }
        const DWORD copyLen = (std::min)(dwBufLen, bytes);
        memcpy(lpBuf, s.data(), copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_COMPATTR: {
        const std::string s = toAnsi(compWide);
        const DWORD count = static_cast<DWORD>(s.size());
        if (count == 0) {
            return 0;
        }
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(count);
        }
        const DWORD copyLen = (std::min)(dwBufLen, count);
        memset(lpBuf, 0, copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_COMPCLAUSE: {
        const std::string s = toAnsi(compWide);
        if (s.empty()) {
            return 0;
        }
        const DWORD clause[2] = {0, static_cast<DWORD>(s.size())};
        constexpr DWORD needed = static_cast<DWORD>(sizeof(clause));
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(needed);
        }
        const DWORD copyLen = (std::min)(dwBufLen, needed);
        memcpy(lpBuf, clause, copyLen);
        return static_cast<LONG>(copyLen);
    }
    case GCS_RESULTCLAUSE: {
        const std::string s = toAnsi(resultWide);
        if (s.empty()) {
            return 0;
        }
        const DWORD clause[2] = {0, static_cast<DWORD>(s.size())};
        constexpr DWORD needed = static_cast<DWORD>(sizeof(clause));
        if (lpBuf == nullptr || dwBufLen == 0) {
            return static_cast<LONG>(needed);
        }
        const DWORD copyLen = (std::min)(dwBufLen, needed);
        memcpy(lpBuf, clause, copyLen);
        return static_cast<LONG>(copyLen);
    }
    default:
        return 0;
    }
}

BOOL WINAPI ImeSetCompositionFont(HIMC /*hIMC*/, LPLOGFONTW /*lpLogFont*/)
{
    return TRUE;
}

BOOL WINAPI ImeSetCompositionWindow(HIMC /*hIMC*/, LPCANDIDATEFORM /*lpCompForm*/)
{
    return TRUE;
}

LRESULT WINAPI ImeNotify(HIMC /*hIMC*/, DWORD /*dwCommand*/, DWORD /*dwData*/)
{
    return 0;
}

LRESULT WINAPI UIWndProc(HWND hWnd, UINT msg, WPARAM wParam, LPARAM lParam)
{
    return DefWindowProcW(hWnd, msg, wParam, lParam);
}

LRESULT WINAPI ImeUIWndProc(HWND hWnd, UINT msg, WPARAM wParam, LPARAM lParam)
{
    return DefWindowProcW(hWnd, msg, wParam, lParam);
}

BOOL WINAPI NotifyIME(HIMC /*hIMC*/, DWORD /*dwAction*/, DWORD /*dwIndex*/,
                      DWORD /*dwValue*/)
{
    return FALSE;
}

STDAPI DllRegisterServer(void)
{
    const std::wstring keyPath = GetLayoutRegPath();
    HKEY hKey = nullptr;
    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, keyPath.c_str(), 0, KEY_READ,
                      &hKey) == ERROR_SUCCESS) {
        wchar_t existing[MAX_PATH] = {0};
        DWORD size = sizeof(existing);
        const LSTATUS q = RegQueryValueExW(
            hKey, L"Layout File", nullptr, nullptr,
            reinterpret_cast<LPBYTE>(existing), &size);
        RegCloseKey(hKey);
        if (q == ERROR_SUCCESS && existing[0] != L'\0' &&
            wcsstr(existing, L"taishen_ime_imm32") == nullptr) {
            return E_ACCESSDENIED;
        }
    }

    wchar_t dllPath[MAX_PATH] = {0};
    GetModuleFileNameW(g_hModule, dllPath, MAX_PATH);
    if (!RegSetString(HKEY_LOCAL_MACHINE, keyPath, L"Layout File", dllPath) ||
        !RegSetString(HKEY_LOCAL_MACHINE, keyPath, L"IME File", dllPath) ||
        !RegSetString(HKEY_LOCAL_MACHINE, keyPath, L"Layout Text", L"泰深拼音")) {
        return E_FAIL;
    }
    return S_OK;
}

STDAPI DllUnregisterServer(void)
{
    const std::wstring keyPath = GetLayoutRegPath();
    HKEY hKey = nullptr;
    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, keyPath.c_str(), 0, KEY_READ,
                      &hKey) == ERROR_SUCCESS) {
        wchar_t existing[MAX_PATH] = {0};
        DWORD size = sizeof(existing);
        const LSTATUS q = RegQueryValueExW(
            hKey, L"Layout File", nullptr, nullptr,
            reinterpret_cast<LPBYTE>(existing), &size);
        RegCloseKey(hKey);
        if (q == ERROR_SUCCESS && existing[0] != L'\0' &&
            wcsstr(existing, L"taishen_ime_imm32") == nullptr) {
            return S_OK;
        }
    }
    RegDeleteTreeW(HKEY_LOCAL_MACHINE, keyPath.c_str());
    return S_OK;
}

BOOL APIENTRY DllMain(HMODULE hModule, DWORD ul_reason_for_call, LPVOID)
{
    switch (ul_reason_for_call) {
    case DLL_PROCESS_ATTACH:
        g_hModule = hModule;
        DisableThreadLibraryCalls(hModule);
        break;
    case DLL_PROCESS_DETACH:
        // 严禁在此销毁 IPC 客户端或触碰系统资源（BUG-2026-10-31-01）
        break;
    default:
        break;
    }
    return TRUE;
}
