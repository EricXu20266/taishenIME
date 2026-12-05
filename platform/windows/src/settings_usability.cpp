/// 现代化设置窗体 — 迁移预设与 EnumWindows 进程拾取器（Q2.2）
///
/// 拆出本文件以保持 `settings_window.cpp` 不突破架构行数棘轮上限。

#include "settings_window.h"
#include "process_picker.h"
#include "settings_ui_helpers.h"

#include <algorithm>
#include <cwctype>

namespace taishen {

namespace {

using settings_ui::ActionRowLayout;
using settings_ui::ButtonWidth;
using settings_ui::CardLayout;
using settings_ui::HintText;
using settings_ui::kMsgRemoveAppRow;

/// 应用级配置双行规则卡：
/// - 第 1 行：进程名输入框（全宽弹性）+ 删除按钮（×）
/// - 第 2 行：中英模式 / 行内策略 / 自绘策略三个宽敞下拉框 + vim 勾选
/// 避免 6 个控件硬塞单行导致下拉选项（跟随全局 / 行内:默认 / 自绘:默认）截断。
class AppRowLayout : public UILayout
{
public:
    AppRowLayout()
        : UILayout(UILayout::Dir::V)
    {
        SetPadding(0);
        SetGap(0);
    }

    static constexpr int kPadX = 8;
    static constexpr int kPadY = 8;
    static constexpr int kRowH = 30;
    static constexpr int kRowGap = 6;
    static constexpr int kColGap = 6;
    static constexpr int kDelW = 30;
    static constexpr int kTotalH = 2 * kPadY + 2 * kRowH + kRowGap;

    int PreferredHeight(int /*width*/) const override { return kTotalH; }

    void Draw(UIRenderer& r, const UITheme& t) override
    {
        if (Width() > 0 && Height() > 0) {
            const D2D1_RECT_F rc = D2D1::RectF(
                static_cast<float>(X()),
                static_cast<float>(Y()),
                static_cast<float>(X() + Width()),
                static_cast<float>(Y() + Height()));
            r.FillRoundedRect(rc, t.cornerRadius, t.bg);
            r.DrawRoundedRect(rc, t.cornerRadius, t.border, 1.0f);
        }
        UILayout::Draw(r, t);
    }

    void Layout() override
    {
        const int x = m_rect.left + kPadX;
        const int y = m_rect.top + kPadY;
        const int w = (m_rect.right - m_rect.left) - 2 * kPadX;
        if (w <= 0 || m_children.size() < 6) {
            return;
        }
        // 顺序：0=edit / 1=中英模式 / 2=行内策略 / 3=自绘策略 / 4=vim / 5=×
        // 第 1 行：进程名输入框 + 删除按钮
        const int editW = (std::max)(80, w - kDelW - kColGap);
        m_children[0]->SetRect({ x, y, x + editW, y + kRowH });
        m_children[5]->SetRect({ x + editW + kColGap, y, x + w, y + kRowH });

        // 第 2 行：中英 / 行内 / 自绘 / vim（保证 440px 下下拉框宽 114/118/118，文字零截断）
        const int y2 = y + kRowH + kRowGap;
        int modeW = 114;
        int inlineW = 118;
        int selfDrawW = 118;
        constexpr int kMinVimW = 60;
        const int availCols = w - 3 * kColGap;
        if (modeW + inlineW + selfDrawW + kMinVimW > availCols) {
            const int comboSpace = (std::max)(180, availCols - kMinVimW);
            modeW = comboSpace / 3;
            inlineW = comboSpace / 3;
            selfDrawW = comboSpace - modeW - inlineW;
        }
        int cx = x;
        m_children[1]->SetRect({ cx, y2, cx + modeW, y2 + kRowH });
        cx += modeW + kColGap;
        m_children[2]->SetRect({ cx, y2, cx + inlineW, y2 + kRowH });
        cx += inlineW + kColGap;
        m_children[3]->SetRect({ cx, y2, cx + selfDrawW, y2 + kRowH });
        cx += selfDrawW + kColGap;
        m_children[4]->SetRect({ cx, y2, x + w, y2 + kRowH });
    }
};

/// 应用级配置列表容器：高度按子控件实际 PreferredHeight 之和自适应（兼顾空态多行提示与双行规则卡）
class AppListLayout : public UILayout
{
public:
    AppListLayout()
        : UILayout(UILayout::Dir::V)
    {
        SetPadding(0);
        SetGap(8);
    }

