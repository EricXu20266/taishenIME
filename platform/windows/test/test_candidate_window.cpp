/// 候选窗口测试 — 独立 exe（控制台目标）
///
/// 默认：S4-1b/S4-3 数字槽位渲染一致性矩阵（无头，不创建 HWND），返回 0 = 通过。
/// 传 --gui 参数：额外运行窗口冒烟（Initialize + 渲染 + 定位 + 隐藏）。
/// 用法：test_candidate_window.exe [--gui]

#include <windows.h>
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "candidate_window.h"

namespace {

std::vector<size_t> SlotRange(size_t start, size_t end)
{
    std::vector<size_t> v;
    for (size_t i = start; i < end; ++i) v.push_back(i);
    return v;
}

std::vector<std::string> MakeCands(size_t n)
{
    std::vector<std::string> v;
    v.reserve(n);
    for (size_t i = 0; i < n; ++i) v.push_back("c" + std::to_string(i));
    return v;
}

/// 预期槽位序列：override 钳位至 [min(start,n), min(end,n)) 且长度 ≤10；默认 [0, min(n,10))
std::vector<size_t> ExpectSlots(size_t n, bool override, size_t start, size_t end)
{
    if (!override) return SlotRange(0, (std::min)(n, size_t(10)));
    size_t s = (std::min)(start, n);
    size_t e = (std::min)(end, n);
    e = (std::min)(e, s + 10);
    if (e < s) e = s;
    return SlotRange(s, e);
}

bool CheckSlots(const char* name,
                const std::vector<size_t>& drawn,
                const std::vector<size_t>& expect)
{
    if (drawn == expect) return true;
    std::printf("[FAIL] %s\n  drawn :", name);
    for (size_t s : drawn) std::printf(" %zu", s);
    std::printf("\n  expect:");
    for (size_t s : expect) std::printf(" %zu", s);
    std::printf("\n");
    return false;
}

/// S4-1b/S4-3 渲染一致性矩阵：布局模式 × 候选数 × 槽位配置。
/// 断言 DrawnDigitSlotsForTest() 与预期 digit_slots 序列逐项一致；
/// 多行展开 15 条候选时仅 0..9 标号（槽外 10..14 无数字标签）。
int RunDigitSlotMatrix()
{
    struct SlotCase {
        const char* name;
        bool override;
        size_t start;
        size_t end;
    };
    const SlotCase cases[] = {
        { "default",            false,  0,  0 },
        { "slots(0,5)",         true,   0,  5 },
        { "slots(2,7)",         true,   2,  7 },
        { "slots(8,20)-hi-clamp", true, 8, 20 },
        { "slots(12,18)-both-clamp", true, 12, 18 },
        { "slots(20,25)-all-oob",  true, 20, 25 },
        { "slots(0,15)-len-cap",   true, 0, 15 },
    };
    const size_t counts[] = { 0, 1, 5, 10, 15 };
    int failed = 0;
    int total = 0;
    for (int mode = 0; mode < 3; ++mode) {  // 0=横排单行 1=竖排 2=多行展开
        for (size_t n : counts) {
            for (const auto& c : cases) {
                taishen::CCandidateWindow wnd;
                if (mode == 1) wnd.SetVerticalLayout(true);
                if (mode == 2) wnd.SetMultiRow(true);
                if (c.override) wnd.SetDigitSlots(c.start, c.end);
                int w = 0;
                int h = 0;
                wnd.PrepareLayoutForTest("zhong", MakeCands(n), 0, 1, w, h);
                const std::vector<size_t> expect =
                    ExpectSlots(n, c.override, c.start, c.end);
                char name[128];
                std::snprintf(name, sizeof(name), "mode=%d n=%zu %s", mode, n, c.name);
                ++total;
                if (!CheckSlots(name, wnd.DrawnDigitSlotsForTest(), expect)) ++failed;
            }
        }
    }

    // 边界：反向区间 (7,2) → 空槽位序列
    {
        taishen::CCandidateWindow wnd;
        wnd.SetDigitSlots(7, 2);
        int w = 0;
        int h = 0;
        wnd.PrepareLayoutForTest("zhong", MakeCands(15), 0, 1, w, h);
        ++total;
        if (!CheckSlots("reversed(7,2)", wnd.DrawnDigitSlotsForTest(),
                        SlotRange(0, 0))) ++failed;
    }
    // 边界：ClearDigitSlotsOverride 后恢复默认 [0, min(n,10))
    {
        taishen::CCandidateWindow wnd;
        wnd.SetDigitSlots(2, 5);
        int w = 0;
        int h = 0;
        wnd.PrepareLayoutForTest("zhong", MakeCands(15), 0, 1, w, h);
        wnd.ClearDigitSlotsOverride();
        ++total;
        if (!CheckSlots("clear-restore-default", wnd.DrawnDigitSlotsForTest(),
                        SlotRange(0, 10))) ++failed;
    }

    std::printf("[S4-3] digit slot matrix: %d/%d passed\n", total - failed, total);
    return failed;
}

/// 窗口冒烟（仅 --gui 时运行；控制台输出，不弹阻塞对话框）
int RunGuiSmoke()
{
    taishen::CCandidateWindow wnd;

    if (!wnd.Initialize()) {
        std::printf("[FAIL] GUI smoke: Initialize failed\n");
        return 1;
    }

    RECT caret = {100, 200, 120, 220};
    std::vector<std::string> candidates = {"中国", "中", "种", "重", "钟", "终"};
    wnd.UpdateState("zhong", candidates, caret);
    wnd.SetSelectedIndex(0);
    Sleep(2000);

    wnd.Hide();
    Sleep(500);

    RECT caret2 = {300, 400, 320, 420};
    std::vector<std::string> candidates2 = {"你好", "你", "拟", "妮"};
    wnd.UpdateState("nihao", candidates2, caret2);
    Sleep(2000);

    return 0;
}

} // namespace

int main(int argc, char** argv)
{
    if (RunDigitSlotMatrix() != 0) {
        return 1;
    }
    if (argc > 1 && std::strcmp(argv[1], "--gui") == 0) {
        return RunGuiSmoke();
    }
    return 0;
}
