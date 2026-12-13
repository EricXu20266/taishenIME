/// Direct2D 候选窗口 — 实现（V0.3.2 迁移：基于自研窗体系统）
///
/// 对应 SPEC: docs/modules/presentation/SPEC.md + docs/modules/ui-framework/SPEC.md
/// 结构：CCandidateWindow（薄封装，接口不变）→ UIWindow（置顶/不抢焦点窗口）
///       → CandidatePanel（自绘内容：圆角背景/拼音/候选/高亮/悬停/翻页指示）。
/// 布局算法与 0.1.x 完全一致（字号比例估算字宽），保证视觉零回归。

#include "candidate_format.h"
#include "candidate_window.h"
#include "debug_log.h"
#include "theme.h"
#include "ui_render.h"

#include <algorithm>
#include <windowsx.h>

namespace taishen {

namespace {

/// UTF-8 → 宽字符串（渲染用）
std::wstring Utf8ToWide(const std::string& utf8)
{
    if (utf8.empty()) {
        return std::wstring();
    }
    const int len = MultiByteToWideChar(CP_UTF8, 0, utf8.c_str(),
                                        static_cast<int>(utf8.size()),
                                        nullptr, 0);
    if (len <= 0) {
        return std::wstring();
    }
    std::wstring result(static_cast<size_t>(len), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, utf8.c_str(),
                        static_cast<int>(utf8.size()), &result[0], len);
    return result;
}

} // namespace

// ===========================================================================
// 候选内容面板（自绘）
// ===========================================================================
class CCandidateWindow::CandidatePanel : public UIControl
{
public:
    CandidatePanel()
    {
        SetRect({ 0, 0, 200, 60 });
    }

    // ── 数据（CCandidateWindow 转发）──
    void SetData(const std::string& pinyin,
                 const std::vector<std::string>& candidates,
                 int selected, int page, int totalPages)
    {
        const bool layoutChanged =
            (m_pinyin != pinyin || m_candidates != candidates ||
             m_page != page || m_totalPages != totalPages);
        m_pinyin = pinyin;
        m_candidates = candidates;
        m_selected = selected;
        m_page = page;
        m_totalPages = totalPages;
        m_hoverIndex = -1;
        m_pageHover = 0;
        if (layoutChanged) {
            m_layoutDirty = true;
        }
    }
    void SetSelectedIndex(int selected)
    {
        // 仅变更选中高亮索引，绝不置脏布局/文本测量快照
        m_selected = selected;
        m_hoverIndex = -1;
        m_pageHover = 0;
    }
    void SetCursorPos(int pos)
    {
        if (m_cursorPos != pos) {
            const bool hadPinyin = HasPinyinRow();
            m_cursorPos = pos;
            if (hadPinyin != HasPinyinRow()) {
                m_layoutDirty = true;
            }
            Invalidate();
        }
    }
    void SetTheme(const CandidateTheme& t) { m_theme = t; Invalidate(); }
    void SetFont(const std::wstring& face, float size)
    {
        if (m_fontFace != face || m_fontSize != size) {
            m_fontFace = face;
            m_fontSize = size;
            m_layoutDirty = true;
            Invalidate();
        }
    }
    void SetLayout(float corner, float hilite, int padding, int spacing)
    {
        if (m_padding != padding || m_spacing != spacing) {
            m_layoutDirty = true;
        }
        m_corner = corner;
        m_hilite = hilite;
        m_padding = padding;
        m_spacing = spacing;
        Invalidate();
    }
    void SetMultiRow(bool b)
    {
        if (m_multiRow != b) {
            m_multiRow = b;
            m_layoutDirty = true;
            Invalidate();
        }
    }
    void SetVerticalLayout(bool b)
    {
        if (m_vertical != b) {
            m_vertical = b;
            m_layoutDirty = true;
            Invalidate();
        }
    }
    void SetInlinePreedit(bool b)
    {
        if (m_inlinePreedit != b) {
            m_inlinePreedit = b;
            m_layoutDirty = true;
            Invalidate();
        }
    }
    void SetLabelFormat(const std::wstring& fmt)
    {
        if (m_labelFormat != fmt) {
            m_labelFormat = fmt;
            m_layoutDirty = true;
            Invalidate();
        }
    }
    /// S4-1b：显式数字槽位半开区间 [start, end)；触发重算布局
    void SetDigitSlots(size_t start, size_t end)
    {
        if (m_digitSlotsOverride && m_digitSlotStart == start && m_digitSlotEnd == end) return;
        m_digitSlotsOverride = true;
        m_digitSlotStart = start;
        m_digitSlotEnd = end;
        m_layoutDirty = true;
        Invalidate();
    }
    /// S4-1b：恢复默认一维语义 [0, min(n, 10))
    void ClearDigitSlots()
    {
        if (!m_digitSlotsOverride) return;
        m_digitSlotsOverride = false;
        m_layoutDirty = true;
        Invalidate();
    }
    /// F3：服务端权威槽位区间（快照驱动，生产路径）。触发重算布局。
    void SetServerDigitSlots(size_t start, size_t end)
    {
        if (m_hasServerDigitSlots && m_serverDigitSlotStart == start &&
            m_serverDigitSlotEnd == end) {
            return;
        }
        m_hasServerDigitSlots = true;
        m_serverDigitSlotStart = start;
        m_serverDigitSlotEnd = end;
        m_layoutDirty = true;
        Invalidate();
    }
    /// F3：清除服务端槽位 → 回退手动 override / 自算（v5 兼容）。
    void ClearServerDigitSlots()
    {
        if (!m_hasServerDigitSlots) return;
        m_hasServerDigitSlots = false;
        m_layoutDirty = true;
        Invalidate();
    }
    /// S4-3：最近一次布局中实际绘制了非空数字标签的候选下标
    const std::vector<size_t>& DrawnDigitSlots() const
    {
        EnsureLayoutPrepared();
        return m_drawnDigitSlots;
    }
    void SetClickCallback(ClickCallback cb) { m_clickCb = std::move(cb); }
    void SetRightClickCallback(RightClickCallback cb) { m_rightClickCb = std::move(cb); }
    void SetPageCallback(PageCallback cb) { m_pageCb = std::move(cb); }