    int PreferredHeight(int width) const override
    {
        return ContentHeight(width);
    }
};

/// 预设行：下拉框占满左侧 + 应用按钮固定按文本宽
class PresetRowLayout : public UILayout
{
public:
    PresetRowLayout()
        : UILayout(UILayout::Dir::H)
    {
        SetGap(8);
    }

    int PreferredHeight(int /*width*/) const override { return 32; }

    void Layout() override
    {
        const int x = m_rect.left;
        const int y = m_rect.top;
        const int w = m_rect.right - m_rect.left;
        const int h = m_rect.bottom - m_rect.top;
        if (w <= 0 || m_children.size() < 2) {
            return;
        }
        const int btnW = ButtonWidth(L"应用预设");
        const int comboW = (std::max)(80, w - btnW - m_gap);
        m_children[0]->SetRect({ x, y, x + comboW, y + h });
        m_children[1]->SetRect({ x + comboW + m_gap, y, x + w, y + h });
    }
};

std::wstring ToLowerCopy(std::wstring s)
{
    for (wchar_t& ch : s) {
        ch = static_cast<wchar_t>(towlower(ch));
    }
    return s;
}

} // namespace

void CSettingsWindow::BuildPresetCard(UILayout* page)
{
    auto* card = new CardLayout(L"迁移预设（一键对齐常用输入法习惯）");
    auto* row = new PresetRowLayout();

    m_comboPreset = new UIComboBox();
    m_comboPreset->SetItems({
        L"泰深默认（横排 · 行内预编辑 · -/= 翻页）",
        L"微软拼音风格（横排 · 行内预编辑 · 微软双拼）",
        L"搜狗拼音风格（横排 · 窗口拼音 · ,/. 与 -/= 翻页）",
        L"小狼毫 / RIME 风格（竖排 · 行内预编辑 · [/] 定字）",
    });
    m_comboPreset->SetSelectedIndex(0);

    auto* btnApply = new UIButton(L"应用预设");
    btnApply->SetOnClick([this]() {
        const int idx = m_comboPreset != nullptr ? m_comboPreset->SelectedIndex() : 0;
        CollectFromUI();
        ApplyMigrationPreset(m_cfg, static_cast<MigrationPreset>(std::clamp(idx, 0, 3)));
        ApplyToUI();
        Invalidate();
    });

    row->AddChild(m_comboPreset);
    row->AddChild(btnApply);
    card->AddChild(row);
    card->AddChild(new HintText(
        L"仅调整候选布局、翻页键与输入习惯，保留应用级配置与词库路径；点击「确定」后保存生效。",
        2));
    page->AddChild(card);
}

bool CSettingsWindow::AddAppRowWithName(const std::wstring& exeName)
{
    const std::wstring lower = ToLowerCopy(exeName);
    if (lower.empty()) {
        return false;
    }
    const bool dup = std::any_of(m_appData.begin(), m_appData.end(),
                                 [&](const AppRowData& d) {
                                     return ToLowerCopy(d.name) == lower;
                                 });
    if (dup) {
        return false;
    }
    m_appData.push_back(AppRowData{ lower, 0, 0, 0, false });
    RebuildAppList();
    return true;
}

void CSettingsWindow::ShowAppPickerMenu()
{
    const std::vector<RunningWindowApp> apps = EnumerateVisibleWindowApps();
    HMENU menu = CreatePopupMenu();
    if (menu == nullptr) {
        return;
    }

    if (apps.empty()) {
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, L"（未检测到其他可见窗口）");
    } else {
        for (size_t i = 0; i < apps.size(); ++i) {
            const bool exists = std::any_of(
                m_appData.begin(), m_appData.end(),
                [&](const AppRowData& d) {
                    return ToLowerCopy(d.name) == apps[i].exeName;
                });
            std::wstring label = apps[i].exeName;
            if (!apps[i].windowTitle.empty()) {
                label += L"  —  " + apps[i].windowTitle;
            }
            UINT flags = MF_STRING | (exists ? MF_CHECKED : 0);
            AppendMenuW(menu, flags, static_cast<UINT_PTR>(i + 1), label.c_str());
        }
    }

