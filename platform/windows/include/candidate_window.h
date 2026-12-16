/// Direct2D 候选窗口 — 声明（V0.3.2 迁移：基于自研窗体系统）
///
/// 对应 SPEC: docs/modules/presentation/SPEC.md + docs/modules/ui-framework/SPEC.md §3.7
/// 内部 = UIWindow（置顶无边框不抢焦点）+ 候选内容面板（自绘：拼音/候选/高亮/翻页）。
/// 公开接口与 0.1.x 完全一致（tsf_module 调用方零改动）。

#pragma once

#include <functional>
#include <memory>
#include <string>
#include <vector>
#include <windows.h>

#include "candidate_uia.h"
#include "config_reader.h"
#include "ui_window.h"

namespace taishen {

/// Direct2D 候选窗口
class CCandidateWindow : public ICandidateUiaHost
{
public:
    CCandidateWindow();
    ~CCandidateWindow();

    /// 鼠标点击候选的回调（index 为 0 起的候选索引，由 TSF 层处理选词上屏）
    using ClickCallback = std::function<void(int index)>;

    /// 鼠标右键点击候选的回调（V0.5.7）：index 为 0 起的候选索引，
    /// 由 TSF 层弹右键菜单（置顶/取消置顶/降权/恢复候选）。
    using RightClickCallback = std::function<void(int index)>;

    /// 滚轮翻页回调（P0-1）：delta>0 上一页 / <0 下一页，由 TSF 层调 engine_page
    using PageCallback = std::function<void(int delta)>;

    /// 创建窗口（延迟创建，首次 UpdateState 时触发）
    /// @return true 成功
    bool Initialize();

    /// 更新内容并定位显示。
    /// @param pinyin     当前拼音串（UTF-8）
    /// @param candidates 当前页候选词列表（UTF-8）
    /// @param caretRect  光标屏幕坐标（用于定位窗口）
    /// @param page       当前页码（0 起，翻页指示用）
    /// @param totalPages 总页数（翻页指示用）
    /// 拼音为空或候选为空时自动隐藏。
    void UpdateState(const std::string& pinyin,
                     const std::vector<std::string>& candidates,
                     const RECT& caretRect,
                     int page = 0,
                     int totalPages = 0);

    /// 隐藏窗口
    void Hide();

    /// 设置选中候选索引（高亮显示用）
    void SetSelectedIndex(int index);

    /// 设置鼠标点击回调（选词上屏）
    void SetClickCallback(ClickCallback cb);

    /// 设置鼠标右键点击回调（V0.5.7，弹候选右键菜单）
    void SetRightClickCallback(RightClickCallback cb);

    /// 设置滚轮翻页回调（P0-1）
    void SetPageCallback(PageCallback cb);

    /// 设置候选标签格式（P0-1，%d=数字/%s=数字文本，如 "%d." "①"）
    void SetLabelFormat(const std::wstring& fmt);

    /// 设置布局参数（P0-1）：圆角/内边距/候选间距
    void SetLayout(float cornerRadius, float hiliteRadius, int padding, int spacing);

    /// 设置候选窗口主题（V0.2.4，渲染时应用）
    void SetTheme(const CandidateTheme& theme);

    /// 设置多行展开状态（V0.2.14）：↓ 展开 / ↑ 收起
    void SetMultiRow(bool enabled);

    /// 设置竖排候选布局（Q2.2）：true = 每行一个候选，优先级高于多行展开
    void SetVerticalLayout(bool enabled);

    /// S4-1b：显式指定当前页数字编号槽位半开区间 [start, end)（一维 digit_slots 语义）。
    /// 越界区间钳位至候选数且长度上限 10；区间外候选不标数字编号。
    void SetDigitSlots(size_t start, size_t end);

    /// S4-1b：恢复默认一维语义 [0, min(candidates.size(), 10))
    void ClearDigitSlotsOverride();

    /// F3：服务端权威数字槽位半开区间 [start, end)（快照驱动，生产路径）。
    /// 候选窗据此判定编号，不再自算；标签文本仍按用户 label_format 渲染。
    /// 优先级低于 SetDigitSlots 手动 override（逃生口）。
    void SetServerDigitSlots(size_t start, size_t end);

    /// F3：清除服务端槽位 → 回退手动 override / 自算（v5 兼容）。
    void ClearServerDigitSlots();

    /// 设置候选窗字体与字号（V0.2.21）
    void SetFont(const std::wstring& face, float size);

    /// 系统主题变化回调（V0.2.20）：未显式配置时切换默认主题并重绘
    void OnSystemThemeChanged();

    /// 设置是否跟随系统主题（V0.2.20）：false = 用户显式配置
    void SetFollowSystemTheme(bool follow);

    /// 设置行内预编辑（V0.2.18）：true=拼音写组合，候选窗不画拼音行
    void SetInlinePreedit(bool enable);

    /// 设置拼音光标位置（S2.2，字符偏移；-1=隐藏光标）
    void SetCursorPos(int pos);

    /// 查询多行展开状态
    bool IsMultiRow() const { return m_multiRow; }

