/// 自绘候选窗右键菜单 — 实现
///
/// 基于 UIWindow（WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE + ZBID_UIACCESS），
/// 通过 Direct2D / DirectWrite 复刻候选窗卡片外观与胶囊高亮，点击全程不激活服务端进程。

#include "candidate_context_menu.h"

#include <algorithm>
#include <cmath>

#include "debug_log.h"
#include "ui_render.h"

namespace taishen {

namespace {

D2D1_COLOR_F BlendColor(const D2D1_COLOR_F& a, const D2D1_COLOR_F& b, float t)
{
    const float k = (std::max)(0.0f, (std::min)(1.0f, t));
    return D2D1::ColorF(
        a.r + (b.r - a.r) * k,
        a.g + (b.g - a.g) * k,
        a.b + (b.b - a.b) * k,
        a.a + (b.a - a.a) * k);
}

void DrawMenuIcon(UIRenderer& r,
                  CandidateMenuIcon icon,
                  const D2D1_RECT_F& box,
                  D2D1_COLOR_F color,
                  float scale)
{
    if (icon == CandidateMenuIcon::None) {
        return;
    }
    const float cx = (box.left + box.right) * 0.5f;
    const float cy = (box.top + box.bottom) * 0.5f;
    const float half = 4.6f * scale;
    const float stroke = (std::max)(1.2f, 1.35f * scale);

    switch (icon) {
    case CandidateMenuIcon::Pin: {
        // 顶部横线 + 向上箭头（置顶）
        const float topY = cy - half;
        const float arrowTop = topY + 2.6f * scale;
        const float botY = cy + half;
        const float wing = 3.2f * scale;
        r.DrawLine(cx - half, topY, cx + half, topY, color, stroke);
        r.DrawLine(cx, arrowTop, cx, botY, color, stroke);
        r.DrawLine(cx - wing, arrowTop + wing, cx, arrowTop, color, stroke);
        r.DrawLine(cx + wing, arrowTop + wing, cx, arrowTop, color, stroke);
        break;
    }
    case CandidateMenuIcon::Unpin: {
        // 置顶标 + 对角斜线（取消置顶）
        const float topY = cy - half;
        const float arrowTop = topY + 2.6f * scale;
        const float botY = cy + half;
        const float wing = 2.8f * scale;
        r.DrawLine(cx - half, topY, cx + half, topY, color, stroke);
        r.DrawLine(cx, arrowTop, cx, botY, color, stroke);
        r.DrawLine(cx - wing, arrowTop + wing, cx, arrowTop, color, stroke);
        r.DrawLine(cx + wing, arrowTop + wing, cx, arrowTop, color, stroke);
        r.DrawLine(cx - half, botY, cx + half, topY, color, stroke);
        break;
    }
    case CandidateMenuIcon::Demote: {
        // 向下箭头 + 底部横线（降权）
        const float topY = cy - half;
        const float botY = cy + half;
        const float arrowBot = botY - 2.6f * scale;
        const float wing = 3.2f * scale;
        r.DrawLine(cx, topY, cx, arrowBot, color, stroke);
        r.DrawLine(cx - wing, arrowBot - wing, cx, arrowBot, color, stroke);
        r.DrawLine(cx + wing, arrowBot - wing, cx, arrowBot, color, stroke);
        r.DrawLine(cx - half, botY, cx + half, botY, color, stroke);
        break;
    }
    case CandidateMenuIcon::Restore: {
        // 向上恢复箭头
        const float topY = cy - half;
        const float botY = cy + half;
        const float wing = 3.4f * scale;
        r.DrawLine(cx, topY, cx, botY, color, stroke);
        r.DrawLine(cx - wing, topY + wing, cx, topY, color, stroke);
        r.DrawLine(cx + wing, topY + wing, cx, topY, color, stroke);
        break;
    }
    case CandidateMenuIcon::Delete: {
        // 简洁叉号（删除）
        const float d = 3.6f * scale;
        r.DrawLine(cx - d, cy - d, cx + d, cy + d, color, stroke);
        r.DrawLine(cx + d, cy - d, cx - d, cy + d, color, stroke);
        break;
    }
    case CandidateMenuIcon::Check: {
        // 勾选标 ✓（菜单开关项开启态）
        const float checkStroke = (std::max)(1.5f, 1.65f * scale);
        r.DrawLine(cx - 4.2f * scale, cy + 0.2f * scale,
                   cx - 1.2f * scale, cy + 3.2f * scale, color, checkStroke);
        r.DrawLine(cx - 1.2f * scale, cy + 3.2f * scale,
                   cx + 4.4f * scale, cy - 3.2f * scale, color, checkStroke);
        break;
    }
    case CandidateMenuIcon::ModeSwitch: {
        // 中英切换双向箭头 ⇄
        const float y1 = cy - 2.4f * scale;
        const float y2 = cy + 2.4f * scale;
        const float wing = 2.2f * scale;
        r.DrawLine(cx - half, y1, cx + half, y1, color, stroke);
        r.DrawLine(cx + half - wing, y1 - wing, cx + half, y1, color, stroke);
        r.DrawLine(cx + half - wing, y1 + wing, cx + half, y1, color, stroke);
        r.DrawLine(cx - half, y2, cx + half, y2, color, stroke);
        r.DrawLine(cx - half + wing, y2 - wing, cx - half, y2, color, stroke);
        r.DrawLine(cx - half + wing, y2 + wing, cx - half, y2, color, stroke);
        break;
    }
    case CandidateMenuIcon::Settings: {
        // 简洁双滑块图标（属性设置）
        const float y1 = cy - 2.6f * scale;
        const float y2 = cy + 2.6f * scale;
        const float knob = 2.0f * scale;
        r.DrawLine(cx - half, y1, cx + half, y1, color, stroke);
        r.FillRoundedRect(
            D2D1::RectF(cx - 2.8f * scale - knob * 0.6f, y1 - knob,
                        cx - 2.8f * scale + knob * 0.6f, y1 + knob),
            knob * 0.6f, color);
        r.DrawLine(cx - half, y2, cx + half, y2, color, stroke);
        r.FillRoundedRect(
            D2D1::RectF(cx + 2.2f * scale - knob * 0.6f, y2 - knob,
                        cx + 2.2f * scale + knob * 0.6f, y2 + knob),
            knob * 0.6f, color);
        break;
    }
    default:
        break;
    }
}

} // namespace

// ===========================================================================
// 菜单内容面板（D2D 自绘 + 命中 + 交互）
// ===========================================================================
class CCandidateContextMenu::ContextMenuPanel : public UIControl
{
public:
    ContextMenuPanel()
    {
        SetRect({ 0, 0, 160, 100 });
    }

