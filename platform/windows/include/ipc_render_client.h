/// V4 D2/D3 进程外渲染与引擎 IPC 客户端 — 声明
///
/// 供 TSF DLL 调用，通过命名管道与 `taishen_server.exe` 通信：
///   - D2：候选窗渲染帧/坐标/隐藏/配置重载
///   - D3：按键查询（KeyInput → CandidateList，<=50ms 超时透传）与异步选词提交（Commit）
/// 硬约束（ARCHITECT-V4 V1/V4）：
///   1. AppContainer 进程内只连不拉（绝不调用 CreateProcess）；
///   2. 普通权限宿主进程激活时自动确保 `taishen_server.exe` 已启动；
///   3. 断连快速退避（不阻塞 UI 线程），单次发送与往返严格受短超时保护；
///   4. 握手严格校验协议版本号（kRenderIpcVersion），不匹配拒绝会话并透传（普通宿主可自愈重启旧服务端）。

#pragma once

#include <windows.h>

#include <atomic>
#include <cstdint>
#include <string>
#include <vector>

#include "interp_host.h"
#include "render_ipc.h"
#include "spec_frames_cache.h"

namespace taishen {

/// 强制写日志（定义于 src/debug_log.cpp）。包含本头的翻译单元须链接 debug_log.cpp。
void ForceLog(const std::string& msg);

class CRenderIpcClient {
public:
    explicit CRenderIpcClient(std::wstring pipeName = ipc::kRenderPipeName);
    ~CRenderIpcClient();

    CRenderIpcClient(const CRenderIpcClient&) = delete;
    CRenderIpcClient& operator=(const CRenderIpcClient&) = delete;

    /// 普通宿主进程调用：若 server 未运行则以无窗口后台进程拉起 `dllDir + taishen_server.exe`。
    /// AppContainer 进程内直接跳过（V1 约束：容器子进程会继承容器令牌）。
    void EnsureServerRunning(const std::wstring& dllDir);

    /// 发送显示/刷新候选窗指令
    bool SendShow(const ipc::RenderCommand& cmd);

    /// 发送异步光标坐标更新指令
    bool SendMove(uint64_t sessionId, const RECT& caret);

    /// 发送隐藏候选窗指令
    bool SendHide(uint64_t sessionId);

    /// 通知 server 热重载 config.ini（主题/字体/布局/引擎开关变化）
    bool SendReloadConfig();

    /// V1.2：请求 server 打开设置窗（非阻塞，在 server 独立线程弹窗，不阻塞宿主 UI）
    bool SendOpenSettings(int tabIndex = 0, DWORD budgetMs = 150);

    /// V1.2：请求 server 切换语音输入开关
    bool SendToggleVoice(bool* outListening = nullptr, DWORD budgetMs = 150);

    /// 上报当前宿主线程激活/焦点/模式状态（供服务端驱动悬浮工具栏显隐与按钮高亮）
    bool SendFocusState(const ipc::FocusStateMessage& msg, bool allowConnect = true);

    /// 请求服务端弹出自绘语言栏右键快捷菜单（非阻塞，替代系统原生 TrackPopupMenu）
    bool SendShowLangBarMenu(const ipc::LangBarMenuRequest& req, DWORD budgetMs = 200);

    /// V4 D3：同步发送按键并取回候选列表（总往返预算 <= budgetMs，默认 50ms；超时立即断管并透传）
    bool SendKeyInput(const ipc::KeyInputRequest& req,
                      ipc::CandidateListResponse& outResp,
                      DWORD budgetMs = 50);

    /// V4 D3：异步发送已选词提交指令（无返回，供 server 落盘学习与上下文更新）
    bool SendCommit(const ipc::CommitRequest& req);

    /// Q3.1 TSF 再转换：按选定汉字查询服务端同音候选列表
    bool SendReconvert(const ipc::ReconvertRequest& req,
                       ipc::ReconvertResponse& outResp,
                       DWORD budgetMs = 150);

    /// 同步健康检查（发 ping 并校验当前协议 pong，供冒烟测试与诊断使用）
    bool Ping();

    /// S0.5-5：通过轻握手刷新服务端最新 `classify.bin` 与元信息（配置变更后调用）
    bool RefreshClassifyGraph(DWORD budgetMs = 50);

