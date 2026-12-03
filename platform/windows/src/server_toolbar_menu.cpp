/// taishen_server 悬浮工具栏托管与自绘语言栏右键快捷菜单控制器 — 实现

#include "server_toolbar_menu.h"

#include "debug_log.h"

namespace taishen {

namespace {

bool IsLightBackground(const D2D1_COLOR_F& bg)
{
    const float luma = bg.r * 0.299f + bg.g * 0.587f + bg.b * 0.114f;
    return luma >= 0.5f;
}

void SendKeyChord(WORD modVk, WORD keyVk)
{
    INPUT inputs[4]{};
    int n = 0;
    if (modVk != 0) {
        inputs[n].type = INPUT_KEYBOARD;
        inputs[n].ki.wVk = modVk;
        ++n;
    }
    inputs[n].type = INPUT_KEYBOARD;
    inputs[n].ki.wVk = keyVk;
    ++n;
    inputs[n].type = INPUT_KEYBOARD;
    inputs[n].ki.wVk = keyVk;
    inputs[n].ki.dwFlags = KEYEVENTF_KEYUP;
    ++n;
    if (modVk != 0) {
        inputs[n].type = INPUT_KEYBOARD;
        inputs[n].ki.wVk = modVk;
        inputs[n].ki.dwFlags = KEYEVENTF_KEYUP;
        ++n;
    }
    SendInput(static_cast<UINT>(n), inputs, sizeof(INPUT));
}

} // namespace

HWND ServerToolbarController::DecodeHostHwnd(uint64_t raw)
{
    const uint32_t low = static_cast<uint32_t>(raw & 0xFFFFFFFFULL);
    if (low == 0) {
        return nullptr;
    }
    return reinterpret_cast<HWND>(static_cast<uintptr_t>(low));
}

void ServerToolbarController::Init(ServerToolbarCallbacks cbs)
{
    m_cbs = std::move(cbs);
    CBannerWindow::Instance().SetCommandHandler([this](ToolbarCmd cmd) {
        return OnToolbarCommand(cmd);
    });
}

void ServerToolbarController::Shutdown()
{
    CBannerWindow::Instance().SetCommandHandler(nullptr);
    CBannerWindow::Instance().SetEnabled(false);
    m_hosts.clear();
    m_lastActiveTid = 0;
}

void ServerToolbarController::SyncConfigAndTheme(const ImeConfig& cfg,
                                                 const CandidateTheme& resolvedTheme)
{
    m_toolbarEnabled = cfg.toolbar_enabled;
    m_traditional = cfg.traditional_enabled;
    m_shuangpin = cfg.shuangpin_mode;
    m_asciiPunct = cfg.ascii_punct;

    auto& tb = CBannerWindow::Instance();
    tb.SetLightTheme(IsLightBackground(resolvedTheme.bg));
    tb.SetServerState(m_asciiMode, m_traditional, m_shuangpin);
    tb.SetEnabled(m_toolbarEnabled);
}

void ServerToolbarController::OnFocusState(const ipc::FocusStateMessage& msg)
{
    if (msg.threadId == 0) {
        return;
    }
    auto& tb = CBannerWindow::Instance();
    if (!msg.active) {
        m_hosts.erase(msg.threadId);
        if (m_lastActiveTid == msg.threadId) {
            m_lastActiveTid = 0;
        }
        tb.UnregisterThread(msg.threadId);
        return;
    }

    auto& entry = m_hosts[msg.threadId];
    entry.hostPid = msg.hostPid;
    if (msg.notifyHwnd != 0) {
        entry.notifyHwnd = msg.notifyHwnd;
    }
    entry.asciiMode = msg.asciiMode;
    entry.focused = msg.focused;

    if (msg.focused) {
        m_lastActiveTid = msg.threadId;
        m_asciiMode = msg.asciiMode;
        tb.SetServerState(m_asciiMode, m_traditional, m_shuangpin);
        tb.OnServiceFocus(msg.threadId);
    } else {
        if (m_lastActiveTid == msg.threadId) {
            m_asciiMode = msg.asciiMode;
            tb.SetServerState(m_asciiMode, m_traditional, m_shuangpin);
        }
        tb.RegisterThread(msg.threadId);
        tb.OnServiceLostFocus(msg.threadId);
    }
}

void ServerToolbarController::OnHostThreadDisconnected(uint32_t tid)
{
    if (tid == 0) {
        return;
    }
    m_hosts.erase(tid);
    if (m_lastActiveTid == tid) {
        m_lastActiveTid = 0;
    }
    CBannerWindow::Instance().UnregisterThread(tid);
}

void ServerToolbarController::OnHostKeyActivity(uint32_t hostPid, bool asciiMode)
{
    if (hostPid == 0) {
        return;
    }
    const HWND fg = GetForegroundWindow();
    if (fg == nullptr) {
        return;
    }
    DWORD fgPid = 0;
    const DWORD fgTid = GetWindowThreadProcessId(fg, &fgPid);
    if (fgTid == 0 || fgPid != hostPid) {
        return;
    }
    auto& entry = m_hosts[fgTid];
    entry.hostPid = hostPid;
    entry.asciiMode = asciiMode;
    entry.focused = true;
    m_lastActiveTid = fgTid;
    m_asciiMode = asciiMode;

    auto& tb = CBannerWindow::Instance();
    tb.SetServerState(m_asciiMode, m_traditional, m_shuangpin);
    tb.OnServiceFocus(fgTid);
}

std::vector<CandidateMenuItem> ServerToolbarController::BuildLangBarMenuItems(
    bool asciiMode,
    bool traditional,
    bool shuangpin,
    bool asciiPunct,
    bool toolbarEnabled)
{
    std::vector<CandidateMenuItem> items;
    items.reserve(9);
    items.push_back(CandidateMenuItem{
        kLangBarMenuCmdAscii,
        asciiMode ? L"切换到中文模式" : L"切换到英文模式",
        asciiMode ? L"当前: 英" : L"当前: 中",
        CandidateMenuIcon::ModeSwitch,
        false,
        true,
    });
    items.push_back(CandidateMenuItem::Separator());
    items.push_back(CandidateMenuItem{
        kLangBarMenuCmdTrad,
        L"简繁转换",
        traditional ? L"繁" : L"",
        traditional ? CandidateMenuIcon::Check : CandidateMenuIcon::None,
        false,
        true,
    });
    items.push_back(CandidateMenuItem{
        kLangBarMenuCmdShuangpin,
        L"双拼输入",
        shuangpin ? L"开" : L"",
        shuangpin ? CandidateMenuIcon::Check : CandidateMenuIcon::None,
        false,
        true,
    });
    items.push_back(CandidateMenuItem{
        kLangBarMenuCmdAsciiPunct,
        L"英文标点",
        asciiPunct ? L"半角" : L"",
        asciiPunct ? CandidateMenuIcon::Check : CandidateMenuIcon::None,
        false,
        true,
    });
    items.push_back(CandidateMenuItem::Separator());
    items.push_back(CandidateMenuItem{
        kLangBarMenuCmdToolbar,
        L"显示工具栏",
        L"",
        toolbarEnabled ? CandidateMenuIcon::Check : CandidateMenuIcon::None,
        false,
        true,
    });
    items.push_back(CandidateMenuItem::Separator());
    items.push_back(CandidateMenuItem{
        kLangBarMenuCmdSettings,
        L"属性设置…",
        L"",
        CandidateMenuIcon::Settings,
        false,
        true,
    });
    return items;
}

void ServerToolbarController::OnShowLangBarMenu(const ipc::LangBarMenuRequest& req)
{
    if (req.threadId != 0) {
        auto& entry = m_hosts[req.threadId];
        entry.hostPid = req.hostPid;
        if (req.notifyHwnd != 0) {
            entry.notifyHwnd = req.notifyHwnd;
        }
        entry.asciiMode = req.asciiMode;
        m_lastActiveTid = req.threadId;
        CBannerWindow::Instance().RegisterThread(req.threadId);
    }
    m_asciiMode = req.asciiMode;

    // 权威配置以服务端为准（兼容工具栏 × 按钮刚关闭而宿主尚未热重载的场景）
    if (m_cbs.readConfig) {
        const ImeConfig cfg = m_cbs.readConfig();
        m_toolbarEnabled = cfg.toolbar_enabled;
        m_traditional = cfg.traditional_enabled;
        m_shuangpin = cfg.shuangpin_mode;
        m_asciiPunct = cfg.ascii_punct;
    }
    CBannerWindow::Instance().SetServerState(m_asciiMode, m_traditional, m_shuangpin);

    POINT anchor{};
    if (req.hasAnchor) {
        anchor.x = req.anchorX;
        anchor.y = req.anchorY;
    } else {
        GetCursorPos(&anchor);
    }

    const auto items = BuildLangBarMenuItems(
        m_asciiMode, m_traditional, m_shuangpin, m_asciiPunct, m_toolbarEnabled);
    if (!m_cbs.showCustomMenu) {
        return;
    }
    const uint32_t targetTid = req.threadId;
    const uint64_t targetHwnd = req.notifyHwnd;
    m_cbs.showCustomMenu(anchor, items, [this, targetTid, targetHwnd](uint32_t cmd) {
        OnLangBarMenuCommand(cmd, targetTid, targetHwnd);
    });
}

void ServerToolbarController::RefreshToolbar()
{
    CBannerWindow::Instance().Refresh();
}

void ServerToolbarController::SendAsciiToggleFallbackKey()
{
    bool useCtrlSpace = true;
    if (m_cbs.readConfig) {
        const ImeConfig cfg = m_cbs.readConfig();
        useCtrlSpace = cfg.keys.toggle_ascii_ctrl_space;
    }
    if (useCtrlSpace) {
        SendKeyChord(VK_CONTROL, VK_SPACE);
    } else {
        SendKeyChord(0, VK_SHIFT);
    }
}

void ServerToolbarController::NotifyHostAsciiToggle(uint32_t targetTid, uint64_t targetHwnd)
{
    uint64_t rawHwnd = targetHwnd;
    if (rawHwnd == 0 && targetTid != 0) {
        const auto it = m_hosts.find(targetTid);
        if (it != m_hosts.end()) {
            rawHwnd = it->second.notifyHwnd;
        }
    }
    if (rawHwnd == 0 && m_lastActiveTid != 0) {
        const auto it = m_hosts.find(m_lastActiveTid);
        if (it != m_hosts.end()) {
            rawHwnd = it->second.notifyHwnd;
        }
    }
    HWND hwnd = DecodeHostHwnd(rawHwnd);
    if (hwnd != nullptr && IsWindow(hwnd)) {
        if (PostMessageW(hwnd, ipc::kMsgHostServerCmd,
                         static_cast<WPARAM>(ipc::HostServerCmd::ToggleAscii), 0)) {
            return;
        }
    }
    SendAsciiToggleFallbackKey();
}

void ServerToolbarController::BroadcastConfigSync()
{
    std::vector<uint32_t> deadTids;
    for (const auto& [tid, entry] : m_hosts) {
        HWND hwnd = DecodeHostHwnd(entry.notifyHwnd);
        if (hwnd == nullptr) {
            continue;
        }
        if (!IsWindow(hwnd)) {
            deadTids.push_back(tid);
            continue;
        }
        PostMessageW(hwnd, ipc::kMsgHostServerCmd,
                     static_cast<WPARAM>(ipc::HostServerCmd::SyncConfig), 0);
    }
    for (uint32_t tid : deadTids) {
        m_hosts.erase(tid);
        if (m_lastActiveTid == tid) {
            m_lastActiveTid = 0;
        }
        CBannerWindow::Instance().UnregisterThread(tid);
    }
}

void ServerToolbarController::OnLangBarMenuCommand(uint32_t cmd,
                                                   uint32_t targetTid,
                                                   uint64_t targetHwnd)
{
    switch (cmd) {
    case kLangBarMenuCmdAscii:
        m_asciiMode = !m_asciiMode;
        if (targetTid != 0) {
            auto it = m_hosts.find(targetTid);
            if (it != m_hosts.end()) {
                it->second.asciiMode = m_asciiMode;
            }
        }
        CBannerWindow::Instance().SetServerState(m_asciiMode, m_traditional, m_shuangpin);
        NotifyHostAsciiToggle(targetTid, targetHwnd);
        break;
    case kLangBarMenuCmdTrad:
        if (m_cbs.readConfig && m_cbs.saveAndApplyConfig) {
            ImeConfig cfg = m_cbs.readConfig();
            cfg.traditional_enabled = !cfg.traditional_enabled;
            m_cbs.saveAndApplyConfig(cfg);
            BroadcastConfigSync();
        }
        break;
    case kLangBarMenuCmdShuangpin:
        if (m_cbs.readConfig && m_cbs.saveAndApplyConfig) {
            ImeConfig cfg = m_cbs.readConfig();
            cfg.shuangpin_mode = !cfg.shuangpin_mode;
            m_cbs.saveAndApplyConfig(cfg);
            BroadcastConfigSync();
        }
        break;
    case kLangBarMenuCmdAsciiPunct:
        if (m_cbs.readConfig && m_cbs.saveAndApplyConfig) {
            ImeConfig cfg = m_cbs.readConfig();
            cfg.ascii_punct = !cfg.ascii_punct;
            m_cbs.saveAndApplyConfig(cfg);
            BroadcastConfigSync();
        }
        break;
    case kLangBarMenuCmdToolbar:
        if (m_cbs.readConfig && m_cbs.saveAndApplyConfig) {
            ImeConfig cfg = m_cbs.readConfig();
            cfg.toolbar_enabled = !cfg.toolbar_enabled;
            if (cfg.toolbar_enabled && targetTid != 0) {
                CBannerWindow::Instance().RegisterThread(targetTid);
            }
            m_cbs.saveAndApplyConfig(cfg);
            BroadcastConfigSync();
            ForceLog("taishen_server: langbar menu toolbar -> " +
                     std::to_string(cfg.toolbar_enabled ? 1 : 0));
        }
        break;
    case kLangBarMenuCmdSettings:
        if (m_cbs.openSettings) {
            m_cbs.openSettings(0);
        }
        break;
    default:
        break;
    }
}

bool ServerToolbarController::OnToolbarCommand(ToolbarCmd cmd)
{
    switch (cmd) {
    case ToolbarCmd::Ascii:
        OnLangBarMenuCommand(kLangBarMenuCmdAscii, m_lastActiveTid, 0);
        return true;
    case ToolbarCmd::Trad:
        OnLangBarMenuCommand(kLangBarMenuCmdTrad, m_lastActiveTid, 0);
        return true;
    case ToolbarCmd::Shuangpin:
        OnLangBarMenuCommand(kLangBarMenuCmdShuangpin, m_lastActiveTid, 0);
        return true;
    case ToolbarCmd::Voice:
        if (m_cbs.toggleVoice) {
            m_cbs.toggleVoice();
        }
        return true;
    case ToolbarCmd::Settings:
        if (m_cbs.openSettings) {
            m_cbs.openSettings(0);
        }
        return true;
    case ToolbarCmd::Hide:
        if (m_cbs.readConfig && m_cbs.saveAndApplyConfig) {
            ImeConfig cfg = m_cbs.readConfig();
            cfg.toolbar_enabled = false;
            m_cbs.saveAndApplyConfig(cfg);
            BroadcastConfigSync();
            ForceLog("taishen_server: toolbar hidden via x button");
        }
        return true;
    default:
        return false;
    }
}

} // namespace taishen
