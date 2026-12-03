/// 现代化设置窗体 — 模糊音 9 组独立开关面板（Q2.1）
///
/// 拆出本文件以保持 `settings_window.cpp` 不突破架构行数棘轮上限。

#include "settings_window.h"
#include "settings_ui_helpers.h"

namespace taishen {

namespace {

struct FuzzyGroupUiMeta {
    const wchar_t* label;
    bool ImeConfig::* field;
};

constexpr FuzzyGroupUiMeta kFuzzyGroupMeta[9] = {
    { L"z↔zh",   &ImeConfig::fuzzy_z_zh },
    { L"c↔ch",   &ImeConfig::fuzzy_c_ch },
    { L"s↔sh",   &ImeConfig::fuzzy_s_sh },
    { L"an↔ang", &ImeConfig::fuzzy_an_ang },
    { L"en↔eng", &ImeConfig::fuzzy_en_eng },
    { L"in↔ing", &ImeConfig::fuzzy_in_ing },
    { L"n↔l",    &ImeConfig::fuzzy_n_l },
    { L"f↔h",    &ImeConfig::fuzzy_f_h },
    { L"r↔l",    &ImeConfig::fuzzy_r_l },
};

} // namespace

void CSettingsWindow::BuildFuzzyGroupRows(UILayout* parent)
{
    m_chkFuzzy = new UICheckBox(L"模糊音总开关（9 组独立可选，默认全关）");
    m_chkFuzzy->SetSwitchMode(true);
    parent->AddChild(m_chkFuzzy);

    auto* grid = new settings_ui::CheckGridLayout(3, 28);
    grid->SetInsets(12, 8);
    grid->SetCellGaps(12, 6);
    for (int idx = 0; idx < 9; ++idx) {
        auto* chk = new UICheckBox(kFuzzyGroupMeta[idx].label);
        chk->SetSwitchMode(false);
        chk->SetOnChanged([this](bool on) {
            if (on && m_chkFuzzy != nullptr) {
                m_chkFuzzy->SetChecked(true);
            }
        });
        m_chkFuzzyGroups[idx] = chk;
        grid->AddChild(chk);
    }
    parent->AddChild(grid);
}

void CSettingsWindow::ApplyFuzzyGroupsToUI()
{
    if (m_chkFuzzy != nullptr) {
        m_chkFuzzy->SetChecked(m_cfg.fuzzy_enabled);
    }
    for (int i = 0; i < 9; ++i) {
        if (m_chkFuzzyGroups[i] != nullptr) {
            m_chkFuzzyGroups[i]->SetChecked(m_cfg.*(kFuzzyGroupMeta[i].field));
        }
    }
}

void CSettingsWindow::CollectFuzzyGroupsFromUI()
{
    if (m_chkFuzzy != nullptr) {
        m_cfg.fuzzy_enabled = m_chkFuzzy->IsChecked();
    }
    for (int i = 0; i < 9; ++i) {
        if (m_chkFuzzyGroups[i] != nullptr) {
            m_cfg.*(kFuzzyGroupMeta[i].field) = m_chkFuzzyGroups[i]->IsChecked();
        }
    }
}

void CSettingsWindow::MeasureFuzzyGroupLayoutForTest(int cardWidth,
                                                     RECT outRects[9],
                                                     RECT* outMasterRect,
                                                     int* outCardHeight,
                                                     int outHitIndices[9])
{
    auto* card = new settings_ui::CardLayout(L"输入模式");
    BuildFuzzyGroupRows(card);
    const int cardH = card->PreferredHeight(cardWidth);
    card->SetRect({ 0, 0, cardWidth, cardH });
    card->Layout();

    if (outMasterRect != nullptr && m_chkFuzzy != nullptr) {
        *outMasterRect = m_chkFuzzy->Rect();
    }
    if (outCardHeight != nullptr) {
        *outCardHeight = cardH;
    }
    for (int i = 0; i < 9; ++i) {
        outRects[i] = (m_chkFuzzyGroups[i] != nullptr) ? m_chkFuzzyGroups[i]->Rect() : RECT{};
        if (outHitIndices != nullptr) {
            outHitIndices[i] = -1;
            if (m_chkFuzzyGroups[i] != nullptr) {
                const RECT rc = outRects[i];
                // 测试勾选框右侧标签区（box=16 + gap=8 + 20 = +44px）是否命中自身
                const int probeX = rc.left + 44;
                const int probeY = (rc.top + rc.bottom) / 2;
                UIControl* hit = card->HitTestTree(probeX, probeY);
                for (int j = 0; j < 9; ++j) {
                    if (hit == m_chkFuzzyGroups[j]) {
                        outHitIndices[i] = j;
                        break;
                    }
                }
            }
        }
    }

    DeleteControlTree(card);
    m_chkFuzzy = nullptr;
    for (int i = 0; i < 9; ++i) {
        m_chkFuzzyGroups[i] = nullptr;
    }
}

} // namespace taishen