    // ── 尺寸（DIP 逻辑坐标系，使用 DirectWrite 缓存测量，随字号与 DPI 等比缩放）──
    float MeasureTextWidth(const std::wstring& text, float fontSize) const
    {
        if (text.empty()) {
            return 0.0f;
        }
        if (Window() != nullptr) {
            return Window()->Renderer().MeasureText(text, fontSize, false, m_fontFace).width;
        }
        return static_cast<float>(text.size()) * fontSize * 0.85f;
    }

    float MaxItemWidthDip() const
    {
        return static_cast<float>(kMaxItemWidth) * (m_fontSize / 16.0f);
    }

    bool HasPinyinRow() const
    {
        if (m_pinyin.empty()) {
            return false;
        }
        if (!m_inlinePreedit) {
            return true;
        }
        // S2-4：行内预编辑时，光标移回拼音串中部/开头则在候选窗展开拼音行与光标线
        return m_cursorPos >= 0 && m_cursorPos < static_cast<int>(m_pinyin.size());
    }

    struct PreparedItem {
        std::wstring label;
        std::wstring word;
        std::wstring comment;
        float labelW = 0.0f;
        float wordW = 0.0f;
        float commentW = 0.0f;
        float itemW = 0.0f;
    };

    struct PageIndicatorLayout {
        bool visible = false;
        std::wstring midText;
        D2D1_RECT_F prevRc{};
        D2D1_RECT_F midRc{};
        D2D1_RECT_F nextRc{};
        float totalW = 0.0f;
    };

    std::wstring FormatPageNumberText() const
    {
        const int cur = (std::max)(1, (std::min)(m_page + 1, m_totalPages));
        return std::to_wstring(cur) + L"/" + std::to_wstring(m_totalPages);
    }

    /// 每轮内容/字体/布局变化后仅执行一次 UTF-8 解码与 DWrite 宽度测算，消除同帧多处重复计算
    void EnsureLayoutPrepared() const
    {
        const bool hasRenderer = (Window() != nullptr);
        if (!m_layoutDirty && m_preparedWithRenderer == hasRenderer) {
            return;
        }

        const float fontScale = m_fontSize / 16.0f;
        const float padF = static_cast<float>(m_padding);
        const float pinyinH = 18.0f * fontScale;
        const float candH = 24.0f * fontScale;
        const float labelFont = (std::max)(10.0f, m_fontSize - 2.0f);
        const float commentFont = (std::max)(10.0f, m_fontSize - 3.0f);

        const bool hasPinyin = HasPinyinRow();
        if (hasPinyin) {
            m_wPinyin = Utf8ToWide(m_pinyin);
            m_pinyinRawW = MeasureTextWidth(m_wPinyin, labelFont);
            m_pinyinW = m_pinyinRawW + 6.0f;
        } else {
            m_wPinyin.clear();
            m_pinyinRawW = 0.0f;
            m_pinyinW = 0.0f;
        }

        if (m_totalPages > 1 && !m_candidates.empty()) {
            m_pageArrowW = (std::max)(14.0f, MeasureTextWidth(L"‹", labelFont) + 6.0f);
            m_pageMidText = FormatPageNumberText();
            m_pageMidW = MeasureTextWidth(m_pageMidText, labelFont) + 6.0f;
            m_pageTotalW = m_pageArrowW * 2.0f + m_pageMidW;
        } else {
            m_pageMidText.clear();
            m_pageArrowW = 0.0f;
            m_pageMidW = 0.0f;
            m_pageTotalW = 0.0f;
        }

        m_preparedItems.clear();
        m_preparedItems.reserve(m_candidates.size());
        m_maxItemW = 0.0f;
        float sumHorizontalW = 0.0f;
        const float maxAllowed = MaxItemWidthDip();
        // S4-1b/F3：有效数字槽位区间优先级 — 手动 override（逃生口）> 服务端权威区间
        // （快照驱动，生产路径）> 自算 [0, min(n,10))（v5 回退）。
        const size_t nCand = m_candidates.size();
        size_t slotStart = 0;
        size_t slotEnd = (std::min)(nCand, static_cast<size_t>(10));
        if (m_digitSlotsOverride) {
            slotStart = (std::min)(m_digitSlotStart, nCand);
            slotEnd = (std::min)(m_digitSlotEnd, nCand);
            slotEnd = (std::min)(slotEnd, slotStart + 10);
            if (slotEnd < slotStart) slotEnd = slotStart;
        } else if (m_hasServerDigitSlots) {
            // F3：服务端权威区间仅钳到候选数（core 已保证 ≤9，不再钳 10）。
            slotStart = (std::min)(m_serverDigitSlotStart, nCand);
            slotEnd = (std::min)(m_serverDigitSlotEnd, nCand);
            if (slotEnd < slotStart) slotEnd = slotStart;
        }
        m_drawnDigitSlots.clear();
        for (size_t i = 0; i < m_candidates.size(); ++i) {
            PreparedItem item;
            const std::wstring raw = Utf8ToWide(m_candidates[i]);
            SplitCandidateComment(raw, item.word, item.comment);
            // S4-1b：仅有效槽位区间内绘制数字标签；区间外无编号（绝不出现 "11." 或重编 "1."）
            item.label = (i >= slotStart && i < slotEnd)
                ? FormatLabel(m_labelFormat, static_cast<int>(i - slotStart))
                : std::wstring();
            if (!item.label.empty()) m_drawnDigitSlots.push_back(i);
            item.labelW = item.label.empty() ? 0.0f : (MeasureTextWidth(item.label, labelFont) + 4.0f);
            item.wordW = MeasureTextWidth(item.word, m_fontSize);
            item.commentW = item.comment.empty()
                ? 0.0f
                : (MeasureTextWidth(item.comment, commentFont) + 6.0f);
            const float rawItemW = item.labelW + item.wordW + item.commentW + 10.0f;
            item.itemW = (std::min)(rawItemW, maxAllowed);
            if (item.itemW > m_maxItemW) {
                m_maxItemW = item.itemW;
            }
            sumHorizontalW += item.itemW;
            m_preparedItems.push_back(std::move(item));
        }

        float dipW = padF * 2.0f;
        float dipH = padF * 2.0f;
        if (hasPinyin) {
            dipH += pinyinH;
        }
        if (!m_candidates.empty()) {
            if (m_vertical) {
                dipH += static_cast<float>(m_candidates.size()) * candH;
            } else if (m_multiRow && m_candidates.size() > static_cast<size_t>(kPerRow)) {
                const size_t rows = (m_candidates.size() + kPerRow - 1) / kPerRow;
                dipH += static_cast<float>(rows) * candH;
            } else {
                dipH += candH;
            }
            if ((m_vertical || m_multiRow) && m_pageTotalW > 0.0f) {
                dipH += pinyinH;
            }
        }

        const size_t widthCount = m_multiRow
            ? (m_candidates.size() < static_cast<size_t>(kPerRow)
                   ? m_candidates.size() : static_cast<size_t>(kPerRow))
            : m_candidates.size();

        float contentWidth = 0.0f;
        if (m_vertical) {
            contentWidth = (std::max)({ m_maxItemW, m_pageTotalW, 96.0f * fontScale });
        } else if (m_multiRow && widthCount > 0) {
            contentWidth = static_cast<float>(widthCount) *
                               (m_maxItemW + static_cast<float>(m_spacing)) -
                           static_cast<float>(m_spacing);
            if (m_pageTotalW > 0.0f) {
                contentWidth = (std::max)(contentWidth, m_pageTotalW);
            }
        } else if (!m_candidates.empty()) {
            contentWidth = sumHorizontalW +
                           static_cast<float>(m_candidates.size() - 1) *
                               static_cast<float>(m_spacing);
            if (m_pageTotalW > 0.0f) {
                contentWidth += 8.0f + m_pageTotalW;
            }
        }
        contentWidth = (std::max)(contentWidth, m_pinyinW);
        dipW += contentWidth > 0.0f ? contentWidth : 60.0f;
        const float maxWinDip = 800.0f * fontScale;
        if (dipW > maxWinDip) {
            dipW = maxWinDip;
        }
        m_calcDipW = dipW;
        m_calcDipH = dipH;
        m_layoutDirty = false;
        m_preparedWithRenderer = hasRenderer;
    }

