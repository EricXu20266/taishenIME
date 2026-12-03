/// 自绘候选窗右键菜单冒烟测试
///
/// 验证：
///   1. 菜单布局测算与命中（置顶 / 降权 / 分隔线 / 删除 / 外边距）
///   2. 鼠标点击状态机（正常点击触发回调、拖离原项取消、点击分隔线无效）
///   3. 多屏与屏幕边缘定位翻折（ComputePopupRect）
///   4. 真实窗口 WS_EX_NOACTIVATE + WM_MOUSEACTIVATE=MA_NOACTIVATE 不抢焦点，
///      并通过真实 WM_LBUTTONDOWN / WM_LBUTTONUP 完成选单回调与自动隐藏
/// 返回 0 = 通过。

#include <cstdio>
#include <vector>
#include <windows.h>

#include "candidate_context_menu.h"
#include "candidate_window.h"
#include "theme.h"

using namespace taishen;

static std::vector<CandidateMenuItem> MakeStandardItems(bool pinned = false, bool demoted = false)
{
    return {
        CandidateMenuItem{1001, pinned ? L"取消置顶" : L"置顶", L"",
                          pinned ? CandidateMenuIcon::Unpin : CandidateMenuIcon::Pin, false, true},
        CandidateMenuItem{1002, demoted ? L"恢复候选" : L"降权",
                          demoted ? L"恢复原排序" : L"移出前两屏",
                          demoted ? CandidateMenuIcon::Restore : CandidateMenuIcon::Demote, false, true},
        CandidateMenuItem::Separator(),
        CandidateMenuItem{1003, L"删除该词", L"", CandidateMenuIcon::Delete, false, true},
    };
}

static bool TestLayoutAndHitTest()
{
    CCandidateContextMenu menu;
    menu.SetTheme(LightTheme());
    menu.SetFont(L"Microsoft YaHei", 16.0f);
    menu.SetRadii(8.0f, 6.0f);

    int w = 0;
    int h = 0;
    const auto items = MakeStandardItems(false, false);
    menu.PrepareLayoutForTest(items, w, h);

    if (w < 150 || w > 340 || h < 90 || h > 160) {
        printf("STEP1 FAIL: unexpected menu size %dx%d\n", w, h);
        return false;
    }

    const int midX = w / 2;
    // 默认字号 16 → menuFont=14, scale=1.0:
    // padY=6, item0=[6,36), gap=2, item1=[38,68), sep=[68,77), item3=[77,107), padY=6 → total=113
    if (menu.HitTestItemForTest(midX, 2) != -1 || menu.CommandAtForTest(midX, 2) != 0) {
        printf("STEP1 FAIL: top padding should miss\n");
        return false;
    }
    if (menu.HitTestItemForTest(2, 20) != -1 || menu.HitTestItemForTest(w - 2, 20) != -1) {
        printf("STEP1 FAIL: side padding should miss\n");
        return false;
    }
    if (menu.HitTestItemForTest(midX, 20) != 0 || menu.CommandAtForTest(midX, 20) != 1001) {
        printf("STEP1 FAIL: item 0 (pin) hit mismatch idx=%d cmd=%u\n",
               menu.HitTestItemForTest(midX, 20), menu.CommandAtForTest(midX, 20));
        return false;
    }
    if (menu.HitTestItemForTest(midX, 52) != 1 || menu.CommandAtForTest(midX, 52) != 1002) {
        printf("STEP1 FAIL: item 1 (demote) hit mismatch idx=%d cmd=%u\n",
               menu.HitTestItemForTest(midX, 52), menu.CommandAtForTest(midX, 52));
        return false;
    }
    if (menu.HitTestItemForTest(midX, 72) != -1 || menu.CommandAtForTest(midX, 72) != 0) {
        printf("STEP1 FAIL: separator should not be hit idx=%d cmd=%u\n",
               menu.HitTestItemForTest(midX, 72), menu.CommandAtForTest(midX, 72));
        return false;
    }
    if (menu.HitTestItemForTest(midX, 92) != 3 || menu.CommandAtForTest(midX, 92) != 1003) {
        printf("STEP1 FAIL: item 3 (delete) hit mismatch idx=%d cmd=%u\n",
               menu.HitTestItemForTest(midX, 92), menu.CommandAtForTest(midX, 92));
        return false;
    }
    printf("STEP1 OK layout %dx%d & hit-test\n", w, h);
    return true;
}

