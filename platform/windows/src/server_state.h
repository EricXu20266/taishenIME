/// 泰深输入法进程外引擎与渲染服务 — 跨编译单元共享的运行态（V4 D2+D3）
///
/// 本头文件由以下编译单元共同包含：
///   - taishen_server.cpp   UI 线程消息循环、配置应用、引擎初始化、wWinMain
///   - server_menu.cpp      候选右键菜单（置顶/降权/删除）
///   - server_runtime.cpp   进程环境、SID/SDDL、崩溃取证、限频日志
///   - server_keyinput.cpp  按键语义与候选响应组装
///   - server_pipe.cpp      命名管道收发与连接生命周期
///
/// 只承载服务端内部契约（常量、运行态、跨单元函数声明），不对外导出。

#pragma once

#include <windows.h>

#include <atomic>
#include <cstdint>
#include <mutex>
#include <string>
#include <vector>

#include "candidate_context_menu.h"
#include "candidate_window.h"
#include "config_reader.h"
#include "render_ipc.h"
#include "runtime_bridge.h"
#include "server_toolbar_menu.h"

namespace taishen {

/// 宽字符转 UTF-8。定义在 taishen_server.cpp，由 server_state.h 显式声明，
/// 各拆分单元不再依赖 DLL 侧的 tsf_keyevent.h。
std::string WideToUtf8(const std::wstring& wide);

namespace server {

// UI 线程消息（DLL 侧通过 PostMessage 投递到服务端隐藏消息窗）
constexpr UINT WM_APP_RENDER_CMD = WM_APP + 101;
constexpr UINT WM_APP_FOCUS_STATE = WM_APP + 103;
constexpr UINT WM_APP_SHOW_LANGBAR_MENU = WM_APP + 104;
constexpr UINT WM_APP_HOST_DISCONNECT = WM_APP + 105;
constexpr UINT WM_APP_HOST_KEY_ACTIVITY = WM_APP + 106;

// 周期定时器
constexpr UINT_PTR kTimerMaintenanceId = 1;
constexpr UINT kTimerMaintenanceMs = 2000;
constexpr UINT_PTR kTimerContextMenuDismissId = 2;
constexpr UINT kTimerContextMenuDismissMs = 25;
constexpr UINT_PTR kTimerToolbarFgId = 3;
constexpr UINT kTimerToolbarFgMs = 150;
/// 首帧按住定时器：坐标可能来自宿主旧页面，先不显示，期间新坐标到达即取消。
constexpr UINT_PTR kTimerHoldShowId = 4;
constexpr UINT kTimerHoldShowMs = 400;

constexpr wchar_t kServerMsgClass[] = L"TaishenImeServerMsgWindow";

constexpr int kMaxPipeConnections = 64;
constexpr DWORD kFirstFrameTimeoutMs = 5000;
constexpr DWORD kMidFrameTimeoutMs = 1000;
constexpr DWORD kServerWriteTimeoutMs = 200;
constexpr ULONGLONG kRateLimitLogMs = 5000;

/// 候选右键菜单待执行项：菜单弹出时快照候选与提降权状态，命令回调时据此执行。
struct PendingContextMenu {
    uint64_t sessionId = 0;
    int index = -1;
    std::string rawWord;
    std::string word;
    bool pinned = false;
    bool demoted = false;
};

constexpr uint32_t kMenuCmdPin = 1001;
constexpr uint32_t kMenuCmdDemote = 1002;
constexpr uint32_t kMenuCmdDelete = 1003;

struct ServerState {
    enum class ActiveMenuKind { None, Candidate, LangBar };

    taishen::CCandidateWindow candidateWindow;
    taishen::CCandidateContextMenu contextMenu;
    taishen::ServerToolbarController toolbar;
    std::wstring exeDir;
    std::wstring dictDir;
    std::wstring configDir;
    std::wstring configPath;
    std::wstring pipeName = taishen::ipc::kRenderPipeName;
    FILETIME configMtime = {};
    taishen::ImeConfig cfg;

    // 测试隔离与 S0.5-6 / S6-1 故障注入开关（仅在命令行显式携带 --test-pipe 时启用）
    bool testIsolatedMode = false;
    uint16_t serverMaxIsa = 2;
    bool testNoV1Fallback = false;
    bool testCorruptGraph = false;
    bool testNoGraph = false;
    DWORD testClassifyDelayMs = 0;
    bool hasTestProtocolVersion = false;
    uint32_t testProtocolVersion = 0;

