/// V4 D2/D3 进程外渲染与引擎 IPC 客户端 — 实现
///
/// 2026-11-20 审计修复：
///   P1-1 渲染路径不再使用「无超时阻塞写」。句柄以 FILE_FLAG_OVERLAPPED 打开，
///        单帧写超时 20ms；超时即 CancelIoEx 并进入硬失败退避（5s），
///        避免 server 卡死时每个按键都阻塞宿主 UI 线程。
///   P1-2 server 崩溃自愈。发送失败后，普通宿主进程会重新拉起 taishen_server.exe；
///        容器进程仍遵守 V1（只连不拉），只记录可见的错误。
///   P1-2b 拉起熔断。连续 5 次拉起后仍连不上，说明 server 起不来而非偶发崩溃，
///        停止重拉并熔断 5 分钟，避免「打字→崩→重拉→再崩」的热循环。
/// 2026-11-23 V4 D3 扩展：
///   - 建连即执行 V2 Ping/Pong 握手，版本号不匹配立刻断开并拒绝静默退化；
///   - SendKeyInput 全程受单一 deadline（<= 50ms）约束，超时立即断管并透传；
///   - SendCommit 单向异步写，用于用户学习与上下文更新。

#include "ipc_render_client.h"

#include <shellapi.h>

#include <algorithm>
#include <cwctype>

#include "app_container.h"
#include "debug_log.h"
#include "generated_wire_tags.h"

