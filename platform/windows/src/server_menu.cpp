/// 泰深输入法进程外服务端 — 候选窗自绘右键菜单
///
/// 职责：置顶 / 取消置顶 / 降权 / 恢复候选 / 删除该词。
/// 采用非模态 WS_EX_NOACTIVATE + ZBID_UIACCESS 自绘菜单窗口，与候选窗保持一致主题与圆角，
/// 点击全程不抢宿主焦点、不触发 TSF OnSetFocus(nullptr) 失焦隐藏。

#include "server_state.h"

#include <algorithm>
#include <string>
#include <utility>
#include <vector>

#include "debug_log.h"
#include "runtime_bridge.h"

namespace taishen {
namespace server {

namespace {

std::string StripCandidateCommentUtf8(const std::string& raw)
{
    const size_t tab = raw.find('\t');
    return (tab != std::string::npos) ? raw.substr(0, tab) : raw;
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
    // F3：锁块内提取的权威槽位区间（refreshedSnap 作用域止于锁块，需带出）。
    size_t refreshedDigitSlotStart = 0;
    size_t refreshedDigitSlotEnd = 0;
    bool mutated = false;
    {
        std::lock_guard<std::mutex> lock(st.engineMutex);
        if (!st.engineReady.load() || st.activeInputSessionId != ctx.sessionId) {
            return;
        }
        taishen::rt::SessionSnapshot refreshedSnap;
        switch (cmd) {
        case kMenuCmdPin:
            taishen::rt::CandidateMemoryOp(
                ctx.pinned ? taishen::rt::kMemOpUnpinScoped : taishen::rt::kMemOpPinScoped,
                nullptr, ctx.word.c_str(), 0, &refreshedSnap);
            mutated = true;
            break;
        case kMenuCmdDemote:
            taishen::rt::CandidateMemoryOp(
                ctx.demoted ? taishen::rt::kMemOpUndemoteScoped : taishen::rt::kMemOpDemoteScoped,
                nullptr, ctx.word.c_str(), 0, &refreshedSnap);
            mutated = true;
            break;
        case kMenuCmdDelete: {
            const auto curSnap = taishen::rt::GetSnapshot();
            int delIdx = -1;
            const int count = curSnap.CandidateCount();
            if (ctx.index >= 0 && ctx.index < count) {
                const std::string cur = curSnap.pageCandidates[static_cast<size_t>(ctx.index)].DisplayText();
                if (cur == ctx.rawWord || StripCandidateCommentUtf8(cur) == ctx.word) {
                    delIdx = ctx.index;
                }
            }
            if (delIdx < 0) {
                for (int i = 0; i < count; ++i) {
                    const std::string cur = curSnap.pageCandidates[static_cast<size_t>(i)].DisplayText();
                    if (cur == ctx.rawWord || StripCandidateCommentUtf8(cur) == ctx.word) {
                        delIdx = i;
                        break;
                    }
                }
            }
            if (delIdx >= 0) {
                taishen::rt::CandidateMemoryOp(
                    taishen::rt::kMemOpDeleteCandidate, nullptr, "",
                    static_cast<uint8_t>(delIdx), &refreshedSnap);
                mutated = true;
            }
            break;
        }
        default:
            return;
        }

        if (mutated && st.activeInputSessionId == ctx.sessionId) {
            refreshedPage = static_cast<int>(refreshedSnap.currentPage);
            refreshedTotalPages = static_cast<int>(refreshedSnap.totalPages);
            refreshedDigitSlotStart = refreshedSnap.digitSlotStart;
            refreshedDigitSlotEnd = refreshedSnap.digitSlotEnd;
            refreshedCands.reserve(refreshedSnap.pageCandidates.size());
            for (const auto& c : refreshedSnap.pageCandidates) {
                refreshedCands.push_back(c.DisplayText());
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
            // F3：菜单操作（尤其删除）后候选列表变化，用刷新快照的权威槽位区间同步候选窗。
            st.candidateWindow.SetServerDigitSlots(
                refreshedDigitSlotStart, refreshedDigitSlotEnd);
            st.candidateWindow.UpdateState(
                st.lastShow.pinyin,
                st.lastShow.candidates,
                st.lastShow.caret,
                st.lastShow.page,
                st.lastShow.totalPages);
        }
    }
}

} // namespace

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
        pinned = taishen::rt::CandidateMemoryOp(
            taishen::rt::kMemOpIsPinnedScoped, nullptr, word.c_str(), 0);
        demoted = taishen::rt::CandidateMemoryOp(
            taishen::rt::kMemOpIsDemotedScoped, nullptr, word.c_str(), 0);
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

} // namespace server
} // namespace taishen
