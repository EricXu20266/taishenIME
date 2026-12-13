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
    const int effVk = taishen::NormalizeKeypad(rawVk);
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
    const bool shiftDown = shiftRaw || taishen::KeypadShiftEquivalent(rawVk);
    if (!eat) {
        taishen::UpdateAfterDigitOnPassthrough(
            g_editState.afterDigit, effVk, rawVk, shiftDown, ctrlDown, altDown);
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
            const std::wstring effective =
                commitFullWidth ? taishen::ToFullWidth(text) : text;
            g_editState.afterDigit =
                !effective.empty() &&
                effective.back() >= L'0' && effective.back() <= L'9';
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
        } else if (effVk == VK_ESCAPE) {
            if (g_editState.HasBuffer() || g_editState.inCompose) {
                SendRemoteResetCommitLocked();
                clearState();
                scheduleClearUi();
            }
        } else if (effVk == VK_RETURN && !g_editState.inCompose &&
                   g_editState.HasBuffer()) {
            const std::wstring pyWide = taishen::Utf8ToWide(g_editState.bufferUtf8);
            SendRemoteResetCommitLocked();
            clearState();
            scheduleCommit(pyWide);
        } else if (effVk == VK_RETURN && !g_editState.inCompose &&
                   !g_editState.HasBuffer()) {
            // 透传回车
        } else if (Client().IsProtocolIncompatible()) {
            if (g_editState.HasBuffer()) {
                scheduleCommit(taishen::Utf8ToWide(g_editState.bufferUtf8));
            } else {
                scheduleClearUi();
            }
            clearState();
        } else {
            // 2) 判断是否需要优先进服务端（组词退格回车/特殊模式/翻页/[ ]/双拼分号）
            bool routeToServer = false;
            bool isPaginationKey = false;
            bool collapseMultiRow = false;

            if (g_editState.inCompose &&
                (effVk == VK_RETURN || (effVk == VK_BACK && !ctrlDown))) {
                routeToServer = true;
            }
            if (!routeToServer &&
                (g_editState.special == taishen::kSpecialModeCalculator ||
                 g_editState.special == taishen::kSpecialModeNumberUpper ||
                 g_editState.special == taishen::kSpecialModeUnicode)) {
                const bool isSpecialDigit =
                    (!shiftRaw || effVk == '8' || effVk == '9' || effVk == '0') &&
                    (effVk >= '0' && effVk <= '9');
                const bool isSpecialCalcOp =
                    (g_editState.special == taishen::kSpecialModeCalculator ||
                     g_editState.special == taishen::kSpecialModeNumberUpper) &&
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
            if (!routeToServer && !g_viewCache.candidates.empty()) {
                const bool plusMinus =
                    (effVk == VK_OEM_PLUS || effVk == VK_OEM_MINUS) &&
                    (keypad ? kb.pageNumpad : kb.pageMinusEqual);
                const bool commaPeriod =
                    (effVk == VK_OEM_COMMA || effVk == VK_OEM_PERIOD) &&
                    !keypad && !shiftDown && kb.pageCommaPeriod;
                if (effVk == VK_PRIOR || effVk == VK_NEXT || plusMinus ||
                    commaPeriod) {
                    routeToServer = true;
                    isPaginationKey = true;
                }
            }
            if (!routeToServer && (effVk == VK_OEM_4 || effVk == VK_OEM_6) &&
                !shiftDown && kb.pageBrackets && !g_viewCache.candidates.empty()) {
                routeToServer = true;
            }
            if (!routeToServer && effVk == VK_OEM_1 && !shiftRaw &&
                g_editState.semicolonActive) {
                routeToServer = true;
                collapseMultiRow = true;
            }
            if (!routeToServer && effVk == VK_OEM_7 && !shiftRaw && !ctrlDown &&
                !altDown && !g_editState.IsAscii() && !g_appCfg.shuangpin_mode &&
                !g_editState.inCompose &&
                g_editState.special == taishen::kSpecialModeNone &&
                g_editState.HasBuffer()) {
                routeToServer = true;
                collapseMultiRow = true;
            }

            auto tryPunct = [&]() -> bool {
                if (g_editState.IsAscii() || g_editState.IsAsciiPunct() ||
                    ctrlDown || altDown || (effVk >= 'A' && effVk <= 'Z')) {
                    return false;
                }
                uint32_t mods = 0;
                uint32_t caps = taishen::kInterpCapsLower;
                taishen::BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown,
                                                superDown, keypad, capsLock,
                                                mods, caps);

                auto evalPunct = [&](bool afterDigitFlag,
                                     taishen::DecodedKeyIntent& decoded) -> bool {
                    taishen::EditStateCache probe = g_editState;
                    probe.ClearComposition();
                    probe.SetVimApp(false);
                    probe.SetSecure(false);
                    probe.afterDigit = afterDigitFlag;
                    std::vector<uint8_t> intentBytes;
                    const uint8_t verdict = Client().ClassifyKey(
                        probe, static_cast<uint32_t>(rawVk), mods, caps,
                        g_renderSessionId, &intentBytes);
                    if (verdict != taishen::kKeyVerdictEatAndStep || intentBytes.empty()) {
                        return false;
                    }
                    if (!taishen::DecodeKeyIntentPostcard(
                            intentBytes.data(), intentBytes.size(), decoded)) {
                        taishen::ForceLog(
                            "imm32: DecodeKeyIntentPostcard failed (unknown/invalid KeyIntent tag=" +
                            std::to_string(decoded.variant) +
                            " vk=" + std::to_string(rawVk) +
                            " bytes=" + std::to_string(intentBytes.size()) + ")");
                        return false;
                    }
                    return decoded.IsTextOutput();
                };

                const bool hadDigitBefore = g_editState.afterDigit;
                const bool hasActiveInput = g_editState.HasBuffer() ||
                                            g_editState.inCompose ||
                                            !g_viewCache.candidates.empty();
                taishen::DecodedKeyIntent probeIntent;
                if (!evalPunct(hadDigitBefore, probeIntent)) {
                    return false;
                }

                std::string prefix;
                if (hasActiveInput) {
                    ConsumePrefixForPunctLocked(prefix);
                }
                const bool evalAfterDigit =
                    hasActiveInput
                        ? (!prefix.empty() && prefix.back() >= '0' &&
                           prefix.back() <= '9')
                        : hadDigitBefore;
                taishen::DecodedKeyIntent finalIntent = probeIntent;
                if (evalAfterDigit != hadDigitBefore) {
                    evalPunct(evalAfterDigit, finalIntent);
                }

                taishen::UpdatePunctStateFromDecodedIntent(g_editState,
                                                           finalIntent);
                scheduleCommit(taishen::Utf8ToWide(prefix) +
                               taishen::Utf8ToWide(finalIntent.TextUtf8()));
                return true;
            };

            bool doneLocally = false;
            if (!routeToServer) {
                if (tryPunct()) {
                    doneLocally = true;
                } else if (effVk >= 'A' && effVk <= 'Z') {
                    if (!ctrlDown && !altDown && !g_editState.IsAscii()) {
                        if (capsLock || shiftRaw) {
                            std::string prefix;
                            ConsumePrefixForPunctLocked(prefix);
                            const wchar_t ch = static_cast<wchar_t>(
                                (capsLock && shiftRaw) ? (effVk + ('a' - 'A'))
                                                       : effVk);
                            std::wstring out = taishen::Utf8ToWide(prefix);
                            out.push_back(ch);
                            scheduleCommit(out);
                            doneLocally = true;
                        } else {
                            g_editState.afterDigit = false;
                            routeToServer = true;
                            collapseMultiRow = true;
                        }
                    }
                } else if (effVk == VK_SPACE &&
                           (!g_viewCache.candidates.empty() || g_editState.inCompose)) {
                    // 统一交服务端实时选词，保证候选窗右键提降权/删词后与提交严格一致
                    routeToServer = true;
                } else if (!keypad && effVk >= '1' && effVk <= '9') {
                    if (g_viewCache.isSymbolPrefix ||
                        !g_viewCache.candidates.empty() ||
                        g_editState.HasBuffer() ||
                        g_editState.inCompose) {
                        routeToServer = true;
                    }
                } else if (effVk == VK_BACK &&
                           (g_editState.HasBuffer() || g_editState.inCompose)) {
                    routeToServer = true;
                    collapseMultiRow = true;
                } else if (effVk == VK_TAB && g_editState.HasBuffer()) {
                    routeToServer = true;
                    collapseMultiRow = true;
                } else if ((effVk == VK_LEFT || effVk == VK_RIGHT ||
                            effVk == VK_HOME || effVk == VK_END) &&
                           g_editState.HasBuffer() && !altDown) {
                    routeToServer = true;
                } else if (effVk == VK_DELETE && ctrlDown &&
                           !g_viewCache.candidates.empty()) {
                    routeToServer = true;
                    collapseMultiRow = true;
                }
            }

            if (!doneLocally && routeToServer) {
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

                // F4c：把 classify 意图随键上报，与 TSF（tsf_key_sink 填 specIntent）同构。
                // Why 重算而不跨调用传状态：ImeProcessKey 与 ImeToAsciiEx 是两次独立 IME API 调用，
                // 局部变量不共享；此处用当前 DLL 镜像态重跑同一纯函数 (state, rawVk, mods, caps)，
                // 结果与 ImeProcessKey 的裁决同源。仅 EatAndStep 携带意图，Eat/Pass 留空
                // → server 保持旧行为（无损回落 16 路由）。
                {
                    uint32_t keyMods = 0;
                    uint32_t keyCaps = taishen::kInterpCapsLower;
                    taishen::BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown,
                                                    superDown, keypad, capsLock,
                                                    keyMods, keyCaps);
                    taishen::EditStateCache intentSnap = g_editState;
                    intentSnap.SetVimApp(taishen::AppStateIsVimForeground(g_appCfg));
                    std::vector<uint8_t> keyIntent;
                    const uint8_t intentVerdict = Client().ClassifyKey(
                        intentSnap, static_cast<uint32_t>(rawVk), keyMods, keyCaps,
                        g_renderSessionId, &keyIntent);
                    if (intentVerdict == taishen::kKeyVerdictEatAndStep && !keyIntent.empty()) {
                        req.intentB64 =
                            taishen::Base64Encode(keyIntent.data(), keyIntent.size());
                    }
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
                } else if (isPaginationKey && !resp.eaten) {
                    tryPunct();
                } else if (resp.eaten) {
                    if (collapseMultiRow) {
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