    void SetTheme(const CandidateTheme& t)
    {
        m_theme = t;
        Invalidate();
    }

    void SetFont(const std::wstring& face, float size)
    {
        if (m_fontFace != face || m_fontSize != size) {
            m_fontFace = face;
            m_fontSize = size;
            m_layoutDirty = true;
            Invalidate();
        }
    }

    void SetRadii(float corner, float hilite)
    {
        m_corner = corner;
        m_hilite = hilite;
        Invalidate();
    }

    void SetItems(const std::vector<CandidateMenuItem>& items,
                  ActionCallback onAction,
                  std::function<void()> onBeforeAction)
    {
        m_items = items;
        m_actionCb = std::move(onAction);
        m_onBeforeAction = std::move(onBeforeAction);
        m_hoverIndex = -1;
        m_pressedIndex = -1;
        m_layoutDirty = true;
        Invalidate();
    }

    void ResetInteraction()
    {
        m_hoverIndex = -1;
        m_pressedIndex = -1;
        m_actionCb = nullptr;
    }

    void CalculateSizeDip(float& outW, float& outH) const
    {
        EnsureLayoutPrepared();
        outW = m_calcDipW;
        outH = m_calcDipH;
    }

    int ItemAt(int xDip, int yDip) const
    {
        EnsureLayoutPrepared();
        const float fx = static_cast<float>(xDip);
        const float fy = static_cast<float>(yDip);
        const float w = (Width() > 0) ? static_cast<float>(Width()) : m_calcDipW;
        if (fx < m_padX || fx >= w - m_padX) {
            return -1;
        }
        for (size_t i = 0; i < m_rows.size(); ++i) {
            const RowMetrics& row = m_rows[i];
            if (m_items[i].separator || !m_items[i].enabled) {
                continue;
            }
            if (fy >= row.top && fy < row.bottom) {
                return static_cast<int>(i);
            }
        }
        return -1;
    }

