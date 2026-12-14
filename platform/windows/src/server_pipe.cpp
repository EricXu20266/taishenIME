/// 泰深输入法进程外服务端 — 命名管道与连接生命周期
///
/// 职责：
///   1. 以受限 DACL 创建 `\\.\pipe\taishen-ime-render` 实例（含 AppContainer 客户端）；
///   2. 连接上限保护 + 首帧/中帧超时读帧；
///   3. 按 op 分发请求：ping / key_input / commit / host_consumed / open_settings /
///      toggle_voice / focus_state / show_langbar_menu / reconvert / 渲染指令；
///   4. 连接断开时回收引擎会话并通知 UI 线程隐藏候选窗。

#include "server_state.h"

#include <sddl.h>

#include <fstream>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include "config_reader.h"
#include "debug_log.h"
#include "render_ipc.h"
#include "runtime_bridge.h"
#include "server_reconvert.h"
#include "settings_dialog.h"
#include "voice_manager.h"

namespace taishen {
namespace server {

void PostHideForSession(ServerState* st, uint64_t sid, uint32_t ownerPid)
{
    if (st->msgHwnd == nullptr || sid == 0) {
        return;
    }
    auto cmd = std::make_unique<taishen::ipc::RenderCommand>();
    cmd->op = taishen::ipc::RenderOp::Hide;
    cmd->sessionId = sid;
    cmd->hostPid = ownerPid;
    if (PostMessageW(st->msgHwnd, WM_APP_RENDER_CMD, 0, reinterpret_cast<LPARAM>(cmd.get()))) {
        cmd.release();
    }
}

bool IsHostPidForegroundEligible(uint32_t hostPid, DWORD* outFgPid)
{
    if (outFgPid != nullptr) {
        *outFgPid = 0;
    }
    if (hostPid == 0) {
        return false;
    }
    const HWND fg = GetForegroundWindow();
    if (fg == nullptr) {
        // 无前景窗口（无头测试桌面/锁屏切换瞬间）放行
        return true;
    }
    DWORD fgPid = 0;
    GetWindowThreadProcessId(fg, &fgPid);
    if (outFgPid != nullptr) {
        *outFgPid = fgPid;
    }
    if (fgPid == hostPid) {
        return true;
    }
    const HWND rootOwner = GetAncestor(fg, GA_ROOTOWNER);
    if (rootOwner != nullptr && rootOwner != fg) {
        DWORD roPid = 0;
        GetWindowThreadProcessId(rootOwner, &roPid);
        if (roPid == hostPid) {
            return true;
        }
    }
    GUITHREADINFO gti{};
    gti.cbSize = sizeof(gti);
    if (GetGUIThreadInfo(0, &gti)) {
        auto matchesHwndPid = [hostPid](HWND hw) -> bool {
            if (hw == nullptr) {
                return false;
            }
            DWORD p = 0;
            GetWindowThreadProcessId(hw, &p);
            return p == hostPid;
        };
        if (matchesHwndPid(gti.hwndFocus) ||
            matchesHwndPid(gti.hwndActive) ||
            matchesHwndPid(gti.hwndCaret)) {
            return true;
        }
    }
    struct ChildSearch {
        uint32_t hostPid;
        bool matched;
    } search{hostPid, false};
    EnumChildWindows(
        fg,
        [](HWND child, LPARAM lp) -> BOOL {
            auto* s = reinterpret_cast<ChildSearch*>(lp);
            DWORD childPid = 0;
            GetWindowThreadProcessId(child, &childPid);
            if (childPid == s->hostPid) {
                s->matched = true;
                return FALSE;
            }
            return TRUE;
        },
        reinterpret_cast<LPARAM>(&search));
    return search.matched;
}

bool ReadServerPipeFrame(HANDLE hPipe,
                         std::string& outPayload,
                         bool isFirstFrame,
                         const std::atomic<bool>& shuttingDown)
{
    uint32_t len = 0;
    if (isFirstFrame) {
        if (!taishen::ipc::ReadPipeExactTimed(hPipe, &len, 4, kFirstFrameTimeoutMs)) {
            return false;
        }
    } else {
        HANDLE hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (hEvent == nullptr) {
            return false;
        }
        OVERLAPPED ov{};
        ov.hEvent = hEvent;
        DWORD got = 0;
        bool ok = false;
        const BOOL issued = ReadFile(hPipe, &len, 4, nullptr, &ov);
        if (issued != FALSE) {
            got = static_cast<DWORD>(ov.InternalHigh);
            ok = (got > 0);
        } else if (GetLastError() == ERROR_IO_PENDING) {
            while (true) {
                const DWORD wait = WaitForSingleObject(hEvent, 500);
                if (wait == WAIT_OBJECT_0) {
                    ok = GetOverlappedResult(hPipe, &ov, &got, FALSE) && (got > 0);
                    break;
                }
                if (wait != WAIT_TIMEOUT || shuttingDown.load()) {
                    if (CancelIoEx(hPipe, &ov) || GetLastError() == ERROR_NOT_FOUND) {
                        DWORD dummy = 0;
                        GetOverlappedResult(hPipe, &ov, &dummy, TRUE);
                    }
                    ok = false;
                    break;
                }
            }
        }
        CloseHandle(hEvent);
        if (!ok) {
            return false;
        }
        if (got < 4) {
            BYTE* dst = reinterpret_cast<BYTE*>(&len) + got;
            if (!taishen::ipc::ReadPipeExactTimed(hPipe, dst, 4 - got, kMidFrameTimeoutMs)) {
                return false;
            }
        }
    }
    if (len == 0 || len > taishen::ipc::kMaxFrameBytes) {
        return false;
    }
    outPayload.resize(len);
    return taishen::ipc::ReadPipeExactTimed(hPipe, &outPayload[0], len, kMidFrameTimeoutMs);
}

void HandleClientConnection(HANDLE hPipe, ServerState* st)
{
    struct ConnGuard {
        std::atomic<int>& counter;
        explicit ConnGuard(std::atomic<int>& c) : counter(c) {}
        ~ConnGuard() { counter.fetch_sub(1); }
    } connGuard(st->activeConnections);

    ULONG clientPid = 0;
    if (!GetNamedPipeClientProcessId(hPipe, &clientPid) || clientPid == 0) {
        taishen::ForceLog("taishen_server: GetNamedPipeClientProcessId failed err=" +
                          std::to_string(GetLastError()));
        CloseHandle(hPipe);
        return;
    }

    std::string payload;
    uint64_t connLastSid = 0;
    uint32_t connLastTid = 0;
    uint32_t connVersion = 0;
    uint16_t connClientIsa = 1;
    bool isFirstFrame = true;

    while (!st->shuttingDown.load()) {
        if (!ReadServerPipeFrame(hPipe, payload, isFirstFrame, st->shuttingDown)) {
            break;
        }
        isFirstFrame = false;

        uint32_t ver = 0;
        std::string op;
        if (!taishen::ipc::PeekEnvelope(payload, ver, op)) {
            taishen::ForceLog("taishen_server: malformed IPC envelope clientPid=" +
                              std::to_string(clientPid));
            break;
        }
        if (!taishen::ipc::IsSupportedIpcVersion(ver) ||
            (connVersion != 0 && ver != connVersion)) {
            taishen::ForceLog("taishen_server: protocol version mismatch got=" +
                              std::to_string(ver) + " expected=" +
                              std::to_string(connVersion != 0 ? connVersion
                                                              : taishen::ipc::kRenderIpcVersion) +
                              " op=" + op + " clientPid=" + std::to_string(clientPid));
            taishen::ipc::WritePipeFrameTimed(
                hPipe, taishen::ipc::EncodeVersionErrorReply(ver), kServerWriteTimeoutMs);
            break;
        }
        if (connVersion == 0) {
            connVersion = ver;
            if (connVersion < taishen::ipc::kRenderIpcVersion) {
                LogRateLimited(
                    st->lastCompatClientLogTick,
                    "taishen_server: accepted legacy IPC client v" +
                        std::to_string(connVersion) + " (server v" +
                        std::to_string(taishen::ipc::kRenderIpcVersion) +
                        ") clientPid=" + std::to_string(clientPid));
            }
        }

        if (op == "ping") {
            taishen::ipc::RenderCommand pingCmd;
            if (!taishen::ipc::DecodeCommand(payload, pingCmd)) {
                taishen::ForceLog("taishen_server: invalid ping payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (pingCmd.hostPid != 0 && pingCmd.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on ping claimed=" +
                                  std::to_string(pingCmd.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            const auto ds = taishen::rt::QueryDictStatus();
            const uint32_t serverProto =
                (st->testIsolatedMode && st->hasTestProtocolVersion)
                    ? st->testProtocolVersion
                    : taishen::rt::QueryProtocolVersion();
            if (connVersion >= 4 && pingCmd.protocolVersion != 0 &&
                pingCmd.protocolVersion != serverProto) {
                taishen::ForceLog(
                    "taishen_server: wire protocolVersion mismatch client_proto=" +
                    std::to_string(pingCmd.protocolVersion) +
                    " server_proto=" + std::to_string(serverProto) +
                    " clientPid=" + std::to_string(clientPid));
            }
            uint16_t serverIsa = 0;
            uint16_t graphIsa = 0;
            uint64_t graphGen = 0;
            std::string graphHash;
            std::string graphB64;
            std::string stateB64;
            if (connVersion >= 4) {
                connClientIsa = (pingCmd.interpIsa > 0) ? pingCmd.interpIsa : 1;
                SelectGraphForClient(
                    *st, connClientIsa, serverIsa, graphIsa, graphGen, graphHash, graphB64);
                stateB64 = BuildInitialEditStateB64(*st);
            }
            const std::string reply = taishen::ipc::EncodePongReply(
                ds.ready,
                static_cast<int>(ds.entryCount),
                !ds.buildId.empty() ? ds.buildId : std::string("unknown"),
                IsCurrentProcessUiAccess(),
                st->windowBand.load(),
                st->curTraditional.load(),
                st->curShuangpin.load(),
                connVersion,
                st->curAsciiPunct.load(),
                st->curToolbarEnabled.load(),
                serverIsa,
                graphIsa,
                graphGen,
                graphHash,
                graphB64,
                stateB64,
                serverProto,
                st->intentPathCount.load(std::memory_order_relaxed),
                st->legacyPathCount.load(std::memory_order_relaxed));
            if (!taishen::ipc::WritePipeFrameTimed(hPipe, reply, kServerWriteTimeoutMs)) {
                break;
            }
            continue;
        }

        if (op == "classify") {
            taishen::ipc::ClassifyRequest clsReq;
            if (!taishen::ipc::DecodeClassifyRequest(payload, clsReq)) {
                taishen::ForceLog("taishen_server: invalid classify payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (clsReq.hostPid != 0 && clsReq.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on classify claimed=" +
                                  std::to_string(clsReq.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            taishen::ipc::ClassifyResponse clsResp;
            HandleServerClassify(*st, clsReq, clsResp);
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeClassifyResponse(clsResp, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            continue;
        }

        if (op == "key_input") {
            taishen::ipc::KeyInputRequest req;
            if (!taishen::ipc::DecodeKeyInput(payload, req)) {
                taishen::ForceLog("taishen_server: invalid key_input payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (req.hostPid == 0 || req.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on key_input claimed=" +
                                  std::to_string(req.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            connLastSid = req.sessionId;
            taishen::ipc::CandidateListResponse resp;
            const auto ds = taishen::rt::QueryDictStatus();
            if (!ds.ready) {
                LogRateLimited(
                    st->lastDictNotReadyLogTick,
                    "taishen_server: key_input passthrough (dict not ready, 未就绪放行, status=" +
                        std::to_string(ds.loadStatus) + ")");
                resp.seq = req.seq;
                resp.sessionId = req.sessionId;
                resp.eaten = false;
                if (connVersion >= 4) {
                    resp.stateB64 = BuildInitialEditStateB64(*st);
                }
            } else {
                std::lock_guard<std::mutex> lock(st->engineMutex);
                ProcessServerKeyInputLocked(*st, req, resp);
            }
            if (connVersion >= 4) {
                uint64_t curGen = 0;
                {
                    std::lock_guard<std::mutex> lock(st->classifyMutex);
                    curGen = st->classifyGraphGen;
                }
                if (curGen > 0 && req.graphGen != curGen) {
                    uint16_t dummyServerIsa = 0;
                    SelectGraphForClient(
                        *st,
                        connClientIsa,
                        dummyServerIsa,
                        resp.graphIsa,
                        resp.graphGen,
                        resp.graphHash,
                        resp.graphB64);
                }
            }
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeCandidateList(resp, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (st->msgHwnd != nullptr) {
                PostMessageW(st->msgHwnd, WM_APP_HOST_KEY_ACTIVITY,
                             static_cast<WPARAM>(req.hostPid),
                             req.asciiMode ? 1 : 0);
            }
            continue;
        }

        // B1/F5：光标周围文本反向同步——透传事实交 core::step 更新 punct 状态，回权威 stateB64。
        if (op == "surrounding_sync") {
            taishen::ipc::SurroundingSyncRequest syncReq;
            if (!taishen::ipc::DecodeSurroundingSync(payload, syncReq)) {
                taishen::ForceLog("taishen_server: invalid surrounding_sync payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (syncReq.hostPid != 0 && syncReq.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on surrounding_sync claimed=" +
                                  std::to_string(syncReq.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            connLastSid = syncReq.sessionId;
            taishen::ipc::CandidateListResponse syncResp;
            {
                std::lock_guard<std::mutex> lock(st->engineMutex);
                HandleServerSurroundingSync(*st, syncReq, syncResp);
            }
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeCandidateList(syncResp, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            continue;
        }

        if (op == "commit") {
            taishen::ipc::CommitRequest commitReq;
            if (!taishen::ipc::DecodeCommit(payload, commitReq)) {
                taishen::ForceLog("taishen_server: invalid commit payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (commitReq.hostPid == 0 || commitReq.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on commit claimed=" +
                                  std::to_string(commitReq.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            connLastSid = commitReq.sessionId;
            HandleServerCommit(*st, commitReq);
            continue;
        }

        if (op == "host_consumed") {
            taishen::ipc::HostConsumedRequest hcReq;
            if (!taishen::ipc::DecodeHostConsumed(payload, hcReq)) {
                taishen::ForceLog("taishen_server: invalid host_consumed payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (hcReq.hostPid == 0 || hcReq.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on host_consumed claimed=" +
                                  std::to_string(hcReq.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            connLastSid = hcReq.sessionId;
            // Why: 必须回包——宿主只有拿到 CandidateListResponse 才知道命中后上屏了什么；
            // 静默 continue 会让投机命中退化成丢键（commit 的 fire-and-forget 不适用：
            // 那条路径宿主自带词面，本路径最终态只在 runtime 侧）。
            taishen::ipc::CandidateListResponse consumedResp;
            const auto cds = taishen::rt::QueryDictStatus();
            if (!cds.ready) {
                consumedResp.seq = hcReq.seq;
                consumedResp.sessionId = hcReq.sessionId;
                consumedResp.eaten = false;
                if (connVersion >= 4) {
                    consumedResp.stateB64 = BuildInitialEditStateB64(*st);
                }
            } else {
                HandleServerHostConsumed(*st, hcReq, consumedResp);
            }
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeCandidateList(consumedResp, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            continue;
        }

        if (op == "open_settings") {
            taishen::ipc::RenderCommand openCmd;
            if (!taishen::ipc::DecodeCommand(payload, openCmd)) {
                taishen::ForceLog("taishen_server: invalid open_settings payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (openCmd.hostPid != 0 && openCmd.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on open_settings claimed=" +
                                  std::to_string(openCmd.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            const bool allowSpawn = !st->shuttingDown.load();
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeAckReply(allowSpawn, false, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (allowSpawn) {
                const std::wstring cfgDir = st->configDir;
                const int tab = openCmd.tabIndex;
                std::thread([cfgDir, tab]() {
                    try {
                        // P1-4：按 config.ini 的 settings_ui 分流。
                        // 读不到 / 非法值 / 拉起失败一律回落 legacy，不让用户点了没反应。
                        auto trim = [](const std::string& s) {
                            size_t begin = 0;
                            size_t end = s.size();
                            while (begin < end && (s[begin] == ' ' || s[begin] == '\t' ||
                                                   s[begin] == '\r')) {
                                ++begin;
                            }
                            while (end > begin && (s[end - 1] == ' ' || s[end - 1] == '\t' ||
                                                   s[end - 1] == '\r')) {
                                --end;
                            }
                            return s.substr(begin, end - begin);
                        };
                        auto readSettingsUi = [&trim](const std::wstring& dir) -> std::string {
                            const std::wstring path = taishen::ResolveConfigPath(dir);
                            std::ifstream file(path, std::ios::binary);
                            if (!file.is_open()) {
                                return "legacy";
                            }
                            std::string value = "legacy";
                            std::string line;
                            while (std::getline(file, line)) {
                                const std::string row = trim(line);
                                if (row.empty() || row[0] == '#') {
                                    continue;
                                }
                                const size_t eq = row.find('=');
                                if (eq == std::string::npos) {
                                    continue;
                                }
                                if (trim(row.substr(0, eq)) == "settings_ui") {
                                    value = trim(row.substr(eq + 1));
                                }
                            }
                            return value == "nsh" ? "nsh" : "legacy";
                        };
                        auto launchNshSettings = []() -> bool {
                            // server 与 taishen_settings.exe 同目录：按自身模块路径推导，
                            // 不写死安装路径。
                            wchar_t exePath[MAX_PATH] = {0};
                            if (GetModuleFileNameW(nullptr, exePath, MAX_PATH) == 0) {
                                return false;
                            }
                            std::wstring dir(exePath);
                            const size_t slash = dir.find_last_of(L"\\/");
                            if (slash == std::wstring::npos) {
                                return false;
                            }
                            dir.resize(slash + 1);
                            const std::wstring nshExe = dir + L"taishen_settings.exe";
                            if (GetFileAttributesW(nshExe.c_str()) == INVALID_FILE_ATTRIBUTES) {
                                return false;
                            }
                            std::wstring command = L"\"" + nshExe + L"\"";
                            std::vector<wchar_t> buffer(command.begin(), command.end());
                            buffer.push_back(L'\0');
                            STARTUPINFOW si{};
                            si.cb = sizeof(si);
                            PROCESS_INFORMATION pi{};
                            if (!CreateProcessW(nshExe.c_str(), buffer.data(), nullptr, nullptr,
                                                FALSE, 0, nullptr, nullptr, &si, &pi)) {
                                return false;
                            }
                            CloseHandle(pi.hThread);
                            CloseHandle(pi.hProcess);
                            return true;
                        };

                        if (readSettingsUi(cfgDir) == "nsh") {
                            if (launchNshSettings()) {
                                taishen::ForceLog(
                                    "taishen_server: open_settings -> nsh settings_ui=nsh");
                                return;
                            }
                            taishen::ForceLog(
                                "taishen_server: open_settings nsh launch failed "
                                "(taishen_settings.exe missing or CreateProcess failed), "
                                "fallback to legacy");
                        }
                        taishen::ShowSettingsDialog(nullptr, cfgDir, tab);
                    } catch (const std::exception& e) {
                        taishen::ForceLog(std::string("taishen_server settings dialog crashed: ") +
                                          e.what());
                    } catch (...) {
                        taishen::ForceLog("taishen_server settings dialog crashed: unknown exception");
                    }
                }).detach();
            }
            continue;
        }

        if (op == "toggle_voice") {
            taishen::ipc::RenderCommand voiceCmd;
            if (!taishen::ipc::DecodeCommand(payload, voiceCmd)) {
                taishen::ForceLog("taishen_server: invalid toggle_voice payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (voiceCmd.hostPid != 0 && voiceCmd.hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on toggle_voice claimed=" +
                                  std::to_string(voiceCmd.hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            auto& vm = taishen::VoiceManager::Instance();
            const bool targetListening = !vm.IsListening();
            const bool allowRun = !st->shuttingDown.load();
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe,
                    taishen::ipc::EncodeAckReply(allowRun, allowRun ? targetListening : false,
                                                 connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (allowRun) {
                std::thread([targetListening]() {
                    try {
                        auto& inst = taishen::VoiceManager::Instance();
                        if (!targetListening) {
                            inst.Stop();
                        } else {
                            const std::wstring err = inst.Start();
                            if (!err.empty()) {
                                taishen::ForceLog("taishen_server VoiceManager start failed: " +
                                                  taishen::WideToUtf8(err));
                                MessageBoxW(nullptr, err.c_str(), L"泰深输入法 - 语音输入",
                                            MB_OK | MB_ICONINFORMATION | MB_TOPMOST);
                            }
                        }
                    } catch (const std::exception& e) {
                        taishen::ForceLog(std::string("taishen_server VoiceManager crashed: ") +
                                          e.what());
                    } catch (...) {
                        taishen::ForceLog("taishen_server VoiceManager crashed: unknown exception");
                    }
                }).detach();
            }
            continue;
        }

        if (op == "focus_state") {
            auto fm = std::make_unique<taishen::ipc::FocusStateMessage>();
            if (!taishen::ipc::DecodeFocusState(payload, *fm)) {
                taishen::ForceLog("taishen_server: invalid focus_state payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (fm->hostPid != 0 && fm->hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on focus_state claimed=" +
                                  std::to_string(fm->hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            fm->hostPid = static_cast<uint32_t>(clientPid);
            if (fm->threadId != 0) {
                connLastTid = fm->active ? fm->threadId : 0;
            }
            if (st->msgHwnd != nullptr &&
                PostMessageW(st->msgHwnd, WM_APP_FOCUS_STATE, 0,
                             reinterpret_cast<LPARAM>(fm.get()))) {
                fm.release();
            }
            continue;
        }

        if (op == "show_langbar_menu") {
            auto req = std::make_unique<taishen::ipc::LangBarMenuRequest>();
            if (!taishen::ipc::DecodeShowLangBarMenu(payload, *req)) {
                taishen::ForceLog("taishen_server: invalid show_langbar_menu payload clientPid=" +
                                  std::to_string(clientPid));
                break;
            }
            if (req->hostPid != 0 && req->hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on show_langbar_menu claimed=" +
                                  std::to_string(req->hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
            req->hostPid = static_cast<uint32_t>(clientPid);
            if (req->threadId != 0) {
                connLastTid = req->threadId;
            }
            const bool allowShow = !st->shuttingDown.load() && st->msgHwnd != nullptr;
            if (!taishen::ipc::WritePipeFrameTimed(
                    hPipe, taishen::ipc::EncodeAckReply(allowShow, false, connVersion),
                    kServerWriteTimeoutMs)) {
                break;
            }
            if (allowShow &&
                PostMessageW(st->msgHwnd, WM_APP_SHOW_LANGBAR_MENU, 0,
                             reinterpret_cast<LPARAM>(req.get()))) {
                req.release();
            }
            continue;
        }

        if (op == "reconvert") {
            if (!taishen::HandleServerReconvert(hPipe, payload, clientPid, connVersion, kServerWriteTimeoutMs)) break;
            continue;
        }

        auto cmd = std::make_unique<taishen::ipc::RenderCommand>();
        if (!taishen::ipc::DecodeCommand(payload, *cmd)) {
            taishen::ForceLog("taishen_server: invalid render command clientPid=" +
                              std::to_string(clientPid));
            break;
        }
        if (cmd->op == taishen::ipc::RenderOp::ReloadConfig) {
            // 同步重编 classify.bin 与引擎配置，保证紧随其后的 ping / key_input 立刻拿到新图代数
            const taishen::ImeConfig reloadedCfg = taishen::LoadConfig(st->configDir);
            {
                std::lock_guard<std::mutex> lock(st->engineMutex);
                st->cfg = reloadedCfg;
                st->curAsciiPunct.store(reloadedCfg.ascii_punct);
                st->curToolbarEnabled.store(reloadedCfg.toolbar_enabled);
                ApplyServerEngineConfig(*st, reloadedCfg);
            }
            RebuildServerClassifyGraph(*st, reloadedCfg);
        } else if (cmd->op == taishen::ipc::RenderOp::Show) {
            if (cmd->hostPid == 0 || cmd->hostPid != clientPid) {
                taishen::ForceLog("taishen_server: hostPid mismatch on show claimed=" +
                                  std::to_string(cmd->hostPid) +
                                  " actual=" + std::to_string(clientPid));
                break;
            }
        } else if (cmd->op == taishen::ipc::RenderOp::Move ||
                   cmd->op == taishen::ipc::RenderOp::Hide) {
            cmd->hostPid = static_cast<uint32_t>(clientPid);
        }
        if (cmd->sessionId != 0) {
            connLastSid = cmd->sessionId;
        }
        if (st->msgHwnd != nullptr) {
            if (!PostMessageW(st->msgHwnd, WM_APP_RENDER_CMD, 0,
                              reinterpret_cast<LPARAM>(cmd.get()))) {
                continue;
            }
            cmd.release();
        }
    }

    if (connLastSid != 0) {
        {
            std::lock_guard<std::mutex> lock(st->engineMutex);
            if (st->activeInputSessionId == connLastSid) {
                taishen::rt::Reset();
                st->activeInputSessionId = 0;
            }
        }
        PostHideForSession(st, connLastSid, static_cast<uint32_t>(clientPid));
    }
    if (connLastTid != 0 && st->msgHwnd != nullptr) {
        PostMessageW(st->msgHwnd, WM_APP_HOST_DISCONNECT, static_cast<WPARAM>(connLastTid), 0);
    }

    CloseHandle(hPipe);
}

HANDLE CreateAppContainerPipeInstance(const std::wstring& pipeName, const std::wstring& sddl)
{
    PSECURITY_DESCRIPTOR pSd = nullptr;
    SECURITY_ATTRIBUTES sa{};
    sa.nLength = sizeof(sa);
    sa.bInheritHandle = FALSE;

    if (ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.c_str(), SDDL_REVISION_1, &pSd, nullptr)) {
        sa.lpSecurityDescriptor = pSd;
    } else {
        taishen::ForceLog("taishen_server: ConvertStringSD failed err=" +
                          std::to_string(GetLastError()));
    }

    const std::wstring& targetPipe =
        pipeName.empty() ? std::wstring(taishen::ipc::kRenderPipeName) : pipeName;
    HANDLE hPipe = CreateNamedPipeW(
        targetPipe.c_str(),
        PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
        static_cast<DWORD>(kMaxPipeConnections),
        taishen::ipc::kMaxFrameBytes,
        taishen::ipc::kMaxFrameBytes,
        0,
        pSd != nullptr ? &sa : nullptr);

    if (pSd != nullptr) {
        LocalFree(pSd);
    }
    return hPipe;
}

void PipeAcceptorLoop(ServerState* st)
{
    const std::wstring pipeSddl = BuildUserRestrictedSddl(true);
    while (!st->shuttingDown.load()) {
        if (st->activeConnections.load() >= kMaxPipeConnections) {
            LogRateLimited(st->lastConnLimitLogTick,
                           "taishen_server: connection limit reached (" +
                               std::to_string(kMaxPipeConnections) + ")");
            Sleep(50);
            continue;
        }

        HANDLE hPipe = CreateAppContainerPipeInstance(st->pipeName, pipeSddl);
        if (hPipe == INVALID_HANDLE_VALUE) {
            taishen::ForceLog("taishen_server: CreateNamedPipe failed err=" +
                              std::to_string(GetLastError()));
            Sleep(500);
            continue;
        }

        HANDLE hConnEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (hConnEvent == nullptr) {
            CloseHandle(hPipe);
            Sleep(100);
            continue;
        }
        OVERLAPPED ov{};
        ov.hEvent = hConnEvent;
        bool connected = false;
        if (ConnectNamedPipe(hPipe, &ov)) {
            connected = true;
        } else {
            const DWORD err = GetLastError();
            if (err == ERROR_PIPE_CONNECTED) {
                connected = true;
            } else if (err == ERROR_IO_PENDING) {
                while (!st->shuttingDown.load()) {
                    const DWORD wait = WaitForSingleObject(hConnEvent, 500);
                    if (wait == WAIT_OBJECT_0) {
                        DWORD dummy = 0;
                        connected = GetOverlappedResult(hPipe, &ov, &dummy, FALSE) != FALSE;
                        break;
                    }
                    if (wait != WAIT_TIMEOUT) {
                        break;
                    }
                }
                if (!connected) {
                    if (CancelIoEx(hPipe, &ov) || GetLastError() == ERROR_NOT_FOUND) {
                        DWORD dummy = 0;
                        GetOverlappedResult(hPipe, &ov, &dummy, TRUE);
                    }
                }
            }
        }
        CloseHandle(hConnEvent);

        if (!connected || st->shuttingDown.load()) {
            CloseHandle(hPipe);
            continue;
        }

        if (st->activeConnections.load() >= kMaxPipeConnections) {
            LogRateLimited(st->lastConnLimitLogTick,
                           "taishen_server: rejecting pipe connection over limit=" +
                               std::to_string(kMaxPipeConnections));
            CloseHandle(hPipe);
            continue;
        }

        st->activeConnections.fetch_add(1);
        try {
            std::thread(HandleClientConnection, hPipe, st).detach();
        } catch (const std::exception& e) {
            st->activeConnections.fetch_sub(1);
            taishen::ForceLog(std::string("taishen_server: std::thread failed: ") + e.what());
            CloseHandle(hPipe);
        } catch (...) {
            st->activeConnections.fetch_sub(1);
            taishen::ForceLog("taishen_server: std::thread failed (unknown exception)");
            CloseHandle(hPipe);
        }
    }
}

} // namespace server
} // namespace taishen
