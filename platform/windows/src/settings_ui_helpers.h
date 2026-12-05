/// 现代化设置窗体 — 公共布局与控件辅助（供 settings_*.cpp 共享）
///
/// 保持各模块源文件简洁清晰，同时不增加 `settings_window.cpp` 行数。

#pragma once

#include <algorithm>
#include <string>

#include "ui_button.h"
#include "ui_checkbox.h"
#include "ui_label.h"
#include "ui_layout.h"

namespace taishen {
namespace settings_ui {

/// 应用级配置：延迟删除行（避免在按钮 OnClick 栈内同步删除行导致悬垂访问）
constexpr UINT kMsgRemoveAppRow = WM_APP + 1;

/// 表单行：Label 固定宽 + 控件弹性撑满
class FormRowLayout : public UILayout
{
public:
    explicit FormRowLayout(int labelW)
        : UILayout(UILayout::Dir::H)
        , m_labelW(labelW)
    {
        SetGap(12);
    }

    void Layout() override
    {
        const int x = m_rect.left;
        const int y = m_rect.top;
        const int w = m_rect.right - m_rect.left;
        const int h = m_rect.bottom - m_rect.top;
        if (w <= 0 || m_children.size() < 2) {
            return;
        }
        m_children[0]->SetRect({ x, y, x + m_labelW, y + h });
        m_children[1]->SetRect({ x + m_labelW + m_gap, y, x + w, y + h });
    }

private:
    int m_labelW;
};

/// 表单行辅助：Label + 控件的 HBox
inline UILayout* FormRow(const std::wstring& label, UIControl* control, int labelW = 130)
{
    auto* row = new FormRowLayout(labelW);
    auto* lbl = new UILabel(label);
    row->AddChild(lbl);
    row->AddChild(control);
    return row;
}

/// 按钮内容宽估算（字数 × 15px + 左右内边距）
inline int ButtonWidth(const std::wstring& text)
{
    return static_cast<int>(text.size() * 15) + 32;
}

/// 复选行：默认 toggle 开关
inline UICheckBox* CheckRow(UILayout* page, const std::wstring& text)
{
    auto* chk = new UICheckBox(text);
    chk->SetSwitchMode(true);
    page->AddChild(chk);
    return chk;
}

/// 圆角卡片容器：cardBg 背景 + 可选粗体标题 + 子控件行，高度自适应
class CardLayout : public UILayout
{
public:
    explicit CardLayout(const std::wstring& title = L"")
        : UILayout(UILayout::Dir::V)
    {
        SetPadding(16);
        SetGap(12);
        if (!title.empty()) {
            auto* header = new UILabel(title);
            header->SetBold(true);
            AddChild(header);
        }
    }

    void Draw(UIRenderer& r, const UITheme& t) override
    {
        const D2D1_RECT_F rc = D2D1::RectF(static_cast<float>(X()),
                                           static_cast<float>(Y()),
                                           static_cast<float>(X() + Width()),
                                           static_cast<float>(Y() + Height()));
        r.FillRoundedRect(rc, t.cardRadius, t.cardBg);
        UILayout::Draw(r, t);
    }

    int PreferredHeight(int width) const override
    {
        return ContentHeight(width);
    }
};

/// 多行说明文字：左对齐自动换行，高度按行数估算
class HintText : public UILabel
{
public:
    HintText(std::wstring text, int lines)
        : UILabel(std::move(text))
        , m_lines(lines)
    {
        SetWrap(true);
        SetDim(true);
    }