    uint32_t CommandAt(int xDip, int yDip) const
    {
        const int idx = ItemAt(xDip, yDip);
        if (idx < 0 || static_cast<size_t>(idx) >= m_items.size()) {
            return 0;
        }
        return m_items[static_cast<size_t>(idx)].id;
    }

    void Draw(UIRenderer& r, const UITheme& /*t*/) override
    {
        EnsureLayoutPrepared();
        const float w = static_cast<float>(Width());
        const float h = static_cast<float>(Height());
        const float scale = MenuScale();
        const float menuFont = MenuFontSize();
        const float hintFont = HintFontSize();

        const D2D1_RECT_F cardRc = D2D1::RectF(0.5f, 0.5f, w - 0.5f, h - 0.5f);
        r.FillRoundedRect(cardRc, m_corner, m_theme.bg);
        r.DrawRoundedRect(cardRc, m_corner, m_theme.border, 1.0f);

        const float pillRad = (std::min)(m_hilite, m_itemH * 0.45f);
        const float innerPadX = 10.0f * scale;
        const float iconBoxW = 14.0f * scale;
        const float iconGap = 8.0f * scale;

        for (size_t i = 0; i < m_items.size() && i < m_rows.size(); ++i) {
            const CandidateMenuItem& item = m_items[i];
            const RowMetrics& row = m_rows[i];

            if (item.separator) {
                const float sepY = std::floor((row.top + row.bottom) * 0.5f) + 0.5f;
                const float sepInset = m_padX + innerPadX * 0.5f;
                r.DrawLine(sepInset, sepY, w - sepInset, sepY, m_theme.border, 1.0f);
                continue;
            }

            const bool hovered = (static_cast<int>(i) == m_hoverIndex) && item.enabled;
            const bool pressed = hovered && (static_cast<int>(i) == m_pressedIndex);
            const D2D1_RECT_F itemRc = D2D1::RectF(m_padX, row.top, w - m_padX, row.bottom);

            if (hovered) {
                const D2D1_COLOR_F pillColor = pressed
                    ? BlendColor(m_theme.highlight_bg, m_theme.bg, 0.16f)
                    : m_theme.highlight_bg;
                r.FillRoundedRect(itemRc, pillRad, pillColor);
            }

            float textLeft = itemRc.left + innerPadX;
            if (m_hasAnyIcon) {
                const D2D1_RECT_F iconRc = D2D1::RectF(
                    textLeft, row.top, textLeft + iconBoxW, row.bottom);
                const D2D1_COLOR_F iconColor = !item.enabled
                    ? m_theme.dim
                    : (hovered ? m_theme.highlight_text
                               : (item.icon == CandidateMenuIcon::Check
                                      ? m_theme.highlight_bg
                                      : m_theme.label));
                DrawMenuIcon(r, item.icon, iconRc, iconColor, scale);
                textLeft += iconBoxW + iconGap;
            }

            const float textRight = itemRc.right - innerPadX;
            float labelRight = textRight;
            if (!item.hint.empty() && row.hintW > 0.0f) {
                const float hintLeft = (std::max)(textLeft + 16.0f * scale, textRight - row.hintW - 2.0f);
                labelRight = (std::max)(textLeft, hintLeft - 10.0f * scale);
                D2D1_COLOR_F hintColor = m_theme.dim;
                if (hovered) {
                    hintColor = BlendColor(m_theme.highlight_label, m_theme.highlight_bg, 0.2f);
                }
                r.DrawCachedText(item.hint,
                                 D2D1::RectF(hintLeft, row.top, textRight, row.bottom),
                                 hintFont, hintColor, false,
                                 DWRITE_TEXT_ALIGNMENT_TRAILING,
                                 DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                                 m_fontFace);
            }

            const D2D1_COLOR_F labelColor = !item.enabled
                ? m_theme.dim
                : (hovered ? m_theme.highlight_text : m_theme.text);
            r.DrawCachedText(item.label,
                             D2D1::RectF(textLeft, row.top, labelRight, row.bottom),
                             menuFont, labelColor, false,
                             DWRITE_TEXT_ALIGNMENT_LEADING,
                             DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                             m_fontFace);
        }
    }