    PageIndicatorLayout GetPageIndicatorLayout() const
    {
        EnsureLayoutPrepared();
        PageIndicatorLayout out;
        if (m_pageTotalW <= 0.0f) {
            return out;
        }
        const float fontScale = m_fontSize / 16.0f;
        const float padF = static_cast<float>(m_padding);
        const float pinyinH = 18.0f * fontScale;
        const float candH = 24.0f * fontScale;
        out.midText = m_pageMidText;
        out.totalW = m_pageTotalW;
        out.visible = true;

        const float rightX = static_cast<float>(Width()) - padF;
        const float leftX = rightX - out.totalW;
        const bool bottomPageRow = m_vertical || m_multiRow;
        const float rowH = bottomPageRow ? pinyinH : candH;
        const float topY = bottomPageRow
            ? (static_cast<float>(Height()) - padF - rowH)
            : (padF + (HasPinyinRow() ? pinyinH : 0.0f));
        const float botY = topY + rowH;

        out.prevRc = D2D1::RectF(leftX, topY, leftX + m_pageArrowW, botY);
        out.midRc = D2D1::RectF(leftX + m_pageArrowW, topY, leftX + m_pageArrowW + m_pageMidW, botY);
        out.nextRc = D2D1::RectF(leftX + m_pageArrowW + m_pageMidW, topY, rightX, botY);
        return out;
    }

    /// 返回页码按钮命中：-1=上一页 ‹，+1=下一页 ›，0=未命中页码区
    int HitPageButton(int x, int y) const
    {
        const PageIndicatorLayout pg = GetPageIndicatorLayout();
        if (!pg.visible) {
            return 0;
        }
        const float fx = static_cast<float>(x);
        const float fy = static_cast<float>(y);
        auto inRect = [fx, fy](const D2D1_RECT_F& rc) {
            return fx >= rc.left && fx < rc.right && fy >= rc.top && fy < rc.bottom;
        };
        if (inRect(pg.prevRc)) {
            return -1;
        }
        if (inRect(pg.nextRc)) {
            return 1;
        }
        return 0;
    }

    void CalculateSizeDip(float& dipW, float& dipH)
    {
        EnsureLayoutPrepared();
        dipW = m_calcDipW;
        dipH = m_calcDipH;
    }

