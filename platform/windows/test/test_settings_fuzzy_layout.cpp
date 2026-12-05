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

    // 5. 高级页布局回归：说明与操作按钮拆行无遮挡、空态提示不裁切、双行规则卡各下拉框留足宽度
    taishen::CSettingsWindow::AdvancedLayoutMetricsForTest adv{};
    wnd.MeasureAdvancedPageLayoutForTest(kCardW, adv);
    const auto rectW = [](const RECT& r) { return r.right - r.left; };
    const auto rectH = [](const RECT& r) { return r.bottom - r.top; };

    if (rectW(adv.descRect) < kCardW - 2 * kCardPad || rectH(adv.descRect) < 40) {
        printf("FAIL: advanced desc squeezed rect=[%ld,%ld,%ld,%ld]\n",
               adv.descRect.left, adv.descRect.top, adv.descRect.right, adv.descRect.bottom);
        return 10;
    }
    if (adv.pickBtnRect.top < adv.descRect.bottom ||
        adv.addBtnRect.left <= adv.pickBtnRect.right ||
        adv.addBtnRect.right > kCardW - kCardPad) {
        printf("FAIL: advanced action buttons overlap/out-of-bounds pick=[%ld,%ld,%ld,%ld] add=[%ld,%ld,%ld,%ld]\n",
               adv.pickBtnRect.left, adv.pickBtnRect.top, adv.pickBtnRect.right, adv.pickBtnRect.bottom,
               adv.addBtnRect.left, adv.addBtnRect.top, adv.addBtnRect.right, adv.addBtnRect.bottom);
        return 11;
    }
    if (rectW(adv.emptyHintRect) < kCardW - 2 * kCardPad || rectH(adv.emptyHintRect) < 40 ||
        adv.emptyHintRect.bottom > adv.cardHeightEmpty - kCardPad) {
        printf("FAIL: advanced empty hint clipped rect=[%ld,%ld,%ld,%ld] cardH=%d\n",
               adv.emptyHintRect.left, adv.emptyHintRect.top, adv.emptyHintRect.right, adv.emptyHintRect.bottom,
               adv.cardHeightEmpty);
        return 12;
    }

    const RECT& editRc = adv.rowChildRects[0];
    const RECT& modeRc = adv.rowChildRects[1];
    const RECT& inlineRc = adv.rowChildRects[2];
    const RECT& selfDrawRc = adv.rowChildRects[3];
    const RECT& vimRc = adv.rowChildRects[4];
    const RECT& delRc = adv.rowChildRects[5];

    if (rectW(editRc) < 350 || rectW(delRc) < 28 || editRc.right >= delRc.left ||
        delRc.right > adv.rowRect.right) {
        printf("FAIL: advanced row1 layout bad edit=[%ld,%ld,%ld,%ld] del=[%ld,%ld,%ld,%ld]\n",
               editRc.left, editRc.top, editRc.right, editRc.bottom,
               delRc.left, delRc.top, delRc.right, delRc.bottom);
        return 13;
    }
    // 三个下拉框（含左右内边距与箭头 30px）宽度需 >= 100px 才能完整显示「跟随全局」「行内:默认」「自绘:默认」
    if (modeRc.top <= editRc.bottom ||
        rectW(modeRc) < 100 || rectW(inlineRc) < 100 || rectW(selfDrawRc) < 100 ||
        rectW(vimRc) < 60 ||
        modeRc.right >= inlineRc.left ||
        inlineRc.right >= selfDrawRc.left ||
        selfDrawRc.right >= vimRc.left ||
        vimRc.right > adv.rowRect.right ||
        adv.rowRect.bottom > adv.cardHeightWithRow - kCardPad) {
        printf("FAIL: advanced row2 layout bad mode=%ld inline=%ld selfDraw=%ld vim=%ld cardH=%d\n",
               rectW(modeRc), rectW(inlineRc), rectW(selfDrawRc), rectW(vimRc),
               adv.cardHeightWithRow);
        return 14;
    }
    printf("PASS: advanced layout OK (desc=%ldx%ld edit=%ld mode=%ld inline=%ld selfDraw=%ld vim=%ld)\n",
           rectW(adv.descRect), rectH(adv.descRect),
           rectW(editRc), rectW(modeRc), rectW(inlineRc), rectW(selfDrawRc), rectW(vimRc));
    return 0;
}