    // ── 交互 ──
    void OnMouseMove(int x, int y) override
    {
        const int hit = ItemAt(x, y);
        if (hit != m_hoverIndex) {
            m_hoverIndex = hit;
            Invalidate();
        }
    }

    void OnMouseLeave() override
    {
        if (m_hoverIndex != -1 || m_pressedIndex != -1) {
            m_hoverIndex = -1;
            m_pressedIndex = -1;
            Invalidate();
        }
    }

    void OnMouseDown(int x, int y, bool left) override
    {
        if (!left) {
            return;
        }
        const int hit = ItemAt(x, y);
        m_hoverIndex = hit;
        m_pressedIndex = hit;
        Invalidate();
    }

    void OnMouseUp(int x, int y, bool left) override
    {
        if (!left) {
            return;
        }
        const int pressed = m_pressedIndex;
        m_pressedIndex = -1;
        m_hoverIndex = ItemAt(x, y);
        Invalidate();

        if (pressed >= 0 && pressed == m_hoverIndex &&
            static_cast<size_t>(pressed) < m_items.size()) {
            const CandidateMenuItem& item = m_items[static_cast<size_t>(pressed)];
            if (!item.separator && item.enabled && item.id != 0) {
                const uint32_t cmdId = item.id;
                ActionCallback cb = m_actionCb;
                if (m_onBeforeAction) {
                    m_onBeforeAction();
                }
                if (cb) {
                    cb(cmdId);
                }
            }
        }
    }

private:
    struct RowMetrics {
        float top = 0.0f;
        float bottom = 0.0f;
        float labelW = 0.0f;
        float hintW = 0.0f;
    };

    float MenuFontSize() const
    {
        return (std::max)(12.0f, (std::min)(20.0f, m_fontSize - 2.0f));
    }

    float HintFontSize() const
    {
        return (std::max)(10.0f, MenuFontSize() - 2.0f);
    }

    float MenuScale() const
    {
        return MenuFontSize() / 14.0f;
    }

    float MeasureTextWidth(const std::wstring& text, float fontSize) const
    {
        if (text.empty()) {
            return 0.0f;
        }
        if (Window() != nullptr) {
            return Window()->Renderer().MeasureText(text, fontSize, false, m_fontFace).width;
        }
        return static_cast<float>(text.size()) * fontSize * 0.9f;
    }

