/// 设置页模糊音 9 组独立开关布局回归测试（无头验证）
///
/// 验证：
///   1. 9 组模糊音复选框按 3×3 等宽网格展开，不被裸 HBox 压成 28px 宽导致文字竖向挤扁；
///   2. 行列对齐、无重叠、完整落在卡片内容区内；
///   3. 点击每项勾选框右侧文字区（left + 44px）均精确命中自身。
/// 返回 0 = 通过。

#include <windows.h>
#include <cstdio>

#include "settings_window.h"

HMODULE g_hModule = nullptr;

int wmain()
{
    g_hModule = GetModuleHandleW(nullptr);
    printf("=== Settings fuzzy-pinyin 3x3 layout regression test ===\n");

    // 设置窗体默认宽 640：nav=120 / ScrollPanel pad=16×2 → 卡片外宽 488，内宽 456
    constexpr int kCardW = 488;
    constexpr int kCardPad = 16;

    taishen::CSettingsWindow wnd(L"", 1);
    RECT rects[9] = {};
    RECT masterRc{};
    int cardH = 0;
    int hitIndices[9] = {};
    wnd.MeasureFuzzyGroupLayoutForTest(kCardW, rects, &masterRc, &cardH, hitIndices);

    if (cardH <= 0 || masterRc.bottom <= masterRc.top) {
        printf("FAIL: master switch or card height invalid (cardH=%d master=[%ld,%ld,%ld,%ld])\n",
               cardH, masterRc.left, masterRc.top, masterRc.right, masterRc.bottom);
        return 1;
    }

    // 1. 每项尺寸：至少宽 100px（容得下 16px 方框 + 8px 间距 + "an↔ang" 文字且留有余量），高 >= 24px
    for (int i = 0; i < 9; ++i) {
        const long w = rects[i].right - rects[i].left;
        const long h = rects[i].bottom - rects[i].top;
        if (w < 100 || h < 24) {
            printf("FAIL: item[%d] squeezed rect=[%ld,%ld,%ld,%ld] (w=%ld h=%ld, expect w>=100 h>=24)\n",
                   i, rects[i].left, rects[i].top, rects[i].right, rects[i].bottom, w, h);
            return 2;
        }
        if (rects[i].left < kCardPad || rects[i].right > kCardW - kCardPad ||
            rects[i].top <= masterRc.bottom || rects[i].bottom > cardH - kCardPad) {
            printf("FAIL: item[%d] out of card bounds rect=[%ld,%ld,%ld,%ld] (card=%dx%d masterBottom=%ld)\n",
                   i, rects[i].left, rects[i].top, rects[i].right, rects[i].bottom,
                   kCardW, cardH, masterRc.bottom);
            return 3;
        }
    }

    // 2. 3×3 网格行列对齐与间距无重叠
    for (int row = 0; row < 3; ++row) {
        for (int col = 0; col < 3; ++col) {
            const int idx = row * 3 + col;
            if (rects[idx].top != rects[row * 3].top ||
                rects[idx].bottom != rects[row * 3].bottom) {
                printf("FAIL: row %d vertical misalignment at col %d\n", row, col);
                return 4;
            }
            if (rects[idx].left != rects[col].left) {
                printf("FAIL: col %d horizontal misalignment at row %d (%ld vs %ld)\n",
                       col, row, rects[idx].left, rects[col].left);
                return 5;
            }
            if (col > 0 && rects[idx].left < rects[idx - 1].right + 4) {
                printf("FAIL: row %d col %d/%d horizontal overlap/tight (%ld vs %ld)\n",
                       row, col - 1, col, rects[idx - 1].right, rects[idx].left);
                return 6;
            }
        }
        if (row > 0 && rects[row * 3].top < rects[(row - 1) * 3].bottom + 2) {
            printf("FAIL: row %d/%d vertical overlap/tight (%ld vs %ld)\n",
                   row - 1, row, rects[(row - 1) * 3].bottom, rects[row * 3].top);
            return 7;
        }
    }

    // 3. 覆盖卡片大部分宽度（不能全挤在左端 100px）
    const long totalSpan = rects[2].right - rects[0].left;
    if (totalSpan < 360) {
        printf("FAIL: 3-column span too narrow (%ldpx, expect >=360px)\n", totalSpan);
        return 8;
    }

    // 4. 文字区命中检测（每项点击自身标签位置必须命中自身）
    for (int i = 0; i < 9; ++i) {
        if (hitIndices[i] != i) {
            printf("FAIL: label hit-test mismatch at item[%d] got=%d\n", i, hitIndices[i]);
            return 9;
        }
    }

    printf("PASS: 3x3 fuzzy layout OK (cell=%ldx%ld span=%ld cardH=%d)\n",
           rects[0].right - rects[0].left,
           rects[0].bottom - rects[0].top,
           totalSpan,
           cardH);
    return 0;
}