    void CalculateSize(int& width, int& height)
    {
        const float scale = DpiScale();
        float dipW = 0.0f;
        float dipH = 0.0f;
        CalculateSizeDip(dipW, dipH);
        width = static_cast<int>(dipW * scale + 0.5f);
        height = static_cast<int>(dipH * scale + 0.5f);
    }

    // ── 命中（DIP 逻辑坐标，与 Draw / CalculateSize 共用同一布局快照）──
    bool ItemRectDip(size_t index, RECT& outRc) const
    {
        EnsureLayoutPrepared();
        if (index >= m_preparedItems.size()) return false;
        const float fontScale = m_fontSize / 16.0f;
        const float padF = static_cast<float>(m_padding);
        const float y0 = padF + (HasPinyinRow() ? 18.0f * fontScale : 0.0f);
        const float candH = 24.0f * fontScale;
        float x = padF, y = y0, w = m_maxItemW;
        if (m_vertical) {
            y = y0 + static_cast<float>(index) * candH;
            w = (std::max)(m_maxItemW, static_cast<float>(Width()) - padF * 2.0f);
        } else if (m_multiRow) {
            x = padF + static_cast<float>(index % kPerRow) * (m_maxItemW + static_cast<float>(m_spacing));
            y = y0 + static_cast<float>(index / kPerRow) * candH;
        } else {
            for (size_t i = 0; i <= index; ++i) {
                w = m_preparedItems[i].itemW;
                if (i < index) x += w + static_cast<float>(m_spacing);
            }
        }
        outRc = { static_cast<LONG>(x), static_cast<LONG>(y),
                  static_cast<LONG>(x + w + 0.5f), static_cast<LONG>(y + candH + 0.5f) };
        return true;
    }

    int CandidateAt(int x, int y) const
    {
        EnsureLayoutPrepared();
        if (m_preparedItems.empty()) {
            return -1;
        }
        if (HitPageButton(x, y) != 0) {
            return -1;
        }
        const float fontScale = m_fontSize / 16.0f;
        const float padF = static_cast<float>(m_padding);
        const float pinyinH = 18.0f * fontScale;
        const float candH = 24.0f * fontScale;
        const bool hasPinyin = HasPinyinRow();

        if (m_vertical) {
            const float fx = static_cast<float>(x);
            const float fy = static_cast<float>(y);
            if (fx < padF || fx >= static_cast<float>(Width()) - padF) {
                return -1;
            }
            const float y0 = padF + (hasPinyin ? pinyinH : 0.0f);
            if (fy < y0) {
                return -1;
            }
            const int row = static_cast<int>((fy - y0) / candH);
            return (row >= 0 && row < static_cast<int>(m_preparedItems.size())) ? row : -1;
        }
        if (m_multiRow) {
            const int row = static_cast<int>(
                (static_cast<float>(y) - padF - (hasPinyin ? pinyinH : 0.0f)) / candH);
            if (row < 0) {
                return -1;
            }
            const float colW = m_maxItemW + static_cast<float>(m_spacing);
            const int col = static_cast<int>(
                (static_cast<float>(x) - padF) / colW);
            if (col < 0 || col >= kPerRow) {
                return -1;
            }
            const int index = row * kPerRow + col;
            return (index >= 0 && index < static_cast<int>(m_preparedItems.size()))
                ? index : -1;
        }
        {
            const float y0 = padF + (hasPinyin ? pinyinH : 0.0f);
            if (static_cast<float>(y) < y0 || static_cast<float>(y) >= y0 + candH) {
                return -1;
            }
            float colX = padF;
            for (size_t i = 0; i < m_preparedItems.size(); ++i) {
                const float itemW = m_preparedItems[i].itemW;
                if (static_cast<float>(x) >= colX && static_cast<float>(x) < colX + itemW) {
                    return static_cast<int>(i);
                }
                colX += itemW + static_cast<float>(m_spacing);
            }
            return -1;
        }
    }