    /// S0.5-5 / S0.5-6：宿主侧统一吞键判定入口（0=Pass / 1=Eat / 2=EatAndStep）。
    /// - 正常态直接调用进程内冻结解释器 `taishen_interp_key`（零 IPC、零堆分配）；
    /// - 服务端 ISA 高于本地且无 N-1 降级图时，自动回退 50ms 同步 IPC `classify`（超时恒 Pass）；
    /// - 未下发图 / 畸形图 / 服务端失联 / 密码框（N11）一律安全返回 `kKeyVerdictPass(0)`。
    uint8_t ClassifyKey(const EditStateCache& state,
                        uint32_t code,
                        uint32_t mods,
                        uint32_t caps,
                        uint64_t sessionId = 0,
                        std::vector<uint8_t>* outIntent = nullptr,
                        DWORD syncBudgetMs = 50);

    /// S0.5-6：显式同步 IPC classify 请求（总往返预算硬上限 50ms；超时断管并返回 false / Pass）
    bool SendClassifySync(uint64_t sessionId,
                          uint32_t code,
                          uint32_t mods,
                          uint32_t caps,
                          const uint8_t* stateBytes,
                          size_t stateLen,
                          uint8_t& outVerdict,
                          std::vector<uint8_t>* outIntent = nullptr,
                          DWORD budgetMs = 50);

    // ── S4-2c-2b（WP-Q8b）：DLL 侧投机帧消费与 HostConsumed 回报 ─────────────
    // Why: 三个方法内联在本头而非 ipc_render_client.cpp——该文件受 1200 行硬门禁
    // （tools/check-structure.ps1），当前 1179 行仅剩 21 行余量，容纳不下
    // SendHostConsumed 的请求-响应实现；cpp 侧只保留 KeyInput 回包点的 1 行调用。

    /// 用最近一次回包的投机三元组更新缓存（空串 / Base64 解码失败 → 清空缓存，不留旧帧）。
    void UpdateSpecFrames(const ipc::CandidateListResponse& resp)
    {
        m_lastStateHash = resp.stateHash;
        std::vector<uint8_t> frames;
        if (!resp.specFramesB64.empty() && Base64Decode(resp.specFramesB64, frames) &&
            !frames.empty()) {
            m_specCache.Update(std::move(frames), resp.stateHash, resp.specEpoch,
                               resp.sessionId);
        } else {
            m_specCache.Reset();
        }
    }

    /// 投机帧匹配：命中返回 >=0 帧下标；不可命中一律 -1（永不抛异常）。
    int32_t TrySpecMatch(const uint8_t* intentPtr, size_t intentLen) const
    {
        return m_specCache.Match(intentPtr, intentLen);
    }

    /// 发送 HostConsumed 并等待回包（server 回 CandidateListResponse，含新帧三元组）；
    /// 失败返回 false，调用方必须无损回退 SendKeyInput。
    /// Why: 未连接时直接失败而不触发重连——重连是 KeyInput 回退路径的职责，
    /// 投机路径只做机会性优化，避免引发重连风暴。
    bool SendHostConsumed(uint64_t baseHash,
                          const std::vector<uint8_t>& intentBytes,
                          uint64_t sessionId,
                          ipc::CandidateListResponse& outResp)
    {
        if (intentBytes.empty() || baseHash == 0 || m_pipe == INVALID_HANDLE_VALUE) {
            return false;
        }
        ipc::HostConsumedRequest req;
        req.seq = ++m_hostConsumedSeq;
        req.sessionId = sessionId;
        req.hostPid = GetCurrentProcessId();
        req.baseHash = baseHash;
        req.intentB64 = Base64Encode(intentBytes.data(), intentBytes.size());
        const ULONGLONG deadline = GetTickCount64() + 50;
        const DWORD remMs = ipc::RemainingBudgetMs(deadline);
        // 单帧写上限 20ms，与 SendKeyInput 的 kWriteTimeoutMs 口径一致
        const DWORD writeBudget = (remMs > 20) ? 20 : remMs;
        std::string reply;
        const bool sent = writeBudget != 0 &&
            ipc::WritePipeFrameTimed(m_pipe, ipc::EncodeHostConsumed(req), writeBudget);
        const DWORD readBudget = sent ? ipc::RemainingBudgetMs(deadline) : 0;
        if (!sent || readBudget == 0 ||
            !ipc::ReadPipeFrameTimed(m_pipe, reply, readBudget) ||
            !ipc::DecodeCandidateList(reply, outResp) || outResp.seq != req.seq ||
            outResp.sessionId != req.sessionId) {
            Disconnect();
            return false;
        }
        ApplyServerStateB64(outResp.stateB64);
        UpdateSpecFrames(outResp);
        return true;
    }

