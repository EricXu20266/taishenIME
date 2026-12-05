/// 自研窗体系统 — 文本标签实现（V0.3.1）

#include "ui_label.h"

namespace taishen {

UILabel::UILabel(std::wstring text)
    : m_text(std::move(text))
{
}

void UILabel::Draw(UIRenderer& r, const UITheme& t)
{
    if (m_text.empty() || Width() <= 0 || Height() <= 0) {
        return;
    }
    DWRITE_TEXT_ALIGNMENT align = DWRITE_TEXT_ALIGNMENT_LEADING;
    switch (m_align) {
    case Align::Center: align = DWRITE_TEXT_ALIGNMENT_CENTER; break;
    case Align::Right:  align = DWRITE_TEXT_ALIGNMENT_TRAILING; break;
    default: break;
    }
    const D2D1_COLOR_F color = m_hasCustomColor ? m_customColor
                                                : (m_dim ? t.textDim : t.text);
    // 始终裁剪到控件自身矩形；单行模式走 noWrap 避免竖向折行或越界绘制到邻近控件上
    const D2D1_RECT_F rc = D2D1::RectF(static_cast<float>(X()), static_cast<float>(Y()),
                                       static_cast<float>(X() + Width()),
                                       static_cast<float>(Y() + Height()));
    r.PushClip(rc);
    r.DrawText(m_text, rc, t.fontSize, color, m_bold, align,
               DWRITE_PARAGRAPH_ALIGNMENT_CENTER, !m_wrap);
    r.PopClip();
}

} // namespace taishen
