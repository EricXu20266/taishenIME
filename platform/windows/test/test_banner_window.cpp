/// 输入法工具栏冒烟测试 — 独立 exe
///
/// 验证工具栏单例生命周期：托盘开关（SetEnabled）+ 线程注册/注销。
/// 可见性依赖真实前台窗口，此处验证状态与生命周期安全。
/// 返回 0 = 通过。

#include <windows.h>
#include <objbase.h>
#include <cstdio>

#include "banner_window.h"

// 测试 exe 提供 DLL 模块句柄（正式 DLL 由 dllmain.cpp 定义）
HMODULE g_hModule = nullptr;

int wmain()
{
    CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

    auto& tb = taishen::CBannerWindow::Instance();
    const DWORD tid = GetCurrentThreadId();

    // 1. 默认开启
    if (!tb.IsEnabled()) {
        wprintf(L"FAIL: 工具栏默认应开启\n");
        return 1;
    }
    wprintf(L"STEP1 Default Enabled OK\n");

    // 2. 托盘开关：隐藏 → 显示（右键菜单场景）
    tb.SetEnabled(false);
    if (tb.IsEnabled()) {
        wprintf(L"FAIL: SetEnabled(false) 失败\n");
        return 1;
    }
    tb.SetEnabled(true);
    if (!tb.IsEnabled()) {
        wprintf(L"FAIL: SetEnabled(true) 失败\n");
        return 1;
    }
    wprintf(L"STEP2 SetEnabled OK\n");

    // 3. 线程注册/注销（ActivateEx/Deactivate 场景）
    tb.RegisterThread(tid);
    tb.RegisterThread(tid);  // 幂等
    tb.UnregisterThread(tid);
    tb.UnregisterThread(tid);  // 幂等
    wprintf(L"STEP3 Register/Unregister OK\n");

    // 4. 单例唯一性
    auto& tb2 = taishen::CBannerWindow::Instance();
    if (&tb != &tb2) {
        wprintf(L"FAIL: 单例不唯一\n");
        return 1;
    }
    wprintf(L"STEP4 Singleton OK\n");

    // 5. 服务端托管前景判定：切窗隐藏 + 任务栏点击保活 + 开关关闭必隐
    {
        const std::unordered_set<DWORD> emptyTids;
        const std::unordered_set<DWORD> activeTids = { 101, 202 };
        const std::unordered_set<DWORD> focus101 = { 101 };
        if (taishen::CBannerWindow::ShouldBeVisibleForState(false, 101, false, activeTids, focus101)) {
            wprintf(L"FAIL: enabled=false 时不应显示\n");
            return 1;
        }
        if (!taishen::CBannerWindow::ShouldBeVisibleForState(true, 101, false, activeTids, focus101)) {
            wprintf(L"FAIL: 前台命中已激活线程 101 时应显示\n");
            return 1;
        }
        if (!taishen::CBannerWindow::ShouldBeVisibleForState(true, 202, false, activeTids, focus101)) {
            wprintf(L"FAIL: 切到另一已激活线程 202 时不应受旧 focus101 干扰误隐\n");
            return 1;
        }
        if (taishen::CBannerWindow::ShouldBeVisibleForState(true, 999, false, activeTids, focus101)) {
            wprintf(L"FAIL: 前台切到非泰深线程 999 时应自动隐藏\n");
            return 1;
        }
        if (!taishen::CBannerWindow::ShouldBeVisibleForState(true, 888, true, activeTids, emptyTids)) {
            wprintf(L"FAIL: 点击任务栏右键菜单（Shell_TrayWnd）且有活跃宿主时应立即显示\n");
            return 1;
        }
        if (taishen::CBannerWindow::ShouldBeVisibleForState(true, 888, true, emptyTids, emptyTids)) {
            wprintf(L"FAIL: 无任何活跃泰深宿主时任务栏不应显示工具栏\n");
            return 1;
        }
        tb.SetServerState(false, true, true);
        tb.SetCommandHandler(nullptr);
        wprintf(L"STEP5 Server Foreground Visibility Rules OK\n");
    }

    CoUninitialize();
    wprintf(L"TOOLBAR TEST PASSED\n");
    return 0;
}