    /// 最近一次回包的权威 EditState 哈希（HostConsumed 的 baseHash；0 = 无权威态）。
    uint64_t LastStateHash() const { return m_lastStateHash; }

    /// B1/F5：同步发送光标周围文本反向同步并取回回包（server 回 CandidateListResponse，
    /// 携权威 punct 状态与 stateB64）。失败返回 false 且断管——避免「已写请求未读回包」
    /// 导致下一次 KeyInput 读到错位回包；调用方按同步失败处理（标点语义回落本地镜像，不改写）。
    /// Why 内联在头：ipc_render_client.cpp 受 1200 行硬门禁，与 SendHostConsumed 同因。
    bool SendSurroundingSync(uint64_t sessionId,
                             const std::string& before,
                             const std::string& after,
                             ipc::CandidateListResponse& outResp,
                             DWORD budgetMs = 50)
    {
        if (m_pipe == INVALID_HANDLE_VALUE) {
            return false;
        }
        ipc::SurroundingSyncRequest req;
        req.sessionId = sessionId;
        req.hostPid = GetCurrentProcessId();
        req.before = before;
        req.after = after;
        const ULONGLONG deadline = GetTickCount64() + budgetMs;
        const DWORD remMs = ipc::RemainingBudgetMs(deadline);
        // 单帧写上限 20ms，与 SendKeyInput / SendHostConsumed 口径一致
        const DWORD writeBudget = (remMs > 20) ? 20 : remMs;
        std::string reply;
        const bool sent = writeBudget != 0 &&
            ipc::WritePipeFrameTimed(m_pipe, ipc::EncodeSurroundingSync(req), writeBudget);
        const DWORD readBudget = sent ? ipc::RemainingBudgetMs(deadline) : 0;
        if (!sent || readBudget == 0 ||
            !ipc::ReadPipeFrameTimed(m_pipe, reply, readBudget) ||
            !ipc::DecodeCandidateList(reply, outResp)) {
            Disconnect();
            return false;
        }
        ApplyServerStateB64(outResp.stateB64);
        return true;
    }

    /// 本地冻结解释器是否已持有有效 `classify.bin` 图句柄
    bool HasClassifyGraph() const { return m_classifyGraph != nullptr; }

    /// 是否处于不支持 ISA 引发的同步 IPC classify 回退态
    bool NeedsSyncClassifyFallback() const { return m_needsSyncClassifyFallback; }

    /// 当前已加载分类图的代数、ISA 版本与 32 位小写十六进制哈希
    uint64_t ClassifyGraphGen() const { return m_classifyGraphGen; }
    uint16_t ClassifyGraphIsa() const { return m_classifyGraphIsa; }
    const std::string& ClassifyGraphHash() const { return m_classifyGraphHash; }

    /// F4c：测试注入——模拟旧 DLL 的 ISA 版本（0 = 用本地真实 `kSupportedInterpIsa`）。
    /// 作用面：握手上报的 interpIsa 与所有图装载/回退判定，等价于「这台宿主只支持该 ISA」。
    /// 生产代码从不设置，故行为与注入前完全一致。
    void SetInterpIsaOverride(uint16_t isaVersion) { m_interpIsaOverride = isaVersion; }
    uint16_t EffectiveInterpIsa() const
    {
        return m_interpIsaOverride != 0 ? m_interpIsaOverride : kSupportedInterpIsa;
    }

    /// 最近一次服务端下发的权威 `EditState` postcard 字节流（用于诊断与测试对拍）
    const std::vector<uint8_t>& LastServerStatePostcard() const { return m_lastServerStatePostcard; }

    /// 是否正处于硬失败退避窗口内（超时/断管/版本不匹配后短期快速透传）
    bool IsInHardBackoff() const;