    // ── 绘制（DIP 逻辑坐标系，全走 LRU DrawCachedText 与布局快照）──
    void Draw(UIRenderer& r, const UITheme& /*t*/) override
    {
        EnsureLayoutPrepared();
        const float fontScale = m_fontSize / 16.0f;
        const float padF = static_cast<float>(m_padding);
        const float pinyinH = 18.0f * fontScale;
        const float candH = 24.0f * fontScale;
        const float labelFont = (std::max)(10.0f, m_fontSize - 2.0f);
        const float commentFont = (std::max)(10.0f, m_fontSize - 3.0f);

        const D2D1_RECT_F rc = D2D1::RectF(
            0.5f, 0.5f,
            static_cast<float>(Width()) - 0.5f,
            static_cast<float>(Height()) - 0.5f);

        r.FillRoundedRect(rc, m_corner, m_theme.bg);
        r.DrawRoundedRect(rc, m_corner, m_theme.border, 1.0f);

        float y = padF;
        const bool hasPinyin = HasPinyinRow();
        if (hasPinyin) {
            r.DrawCachedText(m_wPinyin,
                             D2D1::RectF(padF, y, static_cast<float>(Width()) - padF, y + pinyinH),
                             labelFont, m_theme.dim, false,
                             DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                             m_fontFace);
            if (m_cursorPos >= 0) {
                const size_t clamped =
                    (std::min)(static_cast<size_t>(m_cursorPos), m_wPinyin.size());
                float prefixW = 0.0f;
                if (clamped == m_wPinyin.size()) {
                    prefixW = m_pinyinRawW;
                } else if (clamped > 0) {
                    prefixW = MeasureTextWidth(m_wPinyin.substr(0, clamped), labelFont);
                }
                const float cx = padF + prefixW;
                r.DrawLine(cx, y + 2.0f, cx, y + pinyinH - 2.0f, m_theme.highlight_bg, 1.5f);
            }
            y += pinyinH;
        }

        float x = padF;
        const float fullRowW = (std::max)(m_maxItemW, static_cast<float>(Width()) - padF * 2.0f);
        for (size_t i = 0; i < m_preparedItems.size(); ++i) {
            if (m_vertical) {
                x = padF;
                y = padF + (hasPinyin ? pinyinH : 0.0f) +
                    static_cast<float>(i) * candH;
            } else if (m_multiRow) {
                const int row = static_cast<int>(i) / kPerRow;
                const int col = static_cast<int>(i) % kPerRow;
                x = padF + static_cast<float>(col) * (m_maxItemW + static_cast<float>(m_spacing));
                y = padF + (hasPinyin ? pinyinH : 0.0f) +
                    static_cast<float>(row) * candH;
            }
            const PreparedItem& item = m_preparedItems[i];
            const bool selected = (static_cast<int>(i) == m_selected);
            const float itemW = m_vertical
                ? fullRowW
                : (m_multiRow ? m_maxItemW : item.itemW);

            if (selected) {
                r.FillRoundedRect(
                    D2D1::RectF(x - 2.0f, y, x + itemW, y + candH),
                    m_hilite, m_theme.highlight_bg);
            } else if (static_cast<int>(i) == m_hoverIndex && m_hoverIndex >= 0) {
                r.FillRoundedRect(
                    D2D1::RectF(x - 2.0f, y, x + itemW, y + candH),
                    m_hilite, m_theme.mark);
            }

            if (!item.label.empty()) {
                r.DrawCachedText(item.label,
                                 D2D1::RectF(x + 2.0f, y, x + 2.0f + item.labelW, y + candH),
                                 labelFont,
                                 selected ? m_theme.highlight_label : m_theme.label,
                                 false, DWRITE_TEXT_ALIGNMENT_LEADING,
                                 DWRITE_PARAGRAPH_ALIGNMENT_CENTER, m_fontFace);
            }

            const float wordX = x + 2.0f + item.labelW;
            const float wordRight = item.comment.empty()
                ? (x + itemW)
                : (std::min)(wordX + item.wordW + 2.0f, x + itemW);
            r.DrawCachedText(item.word,
                             D2D1::RectF(wordX, y, wordRight, y + candH),
                             m_fontSize,
                             selected ? m_theme.highlight_text : m_theme.text,
                             false, DWRITE_TEXT_ALIGNMENT_LEADING,
                             DWRITE_PARAGRAPH_ALIGNMENT_CENTER, m_fontFace);

            if (!item.comment.empty() && wordRight + 4.0f < x + itemW) {
                r.DrawCachedText(item.comment,
                                 D2D1::RectF(wordRight + 4.0f, y, x + itemW, y + candH),
                                 commentFont,
                                 selected ? m_theme.highlight_label : m_theme.comment,
                                 false, DWRITE_TEXT_ALIGNMENT_LEADING,
                                 DWRITE_PARAGRAPH_ALIGNMENT_CENTER, m_fontFace);
            }
            if (!m_vertical && !m_multiRow) {
                x += itemW + static_cast<float>(m_spacing);
            }
        }

        // S2-6 翻页指示：总页数 > 1 时渲染 `‹ N/M ›`，支持点击翻页
        const PageIndicatorLayout pg = GetPageIndicatorLayout();
        if (pg.visible) {
            const bool canPrev = (m_page > 0);
            const bool canNext = (m_page + 1 < m_totalPages);
            const D2D1_COLOR_F prevColor = (m_pageHover == -1 && canPrev)
                ? m_theme.highlight_bg
                : (canPrev ? m_theme.label : m_theme.comment);
            const D2D1_COLOR_F nextColor = (m_pageHover == 1 && canNext)
                ? m_theme.highlight_bg
                : (canNext ? m_theme.label : m_theme.comment);
            r.DrawCachedText(L"‹", pg.prevRc, labelFont, prevColor, false,
                             DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                             m_fontFace);
            r.DrawCachedText(pg.midText, pg.midRc, labelFont, m_theme.dim, false,
                             DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                             m_fontFace);
            r.DrawCachedText(L"›", pg.nextRc, labelFont, nextColor, false,
                             DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                             m_fontFace);
        }
    }

    // ── 交互 ──
    void OnMouseMove(int x, int y) override
    {
        const int pgHit = HitPageButton(x, y);
        const int hit = (pgHit == 0) ? CandidateAt(x, y) : -1;
        if (hit != m_hoverIndex || pgHit != m_pageHover) {
            m_hoverIndex = hit;
            m_pageHover = pgHit;
            Invalidate();
        }
    }
    void OnMouseLeave() override
    {
        if (m_hoverIndex != -1 || m_pageHover != 0) {
            m_hoverIndex = -1;
            m_pageHover = 0;
            Invalidate();
        }
    }
    void OnClick(int x, int y) override
    {
        const int pgHit = HitPageButton(x, y);
        if (pgHit != 0) {
            if (m_pageCb) {
                // delta > 0 上一页（‹），< 0 下一页（›），与滚轮翻页及 server SendInput 约定一致
                m_pageCb(pgHit < 0 ? 120 : -120);
            }
            return;
        }
        if (m_clickCb) {
            const int index = CandidateAt(x, y);
            if (index >= 0) {
                m_clickCb(index);
            }
        }
    }
    /// V0.5.7 右键点击候选：命中候选 → 回调（TSF 层弹菜单）
    void OnRightClick(int x, int y) override
    {
        if (m_rightClickCb) {
            const int index = CandidateAt(x, y);
            if (index >= 0) {
                m_rightClickCb(index);
            }
        }
    }
    void OnMouseWheel(int delta) override
    {
        if (m_pageCb) {
            m_pageCb(delta);
        }
    }

private:
    float DpiScale() const
    {
        const HWND hwnd = (Window() != nullptr) ? Window()->Hwnd() : nullptr;
        const UINT dpi = GetDpiForWindow(hwnd);
        return dpi > 0 ? static_cast<float>(dpi) / 96.0f : 1.0f;
    }