    POINT pt{};
    GetCursorPos(&pt);
    const int cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTBUTTON,
                                   pt.x, pt.y, 0, Hwnd(), nullptr);
    DestroyMenu(menu);

    if (cmd > 0 && static_cast<size_t>(cmd - 1) < apps.size()) {
        AddAppRowWithName(apps[static_cast<size_t>(cmd - 1)].exeName);
    }
}

void CSettingsWindow::BuildAdvancedPage()
{
    UILayout* page = m_pageRoots[3];

    // 卡片 1：应用级配置（说明与操作按钮拆行，避免窄列截断）
    auto* card1 = new CardLayout(L"应用级配置");
    card1->AddChild(new HintText(
        L"按进程名（如 cmd.exe、code.exe）覆盖首次进入时的中英状态、行内预编辑、自绘策略与 vim 模式。",
        2));

    auto* actions = new ActionRowLayout();
    auto* btnPick = new UIButton(L"拾取进程…");
    btnPick->SetOnClick([this]() { ShowAppPickerMenu(); });
    auto* btnAdd = new UIButton(L"+ 添加规则");
    btnAdd->SetOnClick([this]() { AddAppRow(); });
    actions->AddChild(btnPick);
    actions->AddChild(btnAdd);
    card1->AddChild(actions);

    m_appList = new AppListLayout();
    card1->AddChild(m_appList);
    page->AddChild(card1);

    // 卡片 2：出厂默认与字段说明（明确内置终端默认英文与各列语义）
    auto* card2 = new CardLayout(L"出厂默认与字段说明");
    card2->AddChild(new HintText(
        L"内置默认英文：cmd.exe、powershell.exe、pwsh.exe、wt.exe、windowsterminal.exe、conhost.exe、mintty.exe、nvim-qt.exe（在上方显式设为「默认中文」可覆盖）。",
        3));
    card2->AddChild(new HintText(
        L"中英模式：仅决定首次进入该进程时的默认状态，手动切换后会按进程独立记忆。",
        2));
    card2->AddChild(new HintText(
        L"行内 / 自绘：兼容特殊宿主用（游戏吞组合串选「行内:禁用」；双候选窗选「禁止自绘」；无候选窗选「强制自绘」）。",
        2));
    card2->AddChild(new HintText(
        L"vim：按 Esc / Ctrl+C / Ctrl+[ 自动切回英文并透传。",
        1));
    page->AddChild(card2);
}

void CSettingsWindow::AddAppRow()
{
    m_appData.push_back({});
    RebuildAppList();
}

void CSettingsWindow::RemoveAppRow(size_t idx)
{
    if (idx < m_appData.size()) {
        m_appData.erase(m_appData.begin() + static_cast<ptrdiff_t>(idx));
        RebuildAppList();
    }
}