namespace taishen {

namespace {
constexpr ULONGLONG kHardFailBackoffMs = 5000;
constexpr ULONGLONG kReconnectProbeBackoffMs[] = {50, 150, 500, 1500, 5000};
constexpr ULONGLONG kDictNotReadyBackoffMs = 1000;
constexpr ULONGLONG kMismatchHealCooldownMs = 10000;
constexpr ULONGLONG kMismatchReconnectIntervalMs = 30000;
constexpr ULONGLONG kMismatchLogIntervalMs = 60000;
constexpr ULONGLONG kSpawnCooldownMs = 2000;
constexpr ULONGLONG kCircuitBackoffMs = 5 * 60 * 1000;
constexpr unsigned kMaxSpawnStreak = 5;
constexpr DWORD kPipeWaitMs = 15;      // 连接阶段：最多等 15ms，绝不在 UI 线程长等
constexpr DWORD kMismatchProbeBudgetMs = 30;
constexpr DWORD kWriteTimeoutMs = 20;  // 单帧写：超过 20ms 视为 server 异常
constexpr DWORD kReadTimeoutMs = 200;  // Ping 烟测等 pong 的上限

/// V2.1 指数短探测退避：50 → 150 → 500 → 1500 → 5000 ms，兼顾自拉起秒连与失败兜底
ULONGLONG ComputeReconnectBackoffMs(unsigned failCount)
{
    constexpr size_t kCount =
        sizeof(kReconnectProbeBackoffMs) / sizeof(kReconnectProbeBackoffMs[0]);
    if (failCount == 0) {
        return kReconnectProbeBackoffMs[0];
    }
    const size_t idx = (std::min)(static_cast<size_t>(failCount - 1), kCount - 1);
    return kReconnectProbeBackoffMs[idx];
}

std::wstring EnsureTrailingSlash(const std::wstring& dir)
{
    if (dir.empty()) {
        return L"";
    }
    const wchar_t back = dir.back();
    if (back == L'\\' || back == L'/') {
        return dir;
    }
    return dir + L"\\";
}

bool EqualsInsensitiveW(const std::wstring& a, const std::wstring& b)
{
    if (a.size() != b.size()) {
        return false;
    }
    for (size_t i = 0; i < a.size(); ++i) {
        if (std::towlower(a[i]) != std::towlower(b[i])) {
            return false;
        }
    }
    return true;
}

bool EndsWithInsensitiveW(const std::wstring& s, const std::wstring& suffix)
{
    if (s.size() < suffix.size()) {
        return false;
    }
    const size_t off = s.size() - suffix.size();
    for (size_t i = 0; i < suffix.size(); ++i) {
        if (std::towlower(s[off + i]) != std::towlower(suffix[i])) {
            return false;
        }
    }
    return true;
}

std::wstring GetProgramFiles64Dir()
{
    wchar_t buf[MAX_PATH] = {0};
    DWORD len = GetEnvironmentVariableW(L"ProgramW6432", buf, MAX_PATH);
    if (len == 0 || len >= MAX_PATH) {
        len = GetEnvironmentVariableW(L"ProgramFiles", buf, MAX_PATH);
    }
    if (len == 0 || len >= MAX_PATH) {
        return L"";
    }
    return std::wstring(buf, len);
}

void LaunchServerViaShell(const std::wstring& exePath,
                          const std::wstring& workDir,
                          unsigned& spawnStreak)
{
    const HINSTANCE hInst = ShellExecuteW(
        nullptr, L"open", exePath.c_str(), nullptr, workDir.c_str(), SW_HIDE);
    const INT_PTR shellRet = reinterpret_cast<INT_PTR>(hInst);
    if (shellRet > 32) {
        ++spawnStreak;
        DebugLog("RenderIpc: ShellExecute launched uiAccess server ret=" +
                 std::to_string(shellRet) + " streak=" + std::to_string(spawnStreak));
    } else {
        DebugLog("RenderIpc: ShellExecute failed ret=" + std::to_string(shellRet));
    }
}

bool IsTrustedServerImagePath(const std::wstring& exePath, const std::wstring& dllDir)
{
    if (!EndsWithInsensitiveW(exePath, L"\\taishen_server.exe")) {
        return false;
    }
    const size_t slash = exePath.find_last_of(L"\\/");
    if (slash == std::wstring::npos) {
        return false;
    }
    const std::wstring parentDir = EnsureTrailingSlash(exePath.substr(0, slash + 1));

    if (!dllDir.empty() && EqualsInsensitiveW(parentDir, EnsureTrailingSlash(dllDir))) {
        return true;
    }
    const std::wstring pf64 = GetProgramFiles64Dir();
    if (!pf64.empty() && EqualsInsensitiveW(parentDir, EnsureTrailingSlash(pf64) + L"TaishenIME\\")) {
        return true;
    }
    wchar_t buf[MAX_PATH] = {0};
    DWORD len = GetEnvironmentVariableW(L"ProgramFiles", buf, MAX_PATH);
    if (len > 0 && len < MAX_PATH) {
        if (EqualsInsensitiveW(parentDir, std::wstring(buf, len) + L"\\TaishenIME\\")) {
            return true;
        }
    }
    len = GetEnvironmentVariableW(L"LOCALAPPDATA", buf, MAX_PATH);
    if (len > 0 && len < MAX_PATH) {
        if (EqualsInsensitiveW(parentDir, std::wstring(buf, len) + L"\\TaishenIME\\")) {
            return true;
        }
    }
    return false;
}
} // namespace

CRenderIpcClient::CRenderIpcClient(std::wstring pipeName)
    : m_pipeName(pipeName.empty() ? std::wstring(ipc::kRenderPipeName)
                                  : std::move(pipeName))
{
    if (m_pipeName == ipc::kRenderPipeName) {
        wchar_t envPipe[256] = {0};
        const DWORD n = GetEnvironmentVariableW(
            L"TAISHEN_TEST_PIPE_NAME", envPipe,
            static_cast<DWORD>(sizeof(envPipe) / sizeof(envPipe[0])));
        if (n > 0 && n < 256) {
            const std::wstring cand(envPipe, n);
            if (cand.rfind(L"\\\\.\\pipe\\taishen-ime-test-", 0) == 0) {
                m_pipeName = cand;
            }
        }
    }
}

CRenderIpcClient::~CRenderIpcClient()
{
    Disconnect();
}

void CRenderIpcClient::Disconnect()
{
    if (m_pipe != INVALID_HANDLE_VALUE) {
        CloseHandle(m_pipe);
        m_pipe = INVALID_HANDLE_VALUE;
    }
    m_dictNotReadyUntil = 0;
    // 断连后立刻撤下本地图与回退标记，保证服务端失联/被杀期间 ClassifyKey 恒 Pass
    m_classifyGraph = nullptr;
    m_classifyGraphGen = 0;
    m_classifyGraphIsa = 0;
    m_classifyGraphHash.clear();
    m_needsSyncClassifyFallback = false;
}

void CRenderIpcClient::ApplyServerStateB64(const std::string& stateB64)
{
    if (stateB64.empty()) {
        return;
    }
    std::vector<uint8_t> decoded;
    if (Base64Decode(stateB64, decoded) && !decoded.empty() &&
        decoded.size() <= kEditStateMaxBytes) {
        m_lastServerStatePostcard = std::move(decoded);
    }
}

void CRenderIpcClient::ApplyGraphPayload(uint16_t serverIsa,
                                         uint16_t graphIsa,
                                         uint64_t graphGen,
                                         const std::string& graphHash,
                                         const std::string& graphB64,
                                         bool isPong)
{
    if (graphB64.empty()) {
        if (!isPong && graphIsa <= EffectiveInterpIsa()) {
            // 普通 key_input 未附带新图时维持既有已装载图
            return;
        }
        m_classifyGraph = nullptr;
        if (serverIsa > EffectiveInterpIsa() || graphIsa > EffectiveInterpIsa()) {
            m_needsSyncClassifyFallback = true;
            m_classifyGraphIsa = (graphIsa > 0) ? graphIsa : serverIsa;
            m_classifyGraphGen = graphGen;
            m_classifyGraphHash = graphHash;
            ForceLog("RenderIpc: server ISA=" + std::to_string(m_classifyGraphIsa) +
                     " exceeds local interp ISA=" + std::to_string(EffectiveInterpIsa()) +
                     " without v1 graph -> sync IPC classify fallback (50ms)");
        } else {
            m_needsSyncClassifyFallback = false;
            m_classifyGraphIsa = 0;
            m_classifyGraphGen = 0;
            m_classifyGraphHash.clear();
        }
        return;
    }

    std::vector<uint8_t> raw;
    if (!Base64Decode(graphB64, raw) || raw.empty()) {
        m_classifyGraph = nullptr;
        m_needsSyncClassifyFallback = false;
        m_classifyGraphIsa = 0;
        m_classifyGraphGen = 0;
        m_classifyGraphHash.clear();
        ForceLog("RenderIpc: corrupt classify.bin base64 -> fail-safe Pass");
        return;
    }

    const uint16_t headerIsa = PeekTscgIsaVersion(raw.data(), raw.size());
    if (graphIsa > EffectiveInterpIsa() || headerIsa > EffectiveInterpIsa()) {
        // 依然过一遍 taishen_interp_load 确认高 ISA 被 fail-closed 拒绝
        (void)taishen_interp_load(raw.data(), raw.size());
        m_classifyGraph = nullptr;
        m_needsSyncClassifyFallback = true;
        m_classifyGraphIsa = (headerIsa > 0) ? headerIsa : graphIsa;
        m_classifyGraphGen = graphGen;
        m_classifyGraphHash = graphHash;
        ForceLog("RenderIpc: unsupported classify.bin ISA=" +
                 std::to_string(m_classifyGraphIsa) +
                 " (local=" + std::to_string(EffectiveInterpIsa()) +
                 ") -> sync IPC classify fallback (50ms)");
        return;
    }

    const TaishenClassifyGraph* loaded = taishen_interp_load(raw.data(), raw.size());
    if (loaded == nullptr) {
        m_classifyGraph = nullptr;
        m_needsSyncClassifyFallback = false;
        m_classifyGraphIsa = 0;
        m_classifyGraphGen = 0;
        m_classifyGraphHash.clear();
        ForceLog("RenderIpc: taishen_interp_load rejected corrupt classify.bin -> fail-safe Pass");
        return;
    }

    m_classifyGraph = loaded;
    m_needsSyncClassifyFallback = false;
    m_classifyGraphIsa = (graphIsa > 0) ? graphIsa : EffectiveInterpIsa();
    m_classifyGraphGen = graphGen;
    m_classifyGraphHash = graphHash;
    DebugLog("RenderIpc: loaded classify.bin isa=" + std::to_string(m_classifyGraphIsa) +
             " gen=" + std::to_string(m_classifyGraphGen) +
             " bytes=" + std::to_string(raw.size()) +
             " hash=" + m_classifyGraphHash);
}

bool CRenderIpcClient::IsInHardBackoff() const
{
    if (m_hardFailUntil == 0) {
        return false;
    }
    return GetTickCount64() < m_hardFailUntil;
}

bool CRenderIpcClient::IsServerDictReady() const
{
    if (m_dictNotReadyUntil == 0) {
        return true;
    }
    return GetTickCount64() >= m_dictNotReadyUntil;
}

bool CRenderIpcClient::TryReconnectIfMismatchDue()
{
    if (!m_protocolMismatch.load()) {
        return true;
    }
    const ULONGLONG now = GetTickCount64();
    if (m_mismatchRetryAfter != 0 && now < m_mismatchRetryAfter) {
        return false;
    }
    return EnsureConnected(false, kMismatchProbeBudgetMs);
}

void CRenderIpcClient::EnsureServerRunning(const std::wstring& dllDir)
{
    if (!dllDir.empty()) {
        m_dllDir = dllDir;
    }
    // 隔离测试管道不触发默认生产服务端自拉起，避免误触真实桌面常驻进程
    if (m_pipeName != ipc::kRenderPipeName) {
        return;
    }
    // V1 硬约束：AppContainer 进程禁止拉起 server（子进程会继承容器令牌）
    if (IsAppContainerProcess() || m_dllDir.empty()) {
        return;
    }
    // 管道已存在或互斥量已被持有 → server 已在运行
    HANDLE hMutex = OpenMutexW(SYNCHRONIZE, FALSE, ipc::kServerMutexName);
    if (hMutex != nullptr) {
        CloseHandle(hMutex);
        return;
    }
    const ULONGLONG now = GetTickCount64();
    if (m_lastSpawnTick != 0 && (now - m_lastSpawnTick) < kSpawnCooldownMs) {
        return;
    }

    // 熔断（P1-2b）：连续拉起后仍连不上，停止重拉
    if (m_spawnStreak >= kMaxSpawnStreak) {
        if (now >= m_circuitOpenUntil) {
            m_circuitOpenUntil = now + kCircuitBackoffMs;
            ForceLog("RenderIpc: server 连续 " + std::to_string(m_spawnStreak) +
                     " 次拉起后仍不可用，熔断 5 分钟（不再重拉）");
        }
        return;
    }

    m_lastSpawnTick = now;

    // 若安装目录 %ProgramFiles%\TaishenIME\taishen_server.exe 存在（V3 uiAccess 版本），
    // 必须走 ShellExecuteW("open")，CreateProcessW 对 uiAccess=true 会返回 740。
    const std::wstring pf64 = GetProgramFiles64Dir();
    if (!pf64.empty()) {
        const std::wstring pfDir = EnsureTrailingSlash(pf64) + L"TaishenIME\\";
        const std::wstring pfExe = pfDir + L"taishen_server.exe";
        const DWORD pfAttrs = GetFileAttributesW(pfExe.c_str());
        if (pfAttrs != INVALID_FILE_ATTRIBUTES &&
            (pfAttrs & FILE_ATTRIBUTE_DIRECTORY) == 0) {
            LaunchServerViaShell(pfExe, pfDir, m_spawnStreak);
            return;
        }
    }

    const std::wstring exePath = m_dllDir + L"taishen_server.exe";
    const DWORD attrs = GetFileAttributesW(exePath.c_str());
    if (attrs == INVALID_FILE_ATTRIBUTES || (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) {
        return;
    }

    STARTUPINFOW si{};
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESHOWWINDOW;
    si.wShowWindow = SW_HIDE;
    PROCESS_INFORMATION pi{};
    std::wstring cmdLine = L"\"" + exePath + L"\"";
    const BOOL ok = CreateProcessW(
        exePath.c_str(),
        &cmdLine[0],
        nullptr,
        nullptr,
        FALSE,
        CREATE_NO_WINDOW | DETACHED_PROCESS,
        nullptr,
        m_dllDir.c_str(),
        &si,
        &pi);
    if (ok) {
        ++m_spawnStreak;
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        DebugLog("RenderIpc: launched taishen_server.exe pid=" + std::to_string(pi.dwProcessId) +
                 " streak=" + std::to_string(m_spawnStreak));
    } else {
        const DWORD err = GetLastError();
        if (err == ERROR_ELEVATION_REQUIRED) {
            LaunchServerViaShell(exePath, m_dllDir, m_spawnStreak);
        } else {
            DebugLog("RenderIpc: failed to launch taishen_server.exe err=" +
                     std::to_string(err));
        }
    }
}

bool CRenderIpcClient::PerformHandshake(HANDLE hPipe, DWORD timeoutMs, ipc::PongInfo& outPong)
{
    if (hPipe == INVALID_HANDLE_VALUE || timeoutMs == 0) {
        return false;
    }
    const ULONGLONG deadline = GetTickCount64() + timeoutMs;
    const DWORD writeMs = (std::min)(kWriteTimeoutMs, ipc::RemainingBudgetMs(deadline));
    if (writeMs == 0 ||
        !ipc::WritePipeFrameTimed(
            hPipe,
            ipc::EncodePingCommand(
                0, GetCurrentProcessId(), EffectiveInterpIsa(), wire::kProtocolVersion),
            writeMs)) {
        return false;
    }
    const DWORD readMs = ipc::RemainingBudgetMs(deadline);
    if (readMs == 0) {
        return false;
    }
    std::string reply;
    if (!ipc::ReadPipeFrameTimed(hPipe, reply, readMs)) {
        return false;
    }
    if (!ipc::DecodePong(reply, outPong)) {
        ForceLog("RenderIpc: invalid handshake reply");
        return false;
    }
    const bool versionMismatch =
        (outPong.version != ipc::kRenderIpcVersion) ||
        (outPong.errorCode == "version_mismatch");
    if (versionMismatch) {
        m_protocolMismatch.store(true);
        const ULONGLONG now = GetTickCount64();
        if (m_lastMismatchLogTick == 0 ||
            (now - m_lastMismatchLogTick) >= kMismatchLogIntervalMs) {
            m_lastMismatchLogTick = now;
            ForceLog("RenderIpc: 协议不兼容：server 与 DLL 版本不一致，重启宿主应用或更新部署 "
                     "(server_v=" + std::to_string(outPong.version) +
                     " dll_v=" + std::to_string(ipc::kRenderIpcVersion) +
                     " code=" + outPong.errorCode + ")");
        }
        return false;
    }
    if (!outPong.ok) {
        ForceLog("RenderIpc: handshake rejected v=" + std::to_string(outPong.version) +
                 " expected=" + std::to_string(ipc::kRenderIpcVersion) +
                 " code=" + outPong.errorCode);
        return false;
    }
    if (outPong.protocolVersion != wire::kProtocolVersion) {
        m_protocolMismatch.store(true);
        const ULONGLONG now = GetTickCount64();
        if (m_lastMismatchLogTick == 0 ||
            (now - m_lastMismatchLogTick) >= kMismatchLogIntervalMs) {
            m_lastMismatchLogTick = now;
            ForceLog("RenderIpc: wire 协议版本不匹配，拒绝进入输入流程 "
                     "(server_proto=" + std::to_string(outPong.protocolVersion) +
                     " dll_proto=" + std::to_string(wire::kProtocolVersion) + ")");
        }
        return false;
    }
    m_protocolMismatch.store(false);
    m_mismatchRetryAfter = 0;
    m_lastMismatchLogTick = 0;
    return true;
}

bool CRenderIpcClient::TryHealVersionMismatch(ULONG serverPid, uint32_t serverVersion)
{
    // 只允许非容器宿主自愈，且严禁杀死高于自身协议版本的新服务端（防止降级攻击/残留 DLL 破坏）
    if (IsAppContainerProcess() || serverPid == 0 || serverPid == GetCurrentProcessId()) {
        return false;
    }
    if (serverVersion == 0 || serverVersion >= ipc::kRenderIpcVersion) {
        return false;
    }
    const ULONGLONG now = GetTickCount64();
    if (m_lastMismatchHealTick != 0 &&
        (now - m_lastMismatchHealTick) < kMismatchHealCooldownMs) {
        return false;
    }
    m_lastMismatchHealTick = now;

    HANDLE hProc = OpenProcess(
        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE,
        FALSE, serverPid);
    if (hProc == nullptr) {
        ForceLog("RenderIpc: mismatch heal OpenProcess failed pid=" +
                 std::to_string(serverPid) + " err=" + std::to_string(GetLastError()));
        return false;
    }

    wchar_t imgBuf[MAX_PATH * 2] = {0};
    DWORD imgLen = static_cast<DWORD>(sizeof(imgBuf) / sizeof(imgBuf[0]));
    const BOOL gotPath = QueryFullProcessImageNameW(hProc, 0, imgBuf, &imgLen);
    const std::wstring exePath = gotPath ? std::wstring(imgBuf, imgLen) : L"";
    if (!gotPath || !IsTrustedServerImagePath(exePath, m_dllDir)) {
        ForceLog("RenderIpc: mismatch heal skipped untrusted pid=" +
                 std::to_string(serverPid));
        CloseHandle(hProc);
        return false;
    }

    ForceLog("RenderIpc: terminating stale taishen_server.exe pid=" +
             std::to_string(serverPid) + " server_v=" + std::to_string(serverVersion) +
             " client_v=" + std::to_string(ipc::kRenderIpcVersion));
    const BOOL termOk = TerminateProcess(hProc, 0);
    if (termOk) {
        WaitForSingleObject(hProc, 500);
    } else {
        ForceLog("RenderIpc: TerminateProcess failed err=" + std::to_string(GetLastError()));
    }
    CloseHandle(hProc);
    if (!termOk) {
        return false;
    }

    m_lastSpawnTick = 0;
    m_lastFailTick = 0;
    m_hardFailUntil = 0;
    m_consecutiveFails = 0;
    EnsureServerRunning(m_dllDir);
    return true;
}

bool CRenderIpcClient::EnsureConnected(bool ignoreBackoff, DWORD budgetMs, bool allowAutoSpawn)
{
    if (m_pipe != INVALID_HANDLE_VALUE) {
        return true;
    }
    if (budgetMs == 0) {
        return false;
    }
    const ULONGLONG now = GetTickCount64();
    if (!ignoreBackoff) {
        if (m_protocolMismatch.load() &&
            m_mismatchRetryAfter != 0 && now < m_mismatchRetryAfter) {
            return false;
        }
        if (m_hardFailUntil != 0 && now < m_hardFailUntil) {
            return false;
        }
    }

    const ULONGLONG deadline = now + budgetMs;
    DWORD lastErr = 0;
    for (int attempt = 0; attempt < 2; ++attempt) {
        // P1-1：重叠模式打开，才能给读写加超时
        HANDLE h = CreateFileW(
            m_pipeName.c_str(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            nullptr,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            nullptr);
        if (h != INVALID_HANDLE_VALUE) {
            ipc::PongInfo pong;
            const DWORD hsBudget = ipc::RemainingBudgetMs(deadline);
            if (!PerformHandshake(h, hsBudget, pong)) {
                ULONG serverPid = 0;
                if (pong.errorCode == "version_mismatch" && pong.version > 0 &&
                    pong.version < ipc::kRenderIpcVersion) {
                    GetNamedPipeServerProcessId(h, &serverPid);
                }
                CloseHandle(h);
                const bool healed = TryHealVersionMismatch(serverPid, pong.version);
                const ULONGLONG failNow = GetTickCount64();
                m_lastFailTick = failNow;
                if (healed) {
                    // 自愈重启旧 server 期间按 50ms 起步快速探活
                    m_consecutiveFails = 1;
                    m_mismatchRetryAfter = 0;
                    m_hardFailUntil = failNow + ComputeReconnectBackoffMs(m_consecutiveFails);
                } else if (m_protocolMismatch.load()) {
                    m_mismatchRetryAfter = failNow + kMismatchReconnectIntervalMs;
                    m_hardFailUntil = failNow + kHardFailBackoffMs;
                } else {
                    ++m_consecutiveFails;
                    m_hardFailUntil = failNow + ComputeReconnectBackoffMs(m_consecutiveFails);
                }
                return false;
            }
            m_pipe = h;
            m_lastPong = pong;
            ApplyGraphPayload(pong.serverIsa, pong.graphIsa, pong.graphGen,
                              pong.graphHash, pong.graphB64, true);
            ApplyServerStateB64(pong.stateB64);
            m_lastFailTick = 0;
            m_hardFailUntil = 0;
            m_consecutiveFails = 0;
            m_dictNotReadyUntil =
                pong.dictReady ? 0 : (GetTickCount64() + kDictNotReadyBackoffMs);
            // 连接并握手成功说明 server 可用，重置熔断计数
            m_spawnStreak = 0;
            m_circuitOpenUntil = 0;
            const std::string msg = "RenderIpc: connected v" +
                                    std::to_string(ipc::kRenderIpcVersion) +
                                    " proto=" + std::to_string(pong.protocolVersion) +
                                    " dictReady=" + (pong.dictReady ? "1" : "0") +
                                    " entries=" + std::to_string(pong.entries) +
                                    " uiAccess=" + (pong.uiAccess ? "1" : "0") +
                                    " band=" + std::to_string(pong.windowBand) +
                                    " build=" + pong.build;
            if (IsAppContainerProcess()) {
                ForceLog(msg);
                if (!pong.uiAccess && pong.windowBand < 2) {
                    ForceLog("RenderIpc(AppContainer): WARN uiAccess server 未生效 (uiAccess=0 band=" +
                             std::to_string(pong.windowBand) + ")，容器内候选窗可能不可见");
                }
            } else {
                DebugLog(msg);
            }
            if (!pong.dictReady) {
                ForceLog("RenderIpc: server dict not ready (dictReady=0 -> 未就绪放行)");
            }
            return true;
        }
        const DWORD err = GetLastError();
        lastErr = err;
        if (err == ERROR_PIPE_BUSY && attempt == 0) {
            const DWORD rem = ipc::RemainingBudgetMs(deadline);
            const DWORD waitMs = (std::min)(kPipeWaitMs, rem);
            if (waitMs > 0 && WaitNamedPipeW(m_pipeName.c_str(), waitMs)) {
                continue;
            }
        }
        if (IsAppContainerProcess()) {
            ForceLog("RenderIpc(AppContainer): connect failed err=" + std::to_string(err));
        } else {
            DebugLog("RenderIpc: connect failed err=" + std::to_string(err));
        }
        break;
    }

    const ULONGLONG failNow = GetTickCount64();
    m_lastFailTick = failNow;
    ++m_consecutiveFails;
    const ULONGLONG backoffMs = ComputeReconnectBackoffMs(m_consecutiveFails);
    m_hardFailUntil = failNow + backoffMs;
    if (m_protocolMismatch.load()) {
        const bool inHealGrace =
            (m_lastMismatchHealTick != 0) &&
            (failNow - m_lastMismatchHealTick) < kHardFailBackoffMs;
        if (!inHealGrace) {
            m_mismatchRetryAfter = failNow + kMismatchReconnectIntervalMs;
            m_hardFailUntil = failNow + kHardFailBackoffMs;
        }
    } else if (allowAutoSpawn && !IsAppContainerProcess() && !m_dllDir.empty() &&
               lastErr == ERROR_FILE_NOT_FOUND) {
        EnsureServerRunning(m_dllDir);
    }
    return false;
}

void CRenderIpcClient::HandleSendFailure(bool alreadyCountedFail)
{
    Disconnect();
    const ULONGLONG now = GetTickCount64();
    m_lastFailTick = now;
    if (m_protocolMismatch.load()) {
        m_hardFailUntil = now + kHardFailBackoffMs;
        if (m_mismatchRetryAfter == 0 || now >= m_mismatchRetryAfter) {
            m_mismatchRetryAfter = now + kMismatchReconnectIntervalMs;
        }
        return;
    }

    if (!alreadyCountedFail) {
        ++m_consecutiveFails;
    }
    const ULONGLONG backoffMs = ComputeReconnectBackoffMs(m_consecutiveFails);
    // V2.1：按 50/150/500/1500/5000 ms 指数短探测退避，避免 5s 黑洞且不阻塞宿主 UI
    m_hardFailUntil = now + backoffMs;

    if (IsAppContainerProcess()) {
        // V1：容器内不能拉起 server，只能留下可见证据
        ForceLog("RenderIpc(AppContainer): send failed, server unreachable (spawn not allowed)");
        return;
    }
    DebugLog("RenderIpc: send failed (fails=" + std::to_string(m_consecutiveFails) +
             " backoffMs=" + std::to_string(backoffMs) + "), relaunching taishen_server.exe");
    m_lastSpawnTick = 0; // 本次失败不受上次拉起冷却限制
    EnsureServerRunning(m_dllDir);
}

bool CRenderIpcClient::SendPayload(const std::string& payload)
{
    if (!EnsureConnected()) {
        return false;
    }
    if (ipc::WritePipeFrameTimed(m_pipe, payload, kWriteTimeoutMs)) {
        return true;
    }
    // 管道断开（例如 server 重启）：清掉旧句柄并立即重连重试一次
    Disconnect();
    bool retryConnected = true;
    if (!m_protocolMismatch.load()) {
        m_lastFailTick = 0;
        m_hardFailUntil = 0;
        retryConnected = EnsureConnected(true);
        if (retryConnected && ipc::WritePipeFrameTimed(m_pipe, payload, kWriteTimeoutMs)) {
            return true;
        }
    }
    HandleSendFailure(!retryConnected && !m_protocolMismatch.load());
    return false;
}

bool CRenderIpcClient::SendShow(const ipc::RenderCommand& cmd)
{
    return SendPayload(ipc::EncodeShowCommand(cmd));
}

bool CRenderIpcClient::SendMove(uint64_t sessionId, const RECT& caret)
{
    return SendPayload(ipc::EncodeMoveCommand(sessionId, caret));
}

bool CRenderIpcClient::SendHide(uint64_t sessionId)
{
    // 未连上 server 时 hide 无需触发连接重试
    if (m_pipe == INVALID_HANDLE_VALUE) {
        return false;
    }
    return SendPayload(ipc::EncodeHideCommand(sessionId));
}

bool CRenderIpcClient::SendReloadConfig()
{
    if (m_pipe == INVALID_HANDLE_VALUE) {
        if (!EnsureConnected(true, 30, false)) {
            return false;
        }
    }
    return SendPayload(ipc::EncodeReloadCommand());
}

bool CRenderIpcClient::SendControlCommand(const std::string& payload,
                                          ipc::AckReply& outAck,
                                          DWORD budgetMs)
{
    if (budgetMs == 0) {
        return false;
    }
    const ULONGLONG deadline = GetTickCount64() + budgetMs;
    for (int attempt = 0; attempt < 2; ++attempt) {
        const bool wasConnected = (m_pipe != INVALID_HANDLE_VALUE);
        const DWORD connBudget = ipc::RemainingBudgetMs(deadline);
        if (connBudget == 0 || !EnsureConnected(true, connBudget, false)) {
            return false;
        }
        const DWORD writeBudget = (std::min)(kWriteTimeoutMs, ipc::RemainingBudgetMs(deadline));
        if (writeBudget == 0 || !ipc::WritePipeFrameTimed(m_pipe, payload, writeBudget)) {
            Disconnect();
            if (attempt == 0 && wasConnected && !m_protocolMismatch.load() &&
                ipc::RemainingBudgetMs(deadline) >= 15) {
                continue;
            }
            return false;
        }
        const DWORD readBudget = ipc::RemainingBudgetMs(deadline);
        std::string reply;
        if (readBudget == 0 || !ipc::ReadPipeFrameTimed(m_pipe, reply, readBudget)) {
            Disconnect();
            return false;
        }
        if (!ipc::DecodeAck(reply, outAck) || !outAck.ok) {
            Disconnect();
            return false;
        }
        return true;
    }
    return false;
}

bool CRenderIpcClient::SendOpenSettings(int tabIndex, DWORD budgetMs)
{
    ipc::AckReply ack;
    return SendControlCommand(
        ipc::EncodeOpenSettingsCommand(tabIndex, GetCurrentProcessId()),
        ack,
        budgetMs);
}

bool CRenderIpcClient::SendToggleVoice(bool* outListening, DWORD budgetMs)
{
    ipc::AckReply ack;
    if (!SendControlCommand(
            ipc::EncodeToggleVoiceCommand(GetCurrentProcessId()),
            ack,
            budgetMs)) {
        return false;
    }
    if (outListening != nullptr) {
        *outListening = ack.listening;
    }
    return true;
}

bool CRenderIpcClient::SendFocusState(const ipc::FocusStateMessage& msg, bool allowConnect)
{
    if (m_pipe == INVALID_HANDLE_VALUE) {
        if (!allowConnect || !EnsureConnected(false, 20, false)) {
            return false;
        }
    }
    ipc::FocusStateMessage out = msg;
    if (out.hostPid == 0) {
        out.hostPid = GetCurrentProcessId();
    }
    if (out.threadId == 0) {
        out.threadId = GetCurrentThreadId();
    }
    if (ipc::WritePipeFrameTimed(m_pipe, ipc::EncodeFocusState(out), kWriteTimeoutMs)) {
        return true;
    }
    Disconnect();
    return false;
}

bool CRenderIpcClient::SendShowLangBarMenu(const ipc::LangBarMenuRequest& req, DWORD budgetMs)
{
    ipc::LangBarMenuRequest out = req;
    if (out.hostPid == 0) {
        out.hostPid = GetCurrentProcessId();
    }
    if (out.threadId == 0) {
        out.threadId = GetCurrentThreadId();
    }
    ipc::AckReply ack;
    return SendControlCommand(ipc::EncodeShowLangBarMenu(out), ack, budgetMs);
}

bool CRenderIpcClient::SendKeyInput(const ipc::KeyInputRequest& req,
                                    ipc::CandidateListResponse& outResp,
                                    DWORD budgetMs)
{
    const ULONGLONG deadline = GetTickCount64() + budgetMs;

    for (int attempt = 0; attempt < 2; ++attempt) {
        const bool wasConnected = (m_pipe != INVALID_HANDLE_VALUE);
        const DWORD connBudget = ipc::RemainingBudgetMs(deadline);
        if (connBudget == 0 || !EnsureConnected(attempt > 0, connBudget)) {
            return false;
        }
        // F1：之前连上时若 dictReady=0，窗口到期重探一次，确保词库就绪后可自动恢复
        if (!m_lastPong.dictReady && m_dictNotReadyUntil != 0 &&
            GetTickCount64() >= m_dictNotReadyUntil) {
            ipc::PongInfo refreshed;
            const DWORD hsBudget = ipc::RemainingBudgetMs(deadline);
            if (hsBudget == 0 || !PerformHandshake(m_pipe, hsBudget, refreshed)) {
                if (attempt == 0 && wasConnected && !m_protocolMismatch.load() &&
                    ipc::RemainingBudgetMs(deadline) >= 15) {
                    Disconnect();
                    m_lastFailTick = 0;
                    m_hardFailUntil = 0;
                    continue;
                }
                HandleSendFailure();
                return false;
            }
            m_lastPong = refreshed;
            ApplyGraphPayload(refreshed.serverIsa, refreshed.graphIsa, refreshed.graphGen,
                              refreshed.graphHash, refreshed.graphB64, true);
            ApplyServerStateB64(refreshed.stateB64);
            m_dictNotReadyUntil =
                refreshed.dictReady ? 0 : (GetTickCount64() + kDictNotReadyBackoffMs);
        }
        ipc::KeyInputRequest wiredReq = req;
        if (wiredReq.graphGen == 0) {
            wiredReq.graphGen = m_classifyGraphGen;
        }
        const std::string payload = ipc::EncodeKeyInput(wiredReq);
        const DWORD writeBudget = (std::min)(kWriteTimeoutMs, ipc::RemainingBudgetMs(deadline));
        if (writeBudget == 0 || !ipc::WritePipeFrameTimed(m_pipe, payload, writeBudget)) {
            if (attempt == 0 && wasConnected && ipc::RemainingBudgetMs(deadline) >= 15) {
                Disconnect();
                m_lastFailTick = 0;
                m_hardFailUntil = 0;
                continue;
            }
            HandleSendFailure();
            return false;
        }

        const DWORD readBudget = ipc::RemainingBudgetMs(deadline);
        std::string reply;
        if (readBudget == 0 || !ipc::ReadPipeFrameTimed(m_pipe, reply, readBudget)) {
            ForceLog("RenderIpc: KeyInput read timeout/fail seq=" + std::to_string(req.seq));
            HandleSendFailure();
            return false;
        }

        if (!ipc::DecodeCandidateList(reply, outResp)) {
            uint32_t ver = 0;
            std::string op;
            if (ipc::PeekEnvelope(reply, ver, op)) {
                ForceLog("RenderIpc: unexpected KeyInput reply v=" + std::to_string(ver) +
                         " op=" + op);
            } else {
                ForceLog("RenderIpc: malformed KeyInput reply");
            }
            HandleSendFailure();
            return false;
        }
        if (outResp.seq != req.seq || outResp.sessionId != req.sessionId) {
            ForceLog("RenderIpc: seq/sid mismatch expected=(" + std::to_string(req.seq) + "," +
                     std::to_string(req.sessionId) + ") got=(" + std::to_string(outResp.seq) +
                     "," + std::to_string(outResp.sessionId) + ")");
            HandleSendFailure();
            return false;
        }
        ApplyServerStateB64(outResp.stateB64);
        UpdateSpecFrames(outResp); // S4-2c-2b：缓存本回包投机三元组（空串 → 清缓存）
        if (!outResp.graphB64.empty() || outResp.graphIsa > EffectiveInterpIsa()) {
            ApplyGraphPayload(m_lastPong.serverIsa, outResp.graphIsa, outResp.graphGen,
                              outResp.graphHash, outResp.graphB64, false);
        }
        if (outResp.eaten && !m_lastPong.dictReady) {
            m_lastPong.dictReady = true;
            m_dictNotReadyUntil = 0;
        }
        return true;
    }

    return false;
}

bool CRenderIpcClient::SendCommit(const ipc::CommitRequest& req)
{
    return SendPayload(ipc::EncodeCommit(req));
}

bool CRenderIpcClient::SendReconvert(const ipc::ReconvertRequest& req,
                                     ipc::ReconvertResponse& outResp,
                                     DWORD budgetMs)
{
    outResp = ipc::ReconvertResponse{};
    if (budgetMs == 0) {
        return false;
    }
    const ULONGLONG deadline = GetTickCount64() + budgetMs;
    const std::string payload = ipc::EncodeReconvertRequest(req);
    for (int attempt = 0; attempt < 2; ++attempt) {
        const bool wasConnected = (m_pipe != INVALID_HANDLE_VALUE);
        const DWORD connBudget = ipc::RemainingBudgetMs(deadline);
        if (connBudget == 0 || !EnsureConnected(false, connBudget, false)) {
            return false;
        }
        const DWORD writeBudget = (std::min)(kWriteTimeoutMs, ipc::RemainingBudgetMs(deadline));
        if (writeBudget == 0 || !ipc::WritePipeFrameTimed(m_pipe, payload, writeBudget)) {
            Disconnect();
            if (attempt == 0 && wasConnected && !m_protocolMismatch.load() &&
                ipc::RemainingBudgetMs(deadline) >= 15) {
                continue;
            }
            return false;
        }
        const DWORD readBudget = ipc::RemainingBudgetMs(deadline);
        std::string reply;
        if (readBudget == 0 || !ipc::ReadPipeFrameTimed(m_pipe, reply, readBudget)) {
            Disconnect();
            return false;
        }
        if (!ipc::DecodeReconvertResponse(reply, outResp)) {
            Disconnect();
            return false;
        }
        return outResp.ok;
    }
    return false;
}

bool CRenderIpcClient::Ping()
{
    // 健康检查：忽略退避，供冒烟测试在 server 启动窗口期内重试（不触发自拉起）
    if (!EnsureConnected(true, kReadTimeoutMs, false)) {
        return false;
    }
    ipc::PongInfo pong;
    if (!PerformHandshake(m_pipe, kReadTimeoutMs, pong)) {
        Disconnect();
        const ULONGLONG now = GetTickCount64();
        m_lastFailTick = now;
        if (m_protocolMismatch.load()) {
            m_mismatchRetryAfter = now + kMismatchReconnectIntervalMs;
            m_hardFailUntil = now + kHardFailBackoffMs;
        } else {
            ++m_consecutiveFails;
            m_hardFailUntil = now + ComputeReconnectBackoffMs(m_consecutiveFails);
        }
        return false;
    }
    m_lastPong = pong;
    ApplyGraphPayload(pong.serverIsa, pong.graphIsa, pong.graphGen,
                      pong.graphHash, pong.graphB64, true);
    ApplyServerStateB64(pong.stateB64);
    m_consecutiveFails = 0;
    m_lastFailTick = 0;
    m_hardFailUntil = 0;
    m_dictNotReadyUntil = pong.dictReady ? 0 : (GetTickCount64() + kDictNotReadyBackoffMs);
    return true;
}

bool CRenderIpcClient::RefreshClassifyGraph(DWORD budgetMs)
{
    if (budgetMs == 0) {
        return false;
    }
    const ULONGLONG deadline = GetTickCount64() + budgetMs;
    const bool wasConnected = (m_pipe != INVALID_HANDLE_VALUE);
    if (!wasConnected) {
        return EnsureConnected(false, budgetMs, false);
    }
    ipc::PongInfo pong;
    const DWORD rem = ipc::RemainingBudgetMs(deadline);
    if (rem == 0 || !PerformHandshake(m_pipe, rem, pong)) {
        HandleSendFailure();
        return false;
    }
    m_lastPong = pong;
    ApplyGraphPayload(pong.serverIsa, pong.graphIsa, pong.graphGen,
                      pong.graphHash, pong.graphB64, true);
    ApplyServerStateB64(pong.stateB64);
    m_dictNotReadyUntil = pong.dictReady ? 0 : (GetTickCount64() + kDictNotReadyBackoffMs);
    return true;
}

bool CRenderIpcClient::SendClassifySync(uint64_t sessionId,
                                        uint32_t code,
                                        uint32_t mods,
                                        uint32_t caps,
                                        const uint8_t* stateBytes,
                                        size_t stateLen,
                                        uint8_t& outVerdict,
                                        std::vector<uint8_t>* outIntent,
                                        DWORD budgetMs)
{
    outVerdict = kKeyVerdictPass;
    if (stateBytes == nullptr || stateLen == 0 || stateLen > kEditStateMaxBytes || budgetMs == 0) {
        return false;
    }
    // S0.5-6 硬预算：同步 classify 往返严格不超过 50ms，超时一律 Pass
    const DWORD effectiveBudget = (std::min)(budgetMs, static_cast<DWORD>(50));
    const ULONGLONG deadline = GetTickCount64() + effectiveBudget;
    if (m_pipe == INVALID_HANDLE_VALUE) {
        const DWORD connBudget = ipc::RemainingBudgetMs(deadline);
        if (connBudget == 0 || !EnsureConnected(false, connBudget, false)) {
            return false;
        }
    }

    ipc::ClassifyRequest req;
    req.sessionId = sessionId;
    req.hostPid = GetCurrentProcessId();
    req.code = code;
    req.mods = mods;
    req.caps = caps;
    req.stateB64 = Base64Encode(stateBytes, stateLen);
    const std::string payload = ipc::EncodeClassifyRequest(req);

    const DWORD writeBudget = (std::min)(kWriteTimeoutMs, ipc::RemainingBudgetMs(deadline));
    if (writeBudget == 0 || !ipc::WritePipeFrameTimed(m_pipe, payload, writeBudget)) {
        ForceLog("RenderIpc: sync classify write timeout/fail -> Pass");
        HandleSendFailure();
        return false;
    }

    const DWORD readBudget = ipc::RemainingBudgetMs(deadline);
    std::string reply;
    if (readBudget == 0 || !ipc::ReadPipeFrameTimed(m_pipe, reply, readBudget)) {
        ForceLog("RenderIpc: sync classify read timeout (" +
                 std::to_string(effectiveBudget) + "ms) -> Pass");
        HandleSendFailure();
        return false;
    }

    ipc::ClassifyResponse resp;
    if (!ipc::DecodeClassifyResponse(reply, resp) || !resp.ok) {
        ForceLog("RenderIpc: sync classify invalid reply -> Pass");
        HandleSendFailure();
        return false;
    }

    outVerdict = (resp.verdict <= kKeyVerdictEatAndStep) ? resp.verdict : kKeyVerdictPass;
    if (outIntent != nullptr && !resp.intentB64.empty()) {
        std::vector<uint8_t> decodedIntent;
        if (Base64Decode(resp.intentB64, decodedIntent)) {
            *outIntent = std::move(decodedIntent);
        }
    }
    return true;
}

uint8_t CRenderIpcClient::ClassifyKey(const EditStateCache& state,
                                      uint32_t code,
                                      uint32_t mods,
                                      uint32_t caps,
                                      uint64_t sessionId,
                                      std::vector<uint8_t>* outIntent,
                                      DWORD syncBudgetMs)
{
    if (outIntent != nullptr) {
        outIntent->clear();
    }
    // N11 硬规则：安全/密码输入框绝对不吞键
    if (state.IsSecure()) {
        return kKeyVerdictPass;
    }
    if (m_protocolMismatch.load() || IsInHardBackoff()) {
        return kKeyVerdictPass;
    }
    if (m_pipe == INVALID_HANDLE_VALUE) {
        if (!EnsureConnected(false, 25)) {
            return kKeyVerdictPass;
        }
    } else {
        // 非阻塞探活（~微秒级）：服务端被杀时立刻感知 ERROR_BROKEN_PIPE 并对首键就 Pass
        DWORD avail = 0;
        if (!PeekNamedPipe(m_pipe, nullptr, 0, nullptr, &avail, nullptr)) {
            HandleSendFailure();
            return kKeyVerdictPass;
        }
        // F1：词库未就绪时窗口到期自动重探一次，未就绪前不吞键
        if (!m_lastPong.dictReady && m_dictNotReadyUntil != 0 &&
            GetTickCount64() >= m_dictNotReadyUntil) {
            RefreshClassifyGraph(25);
        }
    }
    if (!m_lastPong.dictReady) {
        return kKeyVerdictPass;
    }

    uint8_t stateBuf[kEditStateMaxBytes];
    const size_t stateLen = EncodeEditStatePostcard(state, stateBuf, sizeof(stateBuf));
    if (stateLen == 0) {
        return kKeyVerdictPass;
    }

    // 正常快路径：本地冻结解释器（零 IPC、零堆分配）
    if (m_classifyGraph != nullptr && !m_needsSyncClassifyFallback) {
        uint8_t intentBuf[256] = {0};
        size_t intentLen = 0;
        const uint8_t verdict = taishen_interp_key(
            m_classifyGraph,
            stateBuf,
            stateLen,
            code,
            mods,
            caps,
            intentBuf,
            sizeof(intentBuf),
            &intentLen);
        if (outIntent != nullptr && intentLen > 0 && intentLen <= sizeof(intentBuf)) {
            outIntent->assign(intentBuf, intentBuf + intentLen);
        }
        return verdict;
    }

    // S0.5-6 回退路径：服务端 ISA 超出本地且无 N-1 降级图 → 50ms 同步 IPC classify，超时恒 Pass
    if (m_needsSyncClassifyFallback) {
        uint8_t verdict = kKeyVerdictPass;
        if (!SendClassifySync(sessionId, code, mods, caps, stateBuf, stateLen,
                              verdict, outIntent, syncBudgetMs)) {
            return kKeyVerdictPass;
        }
        return verdict;
    }

    // 未下发图或畸形图被拒 → fail-safe 恒 Pass
    return kKeyVerdictPass;
}

} // namespace taishen