    // 数据（渲染/命中/尺寸）
    std::string m_pinyin;
    std::vector<std::string> m_candidates;
    int m_selected = 0;
    int m_page = 0;
    int m_totalPages = 0;
    int m_cursorPos = -1;
    bool m_multiRow = false;
    bool m_vertical = false;
    bool m_inlinePreedit = true;
    int m_hoverIndex = -1;
    int m_pageHover = 0;
    std::wstring m_labelFormat = L"%d.";
    bool m_digitSlotsOverride = false;
    size_t m_digitSlotStart = 0;
    size_t m_digitSlotEnd = 0;
    // F3：服务端权威槽位区间（快照驱动，生产路径）。优先级低于手动 override。
    bool m_hasServerDigitSlots = false;
    size_t m_serverDigitSlotStart = 0;
    size_t m_serverDigitSlotEnd = 0;
    mutable std::vector<size_t> m_drawnDigitSlots;
    float m_corner = 4.0f;
    float m_hilite = 3.0f;
    int m_padding = 8;
    int m_spacing = 14;
    std::wstring m_fontFace = L"Microsoft YaHei";
    float m_fontSize = 16.0f;
    CandidateTheme m_theme;
    // 布局测量快照（与 m_layoutDirty 联动；不持有裸 IDWriteTextLayout*）
    mutable bool m_layoutDirty = true;
    mutable bool m_preparedWithRenderer = false;
    mutable std::wstring m_wPinyin;
    mutable float m_pinyinRawW = 0.0f;
    mutable float m_pinyinW = 0.0f;
    mutable std::vector<PreparedItem> m_preparedItems;
    mutable float m_maxItemW = 0.0f;
    mutable float m_pageArrowW = 0.0f;
    mutable float m_pageMidW = 0.0f;
    mutable std::wstring m_pageMidText;
    mutable float m_pageTotalW = 0.0f;
    mutable float m_calcDipW = 0.0f;
    mutable float m_calcDipH = 0.0f;

    ClickCallback m_clickCb;
    RightClickCallback m_rightClickCb;
    PageCallback m_pageCb;
    static constexpr int kPerRow = 5;
    /// 单列最大宽度（V0.3.6：146→240，长词组完整显示不截断；≈13 字）
    static constexpr int kMaxItemWidth = 240;
};

// ===========================================================================
// CCandidateWindow（薄封装）
// ===========================================================================
CCandidateWindow::CCandidateWindow()
    : m_panelOwner(std::make_unique<CandidatePanel>()),
      m_panel(m_panelOwner.get())
{
}

CCandidateWindow::~CCandidateWindow()
{
    DetachCandidateWindowUiaProvider(m_uiaProvider);
    ReleaseCandidateWindowUiaProvider(m_uiaProvider);
    m_uiaProvider = nullptr;
    m_window.Destroy();
}

bool CCandidateWindow::Initialize()
{
    if (m_window.Hwnd() != nullptr) {
        return true;
    }
    if (!m_window.Create(L"TaishenCandidateWindow", 200, 60, true, true, true)) {
        taishen::DebugLog("CandidateWindow: window create failed");
        return false;
    }
    if (m_uiaProvider == nullptr) {
        m_uiaProvider = CreateCandidateWindowUiaProvider(this);
    }
    m_window.SetGetObjectCallback([this](HWND hw, WPARAM wp, LPARAM lp) {
        return HandleCandidateUiaWmGetObject(m_uiaProvider, hw, wp, lp);
    });
    m_window.SetRoot(m_panel);
    // UIWindow now owns the root control tree. Keep only the non-owning pointer
    // for rendering updates; the unique_ptr stays empty after the transfer.
    m_panelOwner.release();
    ApplyRoundedRegion();
    taishen::DebugLog("CandidateWindow: Initialize OK hwnd=" +
                      std::to_string(reinterpret_cast<long long>(m_window.Hwnd())));
    return true;
}

void CCandidateWindow::PositionWindow(const RECT& caretRect)
{
    int width = 0;
    int height = 0;
    m_panel->CalculateSize(width, height);

    int x = caretRect.left;
    int y = caretRect.bottom + 4;

    // V0.4.3-P0A：边界 clamp 从主屏（SM_CXSCREEN）改为光标所在显示器工作区。
    // 修复：副屏输入时窗口被错误 clamp 回主屏；负坐标副屏无 clamp 能力。
    HMONITOR hMon = MonitorFromPoint({ x, y }, MONITOR_DEFAULTTONEAREST);
    MONITORINFO mi{};
    mi.cbSize = sizeof(mi);
    GetMonitorInfo(hMon, &mi);
    const RECT& wa = mi.rcWork;

    if (x + width > wa.right) {
        x = wa.right - width;
    }
    if (y + height > wa.bottom) {
        y = caretRect.top - height - 4;
        if (y < wa.top) {
            y = wa.top;
        }
    }
    if (x < wa.left) {
        x = wa.left;
    }
    SetWindowPos(m_window.Hwnd(), HWND_TOPMOST, x, y, width, height,
                 SWP_NOACTIVATE | SWP_SHOWWINDOW);
    ApplyRoundedRegion();
}

/// V0.3.6：窗口级圆角裁剪——圆角外区域不显示（悬浮卡片效果）。
/// 尺寸每次变化后重建 region；圆角 = config corner_radius × DPI。
void CCandidateWindow::ApplyRoundedRegion()
{
    const HWND hwnd = m_window.Hwnd();
    if (hwnd == nullptr) {
        return;
    }
    RECT rc{};
    GetClientRect(hwnd, &rc);
    const int w = rc.right - rc.left;
    const int h = rc.bottom - rc.top;
    if (w <= 0 || h <= 0) {
        return;
    }
    const UINT dpi = GetDpiForWindow(hwnd);
    const float scale = dpi > 0 ? static_cast<float>(dpi) / 96.0f : 1.0f;
    int rad = static_cast<int>(m_cornerRadius * scale);
    rad = (std::min)(rad, (std::min)(w, h) / 2);
    if (rad <= 0) {
        SetWindowRgn(hwnd, nullptr, TRUE);
        return;
    }
    HRGN rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, rad * 2, rad * 2);
    if (rgn != nullptr) {
        // 成功后系统接管 region 所有权，无需 DeleteObject
        SetWindowRgn(hwnd, rgn, TRUE);
    }
}