    /// 查询竖排候选状态
    bool IsVerticalLayout() const { return m_vertical; }

    /// 无头测试辅助：同步数据与布局测量（不创建/显示 HWND）
    void PrepareLayoutForTest(const std::string& pinyin,
                              const std::vector<std::string>& candidates,
                              int page,
                              int totalPages,
                              int& outWidthDip,
                              int& outHeightDip);

    /// 无头测试辅助：DIP 坐标候选命中索引（-1 = 未命中）
    int HitTestCandidateForTest(int xDip, int yDip) const;

    /// 无头测试辅助：DIP 坐标页码按钮命中（-1=上一页，+1=下一页，0=未命中）
    int HitTestPageButtonForTest(int xDip, int yDip) const;

    /// S4-3 无头测试辅助：返回最近一次布局中实际绘制了非空数字标签的候选下标列表
    ///（渲染一致性断言：与 GridSpec.digit_slots 逐项比对）
    std::vector<size_t> DrawnDigitSlotsForTest() const;

    /// 查询当前是否可见（冒烟测试用）
    bool IsVisible() const { return m_visible; }

    /// 窗口句柄（未创建时返回 nullptr）
    HWND Hwnd() const { return m_window.Hwnd(); }

    /// 窗口当前桌面 Band（ZBID_UIACCESS=2, ZBID_DESKTOP=1）
    DWORD WindowBand() const { return m_window.WindowBand(); }

    /// 当前候选窗视觉样式只读访问器（供自定义右键菜单保持风格严格一致）
    const CandidateTheme& Theme() const { return m_theme; }
    const std::wstring& FontFace() const { return m_fontFace; }
    float FontSize() const { return m_fontSize; }
    float CornerRadius() const { return m_cornerRadius; }
    float HiliteRadius() const { return m_hiliteRadius; }

    /// Q3.1 无头测试辅助：获取候选窗根 UIA Provider
    HRESULT GetUiaProviderForTest(IRawElementProviderSimple** ppOut);

    /// Q4.1 无头/自测辅助：观测并控制 DWrite TextLayout LRU 缓存
    UIRenderer::TextLayoutCacheStats LayoutCacheStatsForTest() const;
    void ResetLayoutCacheStatsForTest();
    void SetLayoutCacheCapacityForTest(size_t capacity);
    void ReleaseRendererResourcesForTest();

    // ICandidateUiaHost（Q3.1 候选窗无障碍与 UIA 树暴露）
    HWND UiaHwnd() const override { return m_window.Hwnd(); }
    std::wstring UiaPinyin() const override;
    size_t UiaCandidateCount() const override { return m_candidates.size(); }
    std::wstring UiaCandidateText(size_t index) const override;
    int UiaSelectedIndex() const override { return m_selectedIndex; }
    int UiaPage() const override { return m_page; }
    int UiaTotalPages() const override { return m_totalPages; }
    RECT UiaItemScreenRect(size_t index) const override;
    int UiaHitTestScreenPoint(int xScreen, int yScreen) const override;
    void UiaSelectCandidate(int index) override;

private:
    /// 定位窗口（光标下方，屏幕超界回缩）
    void PositionWindow(const RECT& caretRect);
    void RefreshVisibleLayout();

    /// V0.3.6：窗口级圆角裁剪（SetWindowRgn），圆角外透明 → 悬浮圆角卡片
    void ApplyRoundedRegion();

    /// 候选内容面板（自绘：背景/拼音/候选/高亮/悬停/翻页指示；命中/尺寸计算）
    class CandidatePanel;

    UIWindow m_window;
    std::unique_ptr<CandidatePanel> m_panelOwner; ///< SetRoot 前的临时所有权
    CandidatePanel* m_panel = nullptr;           ///< SetRoot 后由 UIWindow 持有
    CandidateWindowUiaProvider* m_uiaProvider = nullptr;

    // 状态（公开接口的语义载体）
    std::string m_pinyin;
    std::vector<std::string> m_candidates;
    int m_selectedIndex = 0;
    int m_page = 0;
    int m_totalPages = 0;
    int m_cursorPos = -1;
    bool m_visible = false;
    bool m_multiRow = false;
    bool m_vertical = false;
    bool m_inlinePreedit = true;
    bool m_followSystemTheme = true;
    std::wstring m_labelFormat = L"%d.";
    float m_cornerRadius = 8.0f;  // V0.3.6：4 → 8（卡片圆角）
    float m_hiliteRadius = 6.0f;  // V0.3.6：3 → 6（胶囊圆角）
    int m_padding = 10;           // V0.3.6：8 → 10（更舒展）
    int m_spacing = 12;           // V0.3.6：14 → 12（等宽列间距）
    std::wstring m_fontFace = L"Microsoft YaHei";
    float m_fontSize = 16.0f;
    CandidateTheme m_theme;
    RECT m_lastCaretRect{};
    bool m_hasCaretRect = false;
    ClickCallback m_clickCb;
    RightClickCallback m_rightClickCb;
    PageCallback m_pageCb;
};

} // namespace taishen