    void EnsureLayoutPrepared() const
    {
        const bool hasRenderer = (Window() != nullptr);
        if (!m_layoutDirty && m_preparedWithRenderer == hasRenderer) {
            return;
        }

        const float scale = MenuScale();
        const float menuFont = MenuFontSize();
        const float hintFont = HintFontSize();
        m_padX = 6.0f * scale;
        m_padY = 6.0f * scale;
        m_itemH = 30.0f * scale;
        const float itemGap = 2.0f * scale;
        const float sepH = 9.0f * scale;
        const float innerPadX = 10.0f * scale;
        const float iconBoxW = 14.0f * scale;
        const float iconGap = 8.0f * scale;
        const float hintGap = 16.0f * scale;

        m_hasAnyIcon = false;
        for (const auto& it : m_items) {
            if (!it.separator && it.icon != CandidateMenuIcon::None) {
                m_hasAnyIcon = true;
                break;
            }
        }

        m_rows.clear();
        m_rows.reserve(m_items.size());

        float y = m_padY;
        float maxContentW = 0.0f;
        for (size_t i = 0; i < m_items.size(); ++i) {
            const CandidateMenuItem& it = m_items[i];
            RowMetrics row;
            if (it.separator) {
                row.top = y;
                row.bottom = y + sepH;
                y = row.bottom;
            } else {
                if (i > 0 && !m_items[i - 1].separator) {
                    y += itemGap;
                }
                row.top = y;
                row.bottom = y + m_itemH;
                row.labelW = MeasureTextWidth(it.label, menuFont);
                row.hintW = it.hint.empty() ? 0.0f : MeasureTextWidth(it.hint, hintFont);
                float lineW = innerPadX * 2.0f + row.labelW;
                if (m_hasAnyIcon) {
                    lineW += iconBoxW + iconGap;
                }
                if (row.hintW > 0.0f) {
                    lineW += hintGap + row.hintW;
                }
                if (lineW > maxContentW) {
                    maxContentW = lineW;
                }
                y = row.bottom;
            }
            m_rows.push_back(row);
        }

        const float minW = 152.0f * scale;
        const float maxW = 320.0f * scale;
        m_calcDipW = (std::max)(minW, (std::min)(maxW, m_padX * 2.0f + maxContentW + 2.0f));
        m_calcDipH = y + m_padY;
        m_layoutDirty = false;
        m_preparedWithRenderer = hasRenderer;
    }

    CandidateTheme m_theme;
    std::wstring m_fontFace = L"Microsoft YaHei";
    float m_fontSize = 16.0f;
    float m_corner = 8.0f;
    float m_hilite = 6.0f;

    std::vector<CandidateMenuItem> m_items;
    ActionCallback m_actionCb;
    std::function<void()> m_onBeforeAction;

    int m_hoverIndex = -1;
    int m_pressedIndex = -1;

