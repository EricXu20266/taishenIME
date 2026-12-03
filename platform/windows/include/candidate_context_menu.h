/// 自绘候选窗右键菜单 — 声明
///
/// 职责：替代系统原生 TrackPopupMenu（#32768），解决点击原生菜单触发跨进程焦点切换
///       导致宿主失焦、TSF 发送 Hide 中断置顶/降权命令的问题，并与候选窗保持一致的
///       圆角卡片、配色主题、字体与胶囊高亮视觉风格。
/// 内部：UIWindow（topmost + noActivate + ZBID_UIACCESS）+ ContextMenuPanel（D2D 自绘）。

#pragma once

#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <vector>
#include <windows.h>

#include "config_reader.h"
#include "ui_window.h"

namespace taishen {

/// 右键菜单内置矢量图标（Direct2D 绘制，不依赖字体字形）
enum class CandidateMenuIcon {
    None = 0,
    Pin,        // 置顶（上箭头 + 顶线）
    Unpin,      // 取消置顶（带斜杠的置顶标）
    Demote,     // 降权（下箭头 + 底线）
    Restore,    // 恢复候选（上箭头）
    Delete,     // 删除该词（×）
    Check,      // 勾选标记（✓，开关项开启态）
    ModeSwitch, // 中英切换双向箭头（⇄）
    Settings,   // 属性设置滑块标
};

/// 单个菜单项描述
struct CandidateMenuItem {
    uint32_t id = 0;
    std::wstring label;
    std::wstring hint;
    CandidateMenuIcon icon = CandidateMenuIcon::None;
    bool separator = false;
    bool enabled = true;

    static CandidateMenuItem Separator()
    {
        CandidateMenuItem item;
        item.separator = true;
        item.enabled = false;
        return item;
    }
};

/// 候选窗自绘右键菜单（非模态、不抢焦点、与候选窗共用 CandidateTheme 与字体）
class CCandidateContextMenu
{
public:
    CCandidateContextMenu();
    ~CCandidateContextMenu();

    CCandidateContextMenu(const CCandidateContextMenu&) = delete;
    CCandidateContextMenu& operator=(const CCandidateContextMenu&) = delete;

    /// 点击菜单项后的回调（在菜单隐藏之后触发）
    using ActionCallback = std::function<void(uint32_t commandId)>;

    /// 延迟创建底层不抢焦点窗口
    bool Initialize();

    /// 同步候选窗视觉风格
    void SetTheme(const CandidateTheme& theme);
    void SetFont(const std::wstring& face, float size);
    void SetRadii(float cornerRadius, float hiliteRadius);

    /// 在屏幕坐标 anchorScreenPt 附近弹出菜单（自动按所在显示器工作区翻折防出屏）
    bool ShowAt(POINT anchorScreenPt,
                const std::vector<CandidateMenuItem>& items,
                ActionCallback onAction);

    /// 隐藏菜单并清理悬停/按下跟踪状态
    void Hide();

    bool IsVisible() const { return m_visible; }
    HWND Hwnd() const { return m_window.Hwnd(); }
    DWORD WindowBand() const { return m_window.WindowBand(); }

    /// 判断屏幕坐标是否落在当前可见菜单窗口矩形内
    bool ScreenPointInMenu(POINT ptScreen) const;

    /// 纯几何定位计算（便于无头测试多屏边界翻折逻辑）
    static RECT ComputePopupRect(POINT anchorScreenPt,
                                 int widthPx,
                                 int heightPx,
                                 const RECT& workArea);

    /// 无头测试辅助：测算菜单 DIP 逻辑尺寸并绑定面板矩形（不创建 HWND）
    void PrepareLayoutForTest(const std::vector<CandidateMenuItem>& items,
                              int& outWidthDip,
                              int& outHeightDip,
                              ActionCallback onAction = nullptr);

    /// 无头测试辅助：DIP 坐标命中菜单项索引（分隔线/空白返回 -1）
    int HitTestItemForTest(int xDip, int yDip) const;

    /// 无头测试辅助：DIP 坐标命中命令 ID（分隔线/空白返回 0）
    uint32_t CommandAtForTest(int xDip, int yDip) const;

    /// 无头测试辅助：通过真实面板鼠标状态机执行按下→移动→抬起（验证点击命中与拖离取消）
    void SimulateMouseClickForTest(int downXDip, int downYDip, int upXDip, int upYDip);

private:
    void ApplyRoundedRegion();
    float MonitorDpiScaleAt(POINT ptScreen) const;

    class ContextMenuPanel;

    UIWindow m_window;
    std::unique_ptr<ContextMenuPanel> m_panelOwner;
    ContextMenuPanel* m_panel = nullptr;

    bool m_visible = false;
    CandidateTheme m_theme;
    std::wstring m_fontFace = L"Microsoft YaHei";
    float m_fontSize = 16.0f;
    float m_cornerRadius = 8.0f;
    float m_hiliteRadius = 6.0f;
};

} // namespace taishen