    // IPC v4 吞键分类图缓存（独立于 engineMutex，保证 ping / classify 零阻塞词库加载）
    std::mutex classifyMutex;
    taishen::rt::ClassifyConfigWire classifyCfg{};
    uint64_t classifyGraphGen = 0;
    uint16_t classifyGraphIsa = 2;
    std::string classifyGraphHash;
    std::string classifyGraphB64;
    std::vector<uint8_t> classifyGraphRaw;
    // N-1（ISA_VERSION-1）降级图：供旧 DLL 快路径。规则 20 退化为仅 special（不读 VAR_SYMBOL_PREFIX）。
    // 为空表示无 N-1 图，旧 DLL 将降级 50ms 同步 IPC classify。
    uint64_t classifyGraphN1Gen = 0;
    std::string classifyGraphN1Hash;
    std::string classifyGraphN1B64;
    std::vector<uint8_t> classifyGraphN1Raw;
    std::atomic<uint64_t> stateViewRev{0};

    // 渲染活跃会话（UI 线程独占）
    uint64_t activeSessionId = 0;
    uint32_t activeOwnerPid = 0;
    taishen::ipc::RenderCommand lastShow;
    bool hasLastShow = false;
    /// 首帧按住中：坐标可能来自宿主旧页面，等新坐标（与 held 不同）或超时才显示。
    bool holdShowActive = false;
    RECT holdShowCaret = {0, 0, 0, 0};
    /// 按住归属：服务端窗口被多个宿主进程共用，hold 不可跨宿主延续。
    uint32_t holdHostPid = 0;
    uint64_t holdSessionId = 0;
    bool rightClickMenuOpen = false;
    ActiveMenuKind activeMenuKind = ActiveMenuKind::None;
    PendingContextMenu pendingMenu;
    ULONGLONG suppressCandidateClickUntilTick = 0;
    bool menuPrevLDown = false;
    bool menuPrevRDown = false;
    bool menuPrevMDown = false;
    bool menuPrevEscDown = false;
    HWND menuOpenFgHwnd = nullptr;
    ULONGLONG menuOpenedTick = 0;
    HWND lastObservedFgHwnd = nullptr;