    mutable bool m_layoutDirty = true;
    mutable bool m_preparedWithRenderer = false;
    mutable bool m_hasAnyIcon = false;
    mutable float m_padX = 6.0f;
    mutable float m_padY = 6.0f;
    mutable float m_itemH = 30.0f;
    mutable float m_calcDipW = 160.0f;
    mutable float m_calcDipH = 100.0f;
    mutable std::vector<RowMetrics> m_rows;
};

// ===========================================================================
// CCandidateContextMenu（薄封装）
// ===========================================================================
CCandidateContextMenu::CCandidateContextMenu()
    : m_panelOwner(std::make_unique<ContextMenuPanel>()),
      m_panel(m_panelOwner.get())
{
}

CCandidateContextMenu::~CCandidateContextMenu()
{
    Hide();
    m_window.Destroy();
}

bool CCandidateContextMenu::Initialize()
{
    if (m_window.Hwnd() != nullptr) {
        return true;
    }
    if (!m_window.Create(L"TaishenCandidateContextMenu", 160, 100, true, true, true)) {
        taishen::DebugLog("CandidateContextMenu: window create failed");
        return false;
    }
    UITheme wt = m_window.Theme();
    wt.bg = m_theme.bg;
    m_window.SetTheme(wt);
    m_window.SetRoot(m_panel);
    m_panelOwner.release();
    ApplyRoundedRegion();
    return true;
}

void CCandidateContextMenu::SetTheme(const CandidateTheme& theme)
{
    m_theme = theme;
    m_panel->SetTheme(theme);
    UITheme wt = m_window.Theme();
    wt.bg = theme.bg;
    m_window.SetTheme(wt);
    if (m_visible) {
        m_window.Invalidate();
    }
}

void CCandidateContextMenu::SetFont(const std::wstring& face, float size)
{
    if (!face.empty()) {
        m_fontFace = face;
    }
    if (size >= 12.0f && size <= 32.0f) {
        m_fontSize = size;
    }
    m_panel->SetFont(m_fontFace, m_fontSize);
    if (m_visible) {
        m_window.Invalidate();
    }
}

void CCandidateContextMenu::SetRadii(float cornerRadius, float hiliteRadius)
{
    m_cornerRadius = cornerRadius;
    m_hiliteRadius = hiliteRadius;
    m_panel->SetRadii(cornerRadius, hiliteRadius);
    if (m_visible) {
        ApplyRoundedRegion();
        m_window.Invalidate();
    }
}

float CCandidateContextMenu::MonitorDpiScaleAt(POINT ptScreen) const
{
    HMONITOR hMon = MonitorFromPoint(ptScreen, MONITOR_DEFAULTTONEAREST);
    if (hMon != nullptr) {
        using GetDpiForMonitorFn = HRESULT(WINAPI*)(HMONITOR, int, UINT*, UINT*);
        const HMODULE hShcore = LoadLibraryW(L"shcore.dll");
        if (hShcore != nullptr) {
            const auto pGetDpiForMonitor = reinterpret_cast<GetDpiForMonitorFn>(
                GetProcAddress(hShcore, "GetDpiForMonitor"));
            UINT dpiX = 96;
            UINT dpiY = 96;
            const bool ok = (pGetDpiForMonitor != nullptr) &&
                            SUCCEEDED(pGetDpiForMonitor(hMon, 0 /* MDT_EFFECTIVE_DPI */, &dpiX, &dpiY));
            FreeLibrary(hShcore);
            if (ok && dpiX > 0) {
                return static_cast<float>(dpiX) / 96.0f;
            }
        }
    }
    if (m_window.Hwnd() != nullptr) {
        return m_window.DpiScale();
    }
    const UINT sysDpi = GetDpiForSystem();
    return sysDpi > 0 ? static_cast<float>(sysDpi) / 96.0f : 1.0f;
}

RECT CCandidateContextMenu::ComputePopupRect(POINT anchorScreenPt,
                                             int widthPx,
                                             int heightPx,
                                             const RECT& workArea)
{
    const int w = (std::max)(1, widthPx);
    const int h = (std::max)(1, heightPx);

    int x = anchorScreenPt.x;
    int y = anchorScreenPt.y;

    if (x + w > workArea.right) {
        x = anchorScreenPt.x - w;
    }
    if (x + w > workArea.right) {
        x = workArea.right - w;
    }
    if (x < workArea.left) {
        x = workArea.left;
    }

    if (y + h > workArea.bottom) {
        y = anchorScreenPt.y - h;
    }
    if (y + h > workArea.bottom) {
        y = workArea.bottom - h;
    }
    if (y < workArea.top) {
        y = workArea.top;
    }

    return RECT{ x, y, x + w, y + h };
}

bool CCandidateContextMenu::ShowAt(POINT anchorScreenPt,
                                   const std::vector<CandidateMenuItem>& items,
                                   ActionCallback onAction)
{
    if (items.empty()) {
        Hide();
        return false;
    }
    if (m_window.Hwnd() == nullptr && !Initialize()) {
        return false;
    }

    m_window.ClearPointerTracking();
    m_panel->SetItems(items, std::move(onAction), [this]() { Hide(); });

    float dipW = 0.0f;
    float dipH = 0.0f;
    m_panel->CalculateSizeDip(dipW, dipH);

    const float targetScale = MonitorDpiScaleAt(anchorScreenPt);
    int widthPx = static_cast<int>(dipW * targetScale + 0.5f);
    int heightPx = static_cast<int>(dipH * targetScale + 0.5f);

    HMONITOR hMon = MonitorFromPoint(anchorScreenPt, MONITOR_DEFAULTTONEAREST);
    MONITORINFO mi{};
    mi.cbSize = sizeof(mi);
    RECT workArea{ 0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN) };
    if (hMon != nullptr && GetMonitorInfoW(hMon, &mi)) {
        workArea = mi.rcWork;
    }