    /// V2.1 诊断：当前连续重连失败次数（握手/发送成功后清零）
    unsigned ConsecutiveFailCount() const { return m_consecutiveFails; }

    /// 服务端词库是否已就绪（F1：未就绪时 1s 窗口内零 IPC 透传，到期自动重探恢复）
    bool IsServerDictReady() const;

    /// 服务端与当前 DLL 协议版本是否不兼容（仅在握手成功时清除）
    bool IsProtocolIncompatible() const { return m_protocolMismatch.load(); }

    /// 协议失配状态下，若已满 30 秒重试间隔则尝试执行一次轻量握手重连；未到期零 IPC 直接返回 false
    bool TryReconnectIfMismatchDue();

    /// 当前是否持有已连接的管道句柄
    bool IsConnected() const { return m_pipe != INVALID_HANDLE_VALUE; }

    /// 最近一次握手/Ping 收到的服务端元信息
    const ipc::PongInfo& LastPongInfo() const { return m_lastPong; }

    /// 主动断开管道
    void Disconnect();

private:
    bool EnsureConnected(bool ignoreBackoff = false, DWORD budgetMs = 45, bool allowAutoSpawn = true);
    bool PerformHandshake(HANDLE hPipe, DWORD timeoutMs, ipc::PongInfo& outPong);
    bool TryHealVersionMismatch(ULONG serverPid, uint32_t serverVersion);
    bool SendPayload(const std::string& payload);
    bool SendControlCommand(const std::string& payload, ipc::AckReply& outAck, DWORD budgetMs);
    /// 发送失败后的自愈：清句柄 → 进入指数退避窗口 → 普通宿主进程尝试重新拉起 server
    void HandleSendFailure(bool alreadyCountedFail = false);
    /// 校验并装载服务端推送的 `classify.bin`（或识别高 ISA 进入 50ms 同步回退 / 畸形图清零）
    void ApplyGraphPayload(uint16_t serverIsa,
                           uint16_t graphIsa,
                           uint64_t graphGen,
                           const std::string& graphHash,
                           const std::string& graphB64,
                           bool isPong);
    void ApplyServerStateB64(const std::string& stateB64);

