/// taishen_server 悬浮工具栏托管与自绘语言栏右键快捷菜单控制器 — 声明
///
/// 职责：
///   1. 在 taishen_server UI 线程托管 CBannerWindow 单例，跟踪各宿主线程激活/焦点/中英状态；
///   2. 响应任务栏「中/英」右键 IPC（show_langbar_menu），复用自绘 CCandidateContextMenu
///      替代系统原生 TrackPopupMenu，自动避让任务栏并跟随深浅主题；
///   3. 统一执行工具栏按钮与右键菜单命令（中英/简繁/双拼/标点/工具栏显隐/语音/设置），
///      写盘 config.ini 并通过 PostMessageW(kMsgHostServerCmd) 异步同步宿主 TSF STA 线程。

#pragma once

#include <windows.h>

#include <cstdint>
#include <functional>
#include <unordered_map>
#include <vector>

#include "banner_window.h"
#include "candidate_context_menu.h"
#include "config_reader.h"
#include "render_ipc.h"
#include "theme.h"

namespace taishen {

constexpr uint32_t kLangBarMenuCmdAscii = 2001;
constexpr uint32_t kLangBarMenuCmdTrad = 2002;
constexpr uint32_t kLangBarMenuCmdShuangpin = 2003;
constexpr uint32_t kLangBarMenuCmdAsciiPunct = 2004;
constexpr uint32_t kLangBarMenuCmdToolbar = 2005;
constexpr uint32_t kLangBarMenuCmdSettings = 2006;

struct ServerToolbarCallbacks {
    std::function<ImeConfig()> readConfig;
    std::function<void(const ImeConfig&)> saveAndApplyConfig;
    std::function<void(int tabIndex)> openSettings;
    std::function<void()> toggleVoice;
    std::function<void(POINT anchorPt,
                       const std::vector<CandidateMenuItem>& items,
                       CCandidateContextMenu::ActionCallback onAction)> showCustomMenu;
};

class ServerToolbarController {
public:
    void Init(ServerToolbarCallbacks cbs);
    void Shutdown();

    /// 同步配置与主题（启动/热重载/WM_SETTINGCHANGE）
    void SyncConfigAndTheme(const ImeConfig& cfg, const CandidateTheme& resolvedTheme);

    /// 处理宿主上报的焦点/激活/模式状态（UI 线程调用）
    void OnFocusState(const ipc::FocusStateMessage& msg);

    /// 管道断开时回收该连接关联的宿主线程，防止崩溃宿主遗留僵尸 TID
    void OnHostThreadDisconnected(uint32_t tid);

    /// 兜底：收到前台宿主按键或显示候选窗时补登记前台线程与中英状态（适配 server 重启后免重切输入法）
    void OnHostKeyActivity(uint32_t hostPid, bool asciiMode);

    /// 弹出自绘语言栏右键快捷菜单（UI 线程调用）
    void OnShowLangBarMenu(const ipc::LangBarMenuRequest& req);

    /// 周期刷新工具栏（同步语音录音态等）
    void RefreshToolbar();

    /// 构造语言栏自绘快捷菜单项列表（纯函数，便于单测验证布局与命中）
    static std::vector<CandidateMenuItem> BuildLangBarMenuItems(bool asciiMode,
                                                                bool traditional,
                                                                bool shuangpin,
                                                                bool asciiPunct,
                                                                bool toolbarEnabled);

private:
    struct HostThreadEntry {
        uint32_t hostPid = 0;
        uint64_t notifyHwnd = 0;
        bool asciiMode = false;
        bool focused = false;
    };

    bool OnToolbarCommand(ToolbarCmd cmd);
    void OnLangBarMenuCommand(uint32_t cmd, uint32_t targetTid, uint64_t targetHwnd);
    void NotifyHostAsciiToggle(uint32_t targetTid, uint64_t targetHwnd);
    void BroadcastConfigSync();
    void SendAsciiToggleFallbackKey();

    static HWND DecodeHostHwnd(uint64_t raw);

    ServerToolbarCallbacks m_cbs;
    std::unordered_map<uint32_t, HostThreadEntry> m_hosts;
    uint32_t m_lastActiveTid = 0;
    bool m_toolbarEnabled = true;
    bool m_asciiMode = false;
    bool m_traditional = false;
    bool m_shuangpin = false;
    bool m_asciiPunct = false;
};

} // namespace taishen