    // 引擎互斥锁与活跃输入会话（管道工作线程 + 维护定时器共用）
    std::mutex engineMutex;
    uint64_t activeInputSessionId = 0;
    // F3：服务端权威数字槽位区间（管道线程持 engineMutex 写入，UI 线程 Show handler 原子读）。
    // packed = start | (end << 16)；0xFFFFFFFF = 未设置（候选窗回退自算，v5 兼容）。
    std::atomic<uint32_t> serverDigitSlotsPacked{0xFFFFFFFFu};
    std::atomic<bool> engineReady{false};
    std::atomic<bool> shuttingDown{false};
    std::atomic<uint32_t> windowBand{0};
    std::atomic<bool> curTraditional{false};
    std::atomic<bool> curShuangpin{false};
    std::atomic<bool> curAsciiPunct{false};
    std::atomic<bool> curToolbarEnabled{true};
    std::atomic<int> activeConnections{0};
    std::atomic<ULONGLONG> lastDictNotReadyLogTick{0};
    std::atomic<ULONGLONG> lastConnLimitLogTick{0};
    // F4c：按键路径覆盖统计（server 进程内累计，Pong 上报）。
    // 门槛判据：legacyPath == 0 才允许删除 16 路由。
    std::atomic<uint64_t> intentPathCount{0};
    std::atomic<uint64_t> legacyPathCount{0};
    std::atomic<ULONGLONG> lastCompatClientLogTick{0};
    HWND msgHwnd = nullptr;
};

// ---- server_menu.cpp：候选右键菜单 ----
void SyncContextMenuStyle(ServerState& st);
void HideContextMenu(ServerState& st);
void StartContextMenuDismissWatch(ServerState& st);
void PollContextMenuDismiss(ServerState& st);
void HandleCandidateRightClick(ServerState& st, int index);

// ---- server_runtime.cpp：进程环境 / 安全描述符 / 崩溃取证 ----
bool FileExistsW(const std::wstring& path);
bool IsCurrentProcessUiAccess();
std::wstring GetCurrentExePath();
std::wstring BuildUserRestrictedSddl(bool forPipe);
std::string GetTokenIntegrityLabel();
void LogRateLimited(std::atomic<ULONGLONG>& lastTick, const std::string& msg);
bool TryDeferToProgramFilesServer();
std::wstring GetExeDirectory();
std::wstring ResolveServerDictDir(const std::wstring& exeDir);
std::wstring ResolveServerConfigDir(const std::wstring& exeDir, const std::wstring& dictDir);
/// 合成单个虚拟键按下与抬起（中完整性 server 投递给前台宿主，包括 AppContainer/UWP）
void SendVirtualKey(WORD vk);
/// 末级异常处理：server 崩溃时必须留下可见证据与 Minidump。
LONG WINAPI ServerCrashFilter(EXCEPTION_POINTERS* info);

// ---- server_keyinput.cpp：按键语义与候选响应 ----
/// 用快照填充候选响应，并把权威数字槽位区间记入 `st.serverDigitSlotsPacked`
/// （F3：供 UI 线程 Show handler 喂候选窗，管道线程持 engineMutex 写入）。
void PopulateCandidateResponse(ServerState& st,
                               const taishen::rt::SessionSnapshot& snap,
                               taishen::ipc::CandidateListResponse& resp);
/// 将 `ImeConfig` 映射为 `ClassifyConfigWire`（仅含 `affects_classify = true` 字段）
taishen::rt::ClassifyConfigWire BuildServerClassifyConfig(const taishen::ImeConfig& cfg);
/// 按最新配置重新编译 Windows ISA v1 `classify.bin` 并刷新缓存代数（仅哈希变化时递增 `graphGen`）
void RebuildServerClassifyGraph(ServerState& st, const taishen::ImeConfig& cfg);
/// 为指定客户端协商下发的图（支持 N-1 降级及测试故障注入）
void SelectGraphForClient(ServerState& st,
                          uint16_t clientIsa,
                          uint16_t& outServerIsa,
                          uint16_t& outGraphIsa,
                          uint64_t& outGraphGen,
                          std::string& outGraphHash,
                          std::string& outGraphB64);
/// 在持有 `st.engineMutex` 下将当前引擎状态编码为权威 `EditState` postcard Base64
std::string BuildServerEditStateB64Locked(ServerState& st,
                                          bool asciiMode,
                                          const std::string& rawPinyin,
                                          int32_t cursor,
                                          int32_t inputMode,
                                          bool semicolonActive,
                                          bool inCompose,
                                          size_t pageLen,
                                          int32_t page,
                                          bool afterDigit,
                                          bool doubleQuoteOpen,
                                          bool singleQuoteOpen);
/// 构造无组合态初始 `EditState` postcard Base64（用于 `ping` 握手下发）
std::string BuildInitialEditStateB64(ServerState& st);
/// 处理 IPC v4 同步 `classify` 回退请求（调用 `taishen_server_classify_sync`）
bool HandleServerClassify(ServerState& st,
                          const taishen::ipc::ClassifyRequest& req,
                          taishen::ipc::ClassifyResponse& resp);
/// 处理来自 DLL 的单次按键请求（须在持有 `st->engineMutex` 下调用）
void ProcessServerKeyInputLocked(ServerState& st,
                                 const taishen::ipc::KeyInputRequest& req,
                                 taishen::ipc::CandidateListResponse& resp);
void HandleServerCommit(ServerState& st, const taishen::ipc::CommitRequest& req);
/// B1/F5：处理宿主光标周围文本反向同步（调用 `InputEvent::SurroundingSync` → core::step）。
/// 调用方须持有 `st.engineMutex`。回包携权威 `stateB64`（含 punct 状态）。
void HandleServerSurroundingSync(ServerState& st,
                                 const taishen::ipc::SurroundingSyncRequest& req,
                                 taishen::ipc::CandidateListResponse& resp);
/// 处理 IPC v5 宿主投机帧消费回报（内部自行持 `st.engineMutex`；零重算直转 runtime）。
/// **必须回包**：`resp` 携带命中后的快照 / 上屏文本 / 新一批投机三元组，供宿主渲染。
void HandleServerHostConsumed(ServerState& st,
                              const taishen::ipc::HostConsumedRequest& req,
                              taishen::ipc::CandidateListResponse& resp);

// ---- server_pipe.cpp：命名管道与连接生命周期 ----
void PostHideForSession(ServerState* st, uint64_t sid, uint32_t ownerPid);
bool IsHostPidForegroundEligible(uint32_t hostPid, DWORD* outFgPid = nullptr);
bool ReadServerPipeFrame(HANDLE hPipe,
                         std::string& outPayload,
                         bool isFirstFrame,
                         const std::atomic<bool>& shuttingDown);
void HandleClientConnection(HANDLE hPipe, ServerState* st);
HANDLE CreateAppContainerPipeInstance(const std::wstring& pipeName, const std::wstring& sddl);
void PipeAcceptorLoop(ServerState* st);

// ---- taishen_server.cpp：配置应用与引擎初始化（供 UI 线程与管道线程共用）----
void ApplyServerUiConfig(ServerState& st, const taishen::ImeConfig& cfg);
void ApplyServerEngineConfig(ServerState& st, const taishen::ImeConfig& cfg);
void ApplyServerConfigAll(ServerState& st);
void InitConfigWatch(ServerState& st);
void ReloadServerConfigIfChanged(ServerState& st);
void InitServerEngineWorker(ServerState* st);

} // namespace server
} // namespace taishen
