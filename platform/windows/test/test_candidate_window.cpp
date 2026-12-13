/// 候选窗口测试 — 独立 exe（控制台目标）
///
/// 默认：F3 服务端权威数字槽位渲染一致性矩阵（无头，不创建 HWND），返回 0 = 通过。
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

/// F3：服务端权威槽位区间（快照驱动）渲染一致性矩阵。
/// 模拟生产路径：server 经 SetServerDigitSlots 把 core `grid.digit_slots` 区间喂给候选窗，
/// 断言 DrawnDigitSlotsForTest() 与权威区间逐项一致（页上限 9，不再有第 10 槽用例）。
/// 五组页面场景 + 两组判别用例（证明「服务端区间优先于自算」，而非平凡相等）。
int RunDigitSlotMatrix()
{
    struct SlotCase {
        const char* name;
        size_t n;     // 候选数
        size_t start; // 服务端权威区间 start
        size_t end;   // 服务端权威区间 end（开区间）
    };
    const SlotCase cases[] = {
        // 五组页面场景（grid.digit_slots = 0..page_len）
        { "page7-full",         7, 0, 7 },
        { "page9-full",         9, 0, 9 },
        { "last-page-3",        3, 0, 3 },
        { "page3-of-many",      7, 0, 7 },
        { "v-symbol-page",      5, 0, 5 },
        // 判别 1：服务端区间为自算 [0,min(n,10)) 的真子集 → 证明走服务端而非自算
        { "server-subset-5of9", 9, 0, 5 },
        // 判别 2：非零 start 区间（未来跨页编号）→ 自算永远得不出
        { "server-offset-2to7", 9, 2, 7 },
    };

    int failed = 0;
    int total = 0;
    for (const auto& c : cases) {
        taishen::CCandidateWindow wnd;
        wnd.SetServerDigitSlots(c.start, c.end);
        int w = 0;
        int h = 0;
        wnd.PrepareLayoutForTest("zhong", MakeCands(c.n), 0, 1, w, h);
        // 服务端区间钳位至候选数（core 已保证 end ≤ 9；用例 end ≤ n 不触发钳位）
        size_t expStart = (std::min)(c.start, c.n);
        size_t expEnd = (std::min)(c.end, c.n);
        if (expEnd < expStart) expEnd = expStart;
        const std::vector<size_t> expect = SlotRange(expStart, expEnd);
        char name[128];
        std::snprintf(name, sizeof(name), "n=%zu %s", c.n, c.name);
        ++total;
        if (!CheckSlots(name, wnd.DrawnDigitSlotsForTest(), expect)) ++failed;
    }

    std::printf("[F3] server digit slot matrix: %d/%d passed\n", total - failed, total);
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