    HANDLE m_pipe = INVALID_HANDLE_VALUE;
    ULONGLONG m_lastFailTick = 0;
    ULONGLONG m_lastSpawnTick = 0;
    /// 连续重连失败计数（V2.1：驱动 50/150/500/1500/5000 ms 指数短探测）
    unsigned m_consecutiveFails = 0;
    /// 硬失败退避截止时刻（超时/写失败/版本错后短期不再尝试，避免每个按键都吃一次超时）
    ULONGLONG m_hardFailUntil = 0;
    /// F1：服务端 dictReady=0 时的短期透传截止时刻（1000ms 后允许重探恢复）
    ULONGLONG m_dictNotReadyUntil = 0;
    /// F8：版本失配主动替换旧 server 的 10s 冷却时间戳
    ULONGLONG m_lastMismatchHealTick = 0;
    /// 连续拉起 server 的次数与熔断截止时刻（防止「崩溃-重拉」热循环）
    unsigned m_spawnStreak = 0;
    ULONGLONG m_circuitOpenUntil = 0;
    /// 首次 EnsureServerRunning 传入的安装目录，供失败后重新拉起使用
    std::wstring m_dllDir;
    std::wstring m_pipeName;
    std::atomic<bool> m_protocolMismatch{false};
    ULONGLONG m_mismatchRetryAfter = 0;
    ULONGLONG m_lastMismatchLogTick = 0;
    ipc::PongInfo m_lastPong;
    /// F4c 测试注入：0 = 使用本地真实 ISA（见 `EffectiveInterpIsa`）
    uint16_t m_interpIsaOverride = 0;
    const TaishenClassifyGraph* m_classifyGraph = nullptr;
    uint64_t m_classifyGraphGen = 0;
    uint16_t m_classifyGraphIsa = 0;
    std::string m_classifyGraphHash;
    bool m_needsSyncClassifyFallback = false;
    std::vector<uint8_t> m_lastServerStatePostcard;
    /// S4-2c-2b：宿主侧投机帧缓存（单会话；sessionId 变化即作废）
    SpecFramesCache m_specCache;
    /// S4-2c-2b：最近一次回包的权威 EditState 哈希（HostConsumed baseHash 来源）
    uint64_t m_lastStateHash = 0;
    /// S4-2c-2b：HostConsumed 请求序号（与 server 回包 seq 配对校验）
    uint64_t m_hostConsumedSeq = 0;
};

/// B1/F5：透传事实上报——刚透传的按键字符成为光标前新事实。
///
/// TSF `OnTestKeyDown` 与 IMM32 `ImeProcessKey` 的 `!eat`（Pass）分支共用本函数，
/// 标点语义决策权唯一在 `core::step`：DLL 侧不做本地语义计算，仅经回包覆盖镜像。
/// 触发条件（与旧版 `UpdateDigitFollowOnPassthrough` 同口径：不看中英/中英标点态）：
///   ① 空缓冲 + 透传数字（主键盘 !shift 0..9 或小键盘 VK_NUMPAD0..9）→ before = "<digit>"；
///   ② afterDigit 已置 + 任意非纯修饰键（字母/空格/回车/退格/方向键等）→ before = " "，
///      让 core::step 清零 after_digit（纯修饰键 VK_SHIFT/VK_CONTROL/VK_MENU/VK_CAPITAL 豁免）。
/// 安全态零额外 IPC（N11）。afterDigit=false 且非数字时早退，英文态日常按键零 IPC。
/// 回包成功时覆盖 afterDigit / doubleQuoteOpen / singleQuoteOpen / serverPostcardBytes。
inline void ReportSurroundingPassthrough(EditStateCache& editState,
                                         CRenderIpcClient& client,
                                         uint64_t sessionId,
                                         int effVk,
                                         int rawVk,
                                         bool shiftDown,
                                         bool ctrlDown,
                                         bool altDown)
{
    // 安全态零额外 IPC
    if (editState.IsSecure()) {
        return;
    }
    if (ctrlDown || altDown) {
        return;
    }
    // 纯修饰键自身不构成光标前事实
    if (rawVk == VK_SHIFT || rawVk == VK_LSHIFT || rawVk == VK_RSHIFT ||
        rawVk == VK_CONTROL || rawVk == VK_LCONTROL || rawVk == VK_RCONTROL ||
        rawVk == VK_MENU || rawVk == VK_LMENU || rawVk == VK_RMENU ||
        rawVk == VK_CAPITAL) {
        return;
    }
    const bool isEmptyBuffer = !editState.HasBuffer() && !editState.inCompose;
    const bool isMainDigit = !shiftDown && effVk >= '0' && effVk <= '9';
    const bool isPadDigit = rawVk >= VK_NUMPAD0 && rawVk <= VK_NUMPAD9;

    std::string before;
    if (isEmptyBuffer && (isMainDigit || isPadDigit)) {
        // after_digit 已为真时重复上报数字不改变状态（且不影响引号奇偶）——
        // 直接短路，避免 OnTestKeyDown + OnKeyDown 对同一键付两次同步 IPC。
        if (editState.afterDigit) {
            return;
        }
        // 3.14 场景：空缓冲透传数字 → 上报数字本身，core 置 after_digit
        before = isMainDigit
                     ? std::string(1, static_cast<char>(effVk))
                     : std::string(1, static_cast<char>('0' + (rawVk - VK_NUMPAD0)));
    } else if (editState.afterDigit) {
        // afterDigit 已置 + 任意非修饰键 → 发空格让 core 清零 after_digit
        before = " ";
    } else {
        return;
    }

    ipc::CandidateListResponse syncResp;
    if (client.SendSurroundingSync(sessionId, before, "", syncResp)) {
        const bool prevAfterDigit = editState.afterDigit;
        editState.afterDigit = syncResp.afterDigit;
        editState.doubleQuoteOpen = syncResp.doubleQuoteOpen;
        editState.singleQuoteOpen = syncResp.singleQuoteOpen;
        editState.serverPostcardBytes = client.LastServerStatePostcard();
        if (prevAfterDigit != editState.afterDigit) {
            ForceLog(std::string("[PUNCT] afterDigit ") +
                     (prevAfterDigit ? "1" : "0") + "->" +
                     (editState.afterDigit ? "1" : "0") + " vk=" +
                     std::to_string(rawVk));
        }
    }
}

} // namespace taishen