void CSettingsWindow::RebuildAppList()
{
    if (m_appList == nullptr) {
        return;
    }
    // 删除旧行前清理窗口悬停/焦点指针，避免删除后悬垂访问
    ClearPointerTracking();
    if (UIControl* foc = FocusControl()) {
        for (UIControl* p = foc; p != nullptr; p = p->Parent()) {
            if (p == m_appList) {
                SetFocusControl(nullptr);
                break;
            }
        }
    }
    m_appList->RemoveAllChildren(true);

    const wchar_t* const kModes[] = { L"跟随全局", L"默认英文", L"默认中文" };
    const wchar_t* const kInlineModes[] = { L"行内:默认", L"行内:开启", L"行内:禁用" };
    const wchar_t* const kSelfDrawModes[] = { L"自绘:默认", L"强制自绘", L"禁止自绘" };
    for (size_t i = 0; i < m_appData.size(); ++i) {
        auto* row = new AppRowLayout();

        auto* edit = new UIEdit();
        edit->SetText(m_appData[i].name);
        edit->SetPlaceholder(L"进程名（如 cmd.exe）");
        edit->SetOnChanged([this, i](const std::wstring& v) { m_appData[i].name = v; });

        auto* combo = new UIComboBox();
        combo->SetItems({ kModes[0], kModes[1], kModes[2] });
        combo->SetSelectedIndex(m_appData[i].mode);
        combo->SetOnSelected([this, i](int m) { m_appData[i].mode = m; });

        auto* comboInline = new UIComboBox();
        comboInline->SetItems({ kInlineModes[0], kInlineModes[1], kInlineModes[2] });
        comboInline->SetSelectedIndex(m_appData[i].inlineMode);
        comboInline->SetOnSelected([this, i](int m) { m_appData[i].inlineMode = m; });

        auto* comboSelfDraw = new UIComboBox();
        comboSelfDraw->SetItems({ kSelfDrawModes[0], kSelfDrawModes[1], kSelfDrawModes[2] });
        comboSelfDraw->SetSelectedIndex(m_appData[i].selfDraw);
        comboSelfDraw->SetOnSelected([this, i](int m) { m_appData[i].selfDraw = m; });

        auto* chkVim = new UICheckBox(L"vim");
        chkVim->SetChecked(m_appData[i].vimOn);
        chkVim->SetOnChanged([this, i](bool on) { m_appData[i].vimOn = on; });

        auto* btnDel = new UIButton(L"×");
        // 延迟删除：点击回调返回后再删行，避免在 OnClick 栈内自删除崩溃
        btnDel->SetOnClick([this, i]() {
            PostMessageW(m_hwnd, kMsgRemoveAppRow, static_cast<WPARAM>(i), 0);
        });

        row->AddChild(edit);
        row->AddChild(combo);
        row->AddChild(comboInline);
        row->AddChild(comboSelfDraw);
        row->AddChild(chkVim);
        row->AddChild(btnDel);
        m_appList->AddChild(row);
    }
    if (m_appData.empty()) {
        m_appList->AddChild(new HintText(
            L"尚未添加自定义规则。点击上方「拾取进程…」或「+ 添加规则」添加；你手动切换的中英状态也会按进程独立记忆。",
            2));
    }
    m_appList->Layout();
    ReflowPage();
}

void CSettingsWindow::MeasureAdvancedPageLayoutForTest(
    int cardWidth,
    AdvancedLayoutMetricsForTest& out)
{
    out = AdvancedLayoutMetricsForTest{};
    UILayout* savedPage = m_pageRoots[3];
    UILayout* savedList = m_appList;
    std::vector<AppRowData> savedData = m_appData;

    auto* tempPage = new UILayout(UILayout::Dir::V);
    m_pageRoots[3] = tempPage;
    m_appList = nullptr;
    m_appData.clear();

    BuildAdvancedPage();
    RebuildAppList();

    if (!tempPage->Children().empty()) {
        auto* card1 = dynamic_cast<UILayout*>(tempPage->Children()[0]);
        if (card1 != nullptr) {
            out.cardHeightEmpty = card1->PreferredHeight(cardWidth);
            card1->SetRect({ 0, 0, cardWidth, out.cardHeightEmpty });
            card1->Layout();
            // card1 子项：0=标题 1=说明 2=操作行 3=m_appList
            const auto& cc = card1->Children();
            if (cc.size() >= 4) {
                out.descRect = cc[1]->Rect();
                const auto& ac = cc[2]->Children();
                if (ac.size() >= 2) {
                    out.pickBtnRect = ac[0]->Rect();
                    out.addBtnRect = ac[1]->Rect();
                }
                if (m_appList != nullptr && !m_appList->Children().empty()) {
                    out.emptyHintRect = m_appList->Children()[0]->Rect();
                }
            }

            // 加入一条规则行后重测
            AddAppRowWithName(L"windowsterminal.exe");
            out.cardHeightWithRow = card1->PreferredHeight(cardWidth);
            card1->SetRect({ 0, 0, cardWidth, out.cardHeightWithRow });
            card1->Layout();
            if (m_appList != nullptr && !m_appList->Children().empty()) {
                UIControl* row = m_appList->Children()[0];
                out.rowRect = row->Rect();
                const auto& rc = row->Children();
                for (size_t i = 0; i < 6 && i < rc.size(); ++i) {
                    out.rowChildRects[i] = rc[i]->Rect();
                }
            }
        }
    }

    DeleteControlTree(tempPage);
    m_pageRoots[3] = savedPage;
    m_appList = savedList;
    m_appData = std::move(savedData);
}

} // namespace taishen