void CCandidateWindow::UpdateState(const std::string& pinyin,
                                   const std::vector<std::string>& candidates,
                                   const RECT& caretRect,
                                   int page,
                                   int totalPages)
{
    m_pinyin = pinyin;
    m_candidates = candidates;
    m_page = page;
    m_totalPages = totalPages;

    // 0.2.28 复选标点场景 pinyin 为空但候选非空（书名号/大括号候选窗）——
    // 判定只看候选是否为空；pinyin 为空但候选存在时仍须显示
    if (m_candidates.empty()) {
        taishen::DebugLog("CandidateWindow: UpdateState HIDE (pinyin=" +
                          std::to_string(m_pinyin.size()) + " cands=" +
                          std::to_string(m_candidates.size()) + ")");
        Hide();
        return;
    }

    if (m_window.Hwnd() == nullptr) {
        Initialize();
    }
    m_lastCaretRect = caretRect;
    m_hasCaretRect = true;
    m_panel->SetData(m_pinyin, m_candidates, m_selectedIndex, m_page, m_totalPages);
    PositionWindow(caretRect);
    m_visible = true;
    // 主动渲染（0.1.15 修复）：不依赖 WM_PAINT 消息循环时序
    m_window.Invalidate();
    UpdateWindow(m_window.Hwnd());
    NotifyCandidateUiaUpdated(m_uiaProvider);
}

void CCandidateWindow::Hide()
{
    if (!m_visible) {
        return;
    }
    m_visible = false;
    if (m_window.Hwnd() != nullptr) {
        ShowWindow(m_window.Hwnd(), SW_HIDE);
    }
}

void CCandidateWindow::SetSelectedIndex(int index)
{
    m_selectedIndex = index;
    m_panel->SetSelectedIndex(index);
    if (m_visible) {
        m_window.Invalidate();
        NotifyCandidateUiaSelectionChanged(m_uiaProvider);
    }
}

void CCandidateWindow::SetClickCallback(ClickCallback cb)
{
    m_clickCb = std::move(cb);
    m_panel->SetClickCallback(m_clickCb);
}

void CCandidateWindow::SetRightClickCallback(RightClickCallback cb)
{
    m_rightClickCb = std::move(cb);
    m_panel->SetRightClickCallback(m_rightClickCb);
}

void CCandidateWindow::SetPageCallback(PageCallback cb)
{
    m_pageCb = std::move(cb);
    m_panel->SetPageCallback(m_pageCb);
}

void CCandidateWindow::RefreshVisibleLayout()
{
    if (m_visible) {
        if (m_hasCaretRect) PositionWindow(m_lastCaretRect);
        m_window.Invalidate();
    }
}

void CCandidateWindow::SetLabelFormat(const std::wstring& fmt)
{
    if (fmt != m_labelFormat) {
        m_labelFormat = fmt;
        m_panel->SetLabelFormat(fmt);
        RefreshVisibleLayout();
    }
}

void CCandidateWindow::SetDigitSlots(size_t start, size_t end)
{
    m_panel->SetDigitSlots(start, end);
    RefreshVisibleLayout();
}

void CCandidateWindow::ClearDigitSlotsOverride()
{
    m_panel->ClearDigitSlots();
    RefreshVisibleLayout();
}

void CCandidateWindow::SetServerDigitSlots(size_t start, size_t end)
{
    m_panel->SetServerDigitSlots(start, end);
    RefreshVisibleLayout();
}

void CCandidateWindow::ClearServerDigitSlots()
{
    m_panel->ClearServerDigitSlots();
    RefreshVisibleLayout();
}

std::vector<size_t> CCandidateWindow::DrawnDigitSlotsForTest() const
{
    return m_panel->DrawnDigitSlots();
}

void CCandidateWindow::SetLayout(float cornerRadius, float hiliteRadius,
                                 int padding, int spacing)
{
    m_cornerRadius = cornerRadius;
    m_hiliteRadius = hiliteRadius;
    m_padding = padding;
    m_spacing = spacing;
    m_panel->SetLayout(cornerRadius, hiliteRadius, padding, spacing);
    RefreshVisibleLayout();
}

void CCandidateWindow::SetTheme(const CandidateTheme& theme)
{
    m_theme = theme;
    m_followSystemTheme = false; // 显式设置主题 → 不再跟随系统（V0.2.20）
    m_panel->SetTheme(theme);
    m_window.Invalidate();
}

void CCandidateWindow::SetMultiRow(bool enabled)
{
    if (m_multiRow != enabled) {
        m_multiRow = enabled;
        m_panel->SetMultiRow(enabled);
        RefreshVisibleLayout();
    }
}