    int PreferredHeight(int /*width*/) const override { return m_lines * 20 + 6; }

private:
    int m_lines;
};

/// 按钮行：水平排列 1~3 个按钮，按文本内容宽度分配
class ActionRowLayout : public UILayout
{
public:
    ActionRowLayout()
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
        if (w <= 0 || m_children.empty()) {
            return;
        }
        int cx = x;
        for (UIControl* c : m_children) {
            if (!c->IsVisible()) {
                continue;
            }
            int cw = 110;
            if (auto* btn = dynamic_cast<UIButton*>(c)) {
                cw = ButtonWidth(btn->Text());
            }
            if (cx + cw > x + w) {
                cw = (std::max)(40, x + w - cx);
            }
            c->SetRect({ cx, y, cx + cw, y + h });
            cx += cw + m_gap;
        }
    }
};

/// 等宽多列复选网格容器（如模糊音 9 组 3×3）：
/// - 每列平分容器可用宽度（规避裸 UILayout::Dir::H 按 PreferredHeight=28 挤压子控件）
/// - PreferredHeight 按可见行数 × 行高自适应（规避 CardLayout 按默认 32px 挤压多行）
/// - 浅层圆角分组底框（t.bg + 1px t.border），视觉上与上方总开关形成清晰归属
class CheckGridLayout : public UILayout
{
public:
    explicit CheckGridLayout(int cols = 3, int rowH = 28)
        : UILayout(UILayout::Dir::Grid)
        , m_rowH(rowH > 0 ? rowH : 28)
    {
        SetCols(cols > 0 ? cols : 1);
        SetPadding(0);
        SetGap(12);
    }

    void SetInsets(int padX, int padY) { m_padX = padX; m_padY = padY; Invalidate(); }
    void SetCellGaps(int colGap, int rowGap) { m_colGap = colGap; m_rowGap = rowGap; Invalidate(); }
    void SetDrawPanel(bool on) { m_drawPanel = on; Invalidate(); }

    int PreferredHeight(int /*width*/) const override
    {
        int visible = 0;
        for (const UIControl* c : m_children) {
            if (c->IsVisible()) {
                ++visible;
            }
        }
        if (visible == 0 || m_cols <= 0) {
            return 2 * m_padY;
        }
        const int rows = (visible + m_cols - 1) / m_cols;
        return 2 * m_padY + rows * m_rowH + (rows - 1) * m_rowGap;
    }

    void Draw(UIRenderer& r, const UITheme& t) override
    {
        if (m_drawPanel && Width() > 0 && Height() > 0) {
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
        const int visible = static_cast<int>(std::count_if(
            m_children.begin(), m_children.end(),
            [](const UIControl* c) { return c->IsVisible(); }));
        if (visible == 0 || m_cols <= 0) {
            return;
        }
        const int contentW = (m_rect.right - m_rect.left) - 2 * m_padX;
        const int contentH = (m_rect.bottom - m_rect.top) - 2 * m_padY;
        if (contentW <= 0 || contentH <= 0) {
            return;
        }
        const int rows = (visible + m_cols - 1) / m_cols;
        const int cellW = (std::max)(1, (contentW - (m_cols - 1) * m_colGap) / m_cols);
        const int cellH = (std::max)(1, (contentH - (rows - 1) * m_rowGap) / rows);

        int idx = 0;
        for (UIControl* c : m_children) {
            if (!c->IsVisible()) {
                continue;
            }
            const int row = idx / m_cols;
            const int col = idx % m_cols;
            const int cx = m_rect.left + m_padX + col * (cellW + m_colGap);
            const int cy = m_rect.top + m_padY + row * (cellH + m_rowGap);
            const int contentRight = m_rect.right - m_padX;
            const int right = (col == m_cols - 1 && contentRight >= cx + cellW)
                ? contentRight
                : (cx + cellW);
            c->SetRect({ cx, cy, right, cy + cellH });
            if (auto* sub = dynamic_cast<UILayout*>(c)) {
                sub->Layout();
            }
            ++idx;
        }
    }

private:
    int m_rowH = 28;
    int m_padX = 12;
    int m_padY = 8;
    int m_colGap = 12;
    int m_rowGap = 6;
    bool m_drawPanel = true;
};

} // namespace settings_ui
} // namespace taishen