    RECT rc = ComputePopupRect(anchorScreenPt, widthPx, heightPx, workArea);
    SetWindowPos(m_window.Hwnd(), HWND_TOPMOST,
                 rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top,
                 SWP_NOACTIVATE);

    // 若窗口跨 DPI 显示器移动后实际 DPI 与预估有差异，按实际窗口 DPI 做一次校准
    const float actualScale = m_window.DpiScale();
    const int exactW = static_cast<int>(dipW * actualScale + 0.5f);
    const int exactH = static_cast<int>(dipH * actualScale + 0.5f);
    if (std::abs(exactW - (rc.right - rc.left)) > 1 ||
        std::abs(exactH - (rc.bottom - rc.top)) > 1) {
        rc = ComputePopupRect(anchorScreenPt, exactW, exactH, workArea);
        SetWindowPos(m_window.Hwnd(), HWND_TOPMOST,
                     rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top,
                     SWP_NOACTIVATE);
    }

    m_visible = true;
    m_window.Relayout();
    ApplyRoundedRegion();
    SetWindowPos(m_window.Hwnd(), HWND_TOPMOST, 0, 0, 0, 0,
                 SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
    m_window.Invalidate();
    UpdateWindow(m_window.Hwnd());
    return true;
}

void CCandidateContextMenu::Hide()
{
    if (!m_visible) {
        return;
    }
    m_visible = false;
    m_panel->ResetInteraction();
    m_window.ClearPointerTracking();
    m_window.Hide();
}

bool CCandidateContextMenu::ScreenPointInMenu(POINT ptScreen) const
{
    if (!m_visible || m_window.Hwnd() == nullptr) {
        return false;
    }
    RECT rc{};
    if (!GetWindowRect(m_window.Hwnd(), &rc)) {
        return false;
    }
    return PtInRect(&rc, ptScreen) != FALSE;
}

void CCandidateContextMenu::ApplyRoundedRegion()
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
    const float scale = m_window.DpiScale();
    int rad = static_cast<int>(m_cornerRadius * scale + 0.5f);
    rad = (std::min)(rad, (std::min)(w, h) / 2);
    if (rad <= 0) {
        SetWindowRgn(hwnd, nullptr, TRUE);
        return;
    }
    HRGN rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, rad * 2, rad * 2);
    if (rgn != nullptr) {
        SetWindowRgn(hwnd, rgn, TRUE);
    }
}

void CCandidateContextMenu::PrepareLayoutForTest(const std::vector<CandidateMenuItem>& items,
                                                 int& outWidthDip,
                                                 int& outHeightDip,
                                                 ActionCallback onAction)
{
    m_panel->SetItems(items, std::move(onAction), [this]() { Hide(); });
    float dipW = 0.0f;
    float dipH = 0.0f;
    m_panel->CalculateSizeDip(dipW, dipH);
    outWidthDip = static_cast<int>(dipW + 0.5f);
    outHeightDip = static_cast<int>(dipH + 0.5f);
    m_panel->SetRect({ 0, 0, outWidthDip, outHeightDip });
}

int CCandidateContextMenu::HitTestItemForTest(int xDip, int yDip) const
{
    return m_panel->ItemAt(xDip, yDip);
}

uint32_t CCandidateContextMenu::CommandAtForTest(int xDip, int yDip) const
{
    return m_panel->CommandAt(xDip, yDip);
}

void CCandidateContextMenu::SimulateMouseClickForTest(int downXDip, int downYDip,
                                                      int upXDip, int upYDip)
{
    m_panel->OnMouseMove(downXDip, downYDip);
    m_panel->OnMouseDown(downXDip, downYDip, true);
    if (upXDip != downXDip || upYDip != downYDip) {
        m_panel->OnMouseMove(upXDip, upYDip);
    }
    m_panel->OnMouseUp(upXDip, upYDip, true);
}

} // namespace taishen