void CCandidateWindow::SetVerticalLayout(bool enabled)
{
    if (m_vertical != enabled) {
        m_vertical = enabled;
        m_panel->SetVerticalLayout(enabled);
        RefreshVisibleLayout();
    }
}

void CCandidateWindow::PrepareLayoutForTest(const std::string& pinyin,
                                            const std::vector<std::string>& candidates,
                                            int page,
                                            int totalPages,
                                            int& outWidthDip,
                                            int& outHeightDip)
{
    m_pinyin = pinyin;
    m_candidates = candidates;
    m_page = page;
    m_totalPages = totalPages;
    m_panel->SetData(m_pinyin, m_candidates, m_selectedIndex, m_page, m_totalPages);
    float dipW = 0.0f;
    float dipH = 0.0f;
    m_panel->CalculateSizeDip(dipW, dipH);
    outWidthDip = static_cast<int>(dipW + 0.5f);
    outHeightDip = static_cast<int>(dipH + 0.5f);
    m_panel->SetRect({ 0, 0, outWidthDip, outHeightDip });
}

int CCandidateWindow::HitTestCandidateForTest(int xDip, int yDip) const
{
    return m_panel->CandidateAt(xDip, yDip);
}

int CCandidateWindow::HitTestPageButtonForTest(int xDip, int yDip) const
{
    return m_panel->HitPageButton(xDip, yDip);
}

HRESULT CCandidateWindow::GetUiaProviderForTest(IRawElementProviderSimple** ppOut)
{
    if (m_uiaProvider == nullptr) {
        m_uiaProvider = CreateCandidateWindowUiaProvider(this);
    }
    return QueryCandidateWindowUiaSimple(m_uiaProvider, ppOut);
}

UIRenderer::TextLayoutCacheStats CCandidateWindow::LayoutCacheStatsForTest() const
{
    return m_window.Renderer().LayoutCacheStats();
}

void CCandidateWindow::ResetLayoutCacheStatsForTest()
{
    m_window.Renderer().ResetLayoutCacheStats();
}

void CCandidateWindow::SetLayoutCacheCapacityForTest(size_t capacity)
{
    m_window.Renderer().SetLayoutCacheCapacity(capacity);
}

void CCandidateWindow::ReleaseRendererResourcesForTest()
{
    m_window.Renderer().ReleaseDeviceResources();
}

std::wstring CCandidateWindow::UiaPinyin() const { return Utf8ToWide(m_pinyin); }

std::wstring CCandidateWindow::UiaCandidateText(size_t index) const
{
    return index < m_candidates.size() ? Utf8ToWide(m_candidates[index]) : std::wstring();
}

RECT CCandidateWindow::UiaItemScreenRect(size_t index) const
{
    RECT dip{};
    if (!m_panel->ItemRectDip(index, dip)) return {};
    const float scale = m_window.Hwnd() != nullptr ? m_window.DpiScale() : 1.0f;
    RECT rc{ static_cast<LONG>(dip.left * scale), static_cast<LONG>(dip.top * scale),
             static_cast<LONG>(dip.right * scale), static_cast<LONG>(dip.bottom * scale) };
    if (m_window.Hwnd() != nullptr && IsWindow(m_window.Hwnd())) {
        MapWindowPoints(m_window.Hwnd(), nullptr, reinterpret_cast<POINT*>(&rc), 2);
    }
    return rc;
}

int CCandidateWindow::UiaHitTestScreenPoint(int xScreen, int yScreen) const
{
    POINT pt{ xScreen, yScreen };
    if (m_window.Hwnd() != nullptr && IsWindow(m_window.Hwnd())) {
        ScreenToClient(m_window.Hwnd(), &pt);
        const float scale = m_window.DpiScale();
        pt.x = static_cast<LONG>(static_cast<float>(pt.x) / scale);
        pt.y = static_cast<LONG>(static_cast<float>(pt.y) / scale);
    }
    return m_panel->CandidateAt(pt.x, pt.y);
}

void CCandidateWindow::UiaSelectCandidate(int index)
{
    if (m_clickCb && index >= 0 && static_cast<size_t>(index) < m_candidates.size()) {
        m_clickCb(index);
    }
}

void CCandidateWindow::SetFont(const std::wstring& face, float size)
{
    if (!face.empty()) m_fontFace = face;
    if (size >= 12.0f && size <= 32.0f) m_fontSize = size;
    m_panel->SetFont(m_fontFace, m_fontSize);
    RefreshVisibleLayout();
}

void CCandidateWindow::OnSystemThemeChanged()
{
    if (!m_followSystemTheme) {
        return; // 用户显式配置主题 → 不跟随
    }
    // 跟随模式：按系统模式取默认主题（V0.2.20）
    const int mode = GetSystemAppTheme();
    SetTheme(mode == 1 ? LightTheme() : CandidateTheme::Default());
    m_followSystemTheme = true; // SetTheme 内部会置 false，这里恢复跟随语义
}

void CCandidateWindow::SetFollowSystemTheme(bool follow)
{
    m_followSystemTheme = follow;
}

void CCandidateWindow::SetInlinePreedit(bool enable)
{
    if (m_inlinePreedit != enable) {
        m_inlinePreedit = enable;
        m_panel->SetInlinePreedit(enable);
        RefreshVisibleLayout();
    }
}

void CCandidateWindow::SetCursorPos(int pos)
{
    if (m_cursorPos != pos) {
        m_cursorPos = pos;
        m_panel->SetCursorPos(pos);
        RefreshVisibleLayout();
    }
}

} // namespace taishen