static bool TestClickStateMachine()
{
    CCandidateContextMenu menu;
    int w = 0;
    int h = 0;
    uint32_t lastCmd = 0;
    int fireCount = 0;

    const auto items = MakeStandardItems(true, false);
    menu.PrepareLayoutForTest(items, w, h, [&](uint32_t cmd) {
        lastCmd = cmd;
        ++fireCount;
    });

    const int midX = w / 2;
    // 1) 点击分隔线不触发
    menu.SimulateMouseClickForTest(midX, 72, midX, 72);
    if (fireCount != 0) {
        printf("STEP2 FAIL: separator click fired cmd=%u\n", lastCmd);
        return false;
    }

    // 2) 按下“删除该词”但拖离到“取消置顶”才抬起 → 取消操作，不触发任何命令
    menu.SimulateMouseClickForTest(midX, 92, midX, 20);
    if (fireCount != 0) {
        printf("STEP2 FAIL: drag-off should cancel click, got cmd=%u\n", lastCmd);
        return false;
    }

    // 3) 正常点击“降权” → 触发 1002
    menu.SimulateMouseClickForTest(midX, 52, midX, 52);
    if (fireCount != 1 || lastCmd != 1002) {
        printf("STEP2 FAIL: demote click expected cmd=1002 count=1, got cmd=%u count=%d\n",
               lastCmd, fireCount);
        return false;
    }

    printf("STEP2 OK mouse click & drag-off cancellation\n");
    return true;
}

static bool TestPopupRectClamping()
{
    const RECT primary{ 0, 0, 1920, 1040 };
    // 常规左上定位
    const RECT r1 = CCandidateContextMenu::ComputePopupRect({ 400, 300 }, 200, 120, primary);
    if (r1.left != 400 || r1.top != 300 || r1.right != 600 || r1.bottom != 420) {
        printf("STEP3 FAIL: normal popup rect (%ld,%ld,%ld,%ld)\n", r1.left, r1.top, r1.right, r1.bottom);
        return false;
    }
    // 右下角溢出 → 向左上方翻折
    const RECT r2 = CCandidateContextMenu::ComputePopupRect({ 1880, 1000 }, 200, 120, primary);
    if (r2.left != 1680 || r2.top != 880 || r2.right != 1880 || r2.bottom != 1000) {
        printf("STEP3 FAIL: bottom-right flip (%ld,%ld,%ld,%ld)\n", r2.left, r2.top, r2.right, r2.bottom);
        return false;
    }
    // 左侧负坐标副屏边界裁剪
    const RECT leftMon{ -1920, 0, 0, 1040 };
    const RECT r3 = CCandidateContextMenu::ComputePopupRect({ -50, 980 }, 200, 120, leftMon);
    if (r3.left != -250 || r3.top != 860 || r3.right != -50 || r3.bottom != 980) {
        printf("STEP3 FAIL: negative monitor clamp (%ld,%ld,%ld,%ld)\n", r3.left, r3.top, r3.right, r3.bottom);
        return false;
    }
    printf("STEP3 OK multi-monitor popup rect clamping\n");
    return true;
}

static bool TestWindowNoActivateAndRealClick()
{
    // 验证候选窗样式访问器可同步给右键菜单
    CCandidateWindow cand;
    CandidateTheme custom = CandidateTheme::Default();
    custom.highlight_bg = D2D1::ColorF(0x2B7DE9, 1.0f);
    cand.SetTheme(custom);
    cand.SetFont(L"Microsoft YaHei", 16.0f);
    cand.SetLayout(9.0f, 6.0f, 10, 12);

    CCandidateContextMenu menu;
    menu.SetTheme(cand.Theme());
    menu.SetFont(cand.FontFace(), cand.FontSize());
    menu.SetRadii(cand.CornerRadius(), cand.HiliteRadius());

    uint32_t clickedCmd = 0;
    const auto items = MakeStandardItems(false, false);
    if (!menu.ShowAt({ 200, 200 }, items, [&](uint32_t cmd) { clickedCmd = cmd; })) {
        printf("STEP4 FAIL: ShowAt returned false\n");
        return false;
    }

    const HWND hwnd = menu.Hwnd();
    if (hwnd == nullptr || !menu.IsVisible()) {
        printf("STEP4 FAIL: menu hwnd null or not visible\n");
        return false;
    }

    // 检查窗口扩展样式必须包含 WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW
    const LONG_PTR exStyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if ((exStyle & WS_EX_NOACTIVATE) == 0 ||
        (exStyle & WS_EX_TOPMOST) == 0 ||
        (exStyle & WS_EX_TOOLWINDOW) == 0) {
        printf("STEP4 FAIL: unexpected exStyle=0x%llx\n",
               static_cast<unsigned long long>(exStyle));
        menu.Hide();
        return false;
    }

    // 关键回归验证：点击菜单时 WM_MOUSEACTIVATE 必须返回 MA_NOACTIVATE，绝不激活服务端窗口抢焦点
    const LRESULT ma = SendMessageW(hwnd, WM_MOUSEACTIVATE, 0, MAKELPARAM(HTCLIENT, WM_LBUTTONDOWN));
    if (ma != MA_NOACTIVATE) {
        printf("STEP4 FAIL: WM_MOUSEACTIVATE returned %lld (expect MA_NOACTIVATE=%d)\n",
               static_cast<long long>(ma), MA_NOACTIVATE);
        menu.Hide();
        return false;
    }

    RECT wr{};
    GetWindowRect(hwnd, &wr);
    if (!menu.ScreenPointInMenu({ (wr.left + wr.right) / 2, (wr.top + wr.bottom) / 2 }) ||
        menu.ScreenPointInMenu({ wr.left - 10, wr.top - 10 })) {
        printf("STEP4 FAIL: ScreenPointInMenu mismatch\n");
        menu.Hide();
        return false;
    }

    // 向真实 HWND 投递 WM_LBUTTONDOWN + WM_LBUTTONUP（命中第一项“置顶”）
    RECT cr{};
    GetClientRect(hwnd, &cr);
    const int clickX = (cr.right - cr.left) / 2;
    const float scale = static_cast<float>(GetDpiForWindow(hwnd)) / 96.0f;
    const int clickY = static_cast<int>(20.0f * (scale > 0.0f ? scale : 1.0f));
    const LPARAM lp = MAKELPARAM(clickX, clickY);

    SendMessageW(hwnd, WM_MOUSEMOVE, 0, lp);
    SendMessageW(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, lp);
    SendMessageW(hwnd, WM_LBUTTONUP, 0, lp);

    if (clickedCmd != 1001) {
        printf("STEP4 FAIL: real window click expected cmd=1001, got %u\n", clickedCmd);
        menu.Hide();
        return false;
    }
    if (menu.IsVisible()) {
        printf("STEP4 FAIL: menu should auto-hide after item click\n");
        menu.Hide();
        return false;
    }
    if (GetForegroundWindow() == hwnd || GetActiveWindow() == hwnd) {
        printf("STEP4 FAIL: menu stole foreground/active focus!\n");
        return false;
    }

    printf("STEP4 OK real window no-activate (MA_NOACTIVATE) & click cmd=%u\n", clickedCmd);
    return true;
}

static bool TestLangBarQuickMenuAndTaskbarFlip()
{
    CCandidateContextMenu menu;
    menu.SetTheme(LightTheme());
    menu.SetFont(L"Microsoft YaHei", 16.0f);
    menu.SetRadii(8.0f, 6.0f);

    const std::vector<CandidateMenuItem> items = {
        CandidateMenuItem{2001, L"切换到英文模式", L"当前: 中", CandidateMenuIcon::ModeSwitch, false, true},
        CandidateMenuItem::Separator(),
        CandidateMenuItem{2002, L"简繁转换", L"繁", CandidateMenuIcon::Check, false, true},
        CandidateMenuItem{2003, L"双拼输入", L"", CandidateMenuIcon::None, false, true},
        CandidateMenuItem{2004, L"英文标点", L"", CandidateMenuIcon::None, false, true},
        CandidateMenuItem::Separator(),
        CandidateMenuItem{2005, L"显示工具栏", L"", CandidateMenuIcon::Check, false, true},
        CandidateMenuItem::Separator(),
        CandidateMenuItem{2006, L"属性设置…", L"", CandidateMenuIcon::Settings, false, true},
    };

    int w = 0;
    int h = 0;
    uint32_t firedCmd = 0;
    menu.PrepareLayoutForTest(items, w, h, [&](uint32_t cmd) { firedCmd = cmd; });
    if (w < 160 || h < 200) {
        printf("STEP5 FAIL: langbar menu size too small %dx%d\n", w, h);
        return false;
    }

    // 验证任务栏右下角右键锚点 (1840, 1060) 相对工作区 (0,0,1920,1040) 自动向上/向左翻折，完全落在工作区内
    const RECT workArea{ 0, 0, 1920, 1040 };
    const RECT popup = CCandidateContextMenu::ComputePopupRect({ 1840, 1060 }, w, h, workArea);
    if (popup.right > workArea.right || popup.bottom > workArea.bottom ||
        popup.left < workArea.left || popup.top < workArea.top ||
        popup.bottom != workArea.bottom) {
        printf("STEP5 FAIL: taskbar popup rect out of workArea (%ld,%ld,%ld,%ld)\n",
               popup.left, popup.top, popup.right, popup.bottom);
        return false;
    }

    // 扫描各行中心点击「显示工具栏」(2005)
    int toolbarY = -1;
    const int midX = w / 2;
    for (int y = 0; y < h; ++y) {
        if (menu.CommandAtForTest(midX, y) == 2005) {
            toolbarY = y;
            break;
        }
    }
    if (toolbarY < 0) {
        printf("STEP5 FAIL: toolbar toggle item (2005) not hittable\n");
        return false;
    }
    menu.SimulateMouseClickForTest(midX, toolbarY, midX, toolbarY);
    if (firedCmd != 2005) {
        printf("STEP5 FAIL: clicking toolbar item expected cmd=2005 got=%u\n", firedCmd);
        return false;
    }
    printf("STEP5 OK langbar custom quick menu %dx%d & taskbar flip (%ld,%ld,%ld,%ld)\n",
           w, h, popup.left, popup.top, popup.right, popup.bottom);
    return true;
}

int main()
{
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if (!TestLayoutAndHitTest()) return 1;
    if (!TestClickStateMachine()) return 2;
    if (!TestPopupRectClamping()) return 3;
    if (!TestWindowNoActivateAndRealClick()) return 4;
    if (!TestLangBarQuickMenuAndTaskbarFlip()) return 5;
    printf("ALL PASS\n");
    return 0;
}
