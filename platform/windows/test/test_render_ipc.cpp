/// V4 D2/D3 进程外渲染与引擎 IPC 冒烟测试（test_render_ipc / test_render_ipc_x86）
///
/// 验证：
///   1. render_ipc.h V2 JSON 编解码往返（RenderCommand / KeyInput / CandidateList / Commit / Pong）；
///   2. kRenderPipeSddl 含 AC (S-1-15-2-1) + LPAC (S-1-15-2-2) + 低完整性标签 (LW) 且 Win32 解析通过；
///   3. 实际连同目录 `taishen_server.exe`：
///      - V2 握手与词库就绪（371,718 条）
///      - V1 协议版本拒绝校验
///      - `nihao` 逐键 KeyInput -> CandidateList（含 tier/reasons/score 与往返延迟）
///      - 14 键长句 `zhongguorenmin` 往返延迟（每键 < 50ms）
///      - 异步 Commit + Show -> Move -> Hide -> ReloadConfig 渲染全链路

#include <windows.h>
#include <sddl.h>

#include <algorithm>
#include <atomic>
#include <cstdio>
#include <fstream>
#include <string>
#include <thread>
#include <vector>

#include "interp_host.h"
#include "ipc_render_client.h"
#include "render_ipc.h"

static int g_fails = 0;

static void Check(bool cond, const char* msg)
{
    if (cond) {
        std::printf("[PASS] %s\n", msg);
    } else {
        std::printf("[FAIL] %s\n", msg);
        ++g_fails;
    }
}

static std::wstring GetExeDir()
{
    wchar_t path[MAX_PATH] = {0};
    const DWORD len = GetModuleFileNameW(nullptr, path, MAX_PATH);
    std::wstring s(path, len);
    const size_t slash = s.find_last_of(L"\\/");
    return (slash != std::wstring::npos) ? s.substr(0, slash + 1) : L"";
}

static double QpcToMs(LARGE_INTEGER start, LARGE_INTEGER end, LARGE_INTEGER freq)
{
    return static_cast<double>(end.QuadPart - start.QuadPart) * 1000.0 /
           static_cast<double>(freq.QuadPart);
}

static HANDLE OpenRawPipeWithWait(const wchar_t* pipeName)
{
    for (int attempt = 0; attempt < 10; ++attempt) {
        HANDLE h = CreateFileW(
            pipeName,
            GENERIC_READ | GENERIC_WRITE,
            0, nullptr, OPEN_EXISTING, 0, nullptr);
        if (h != INVALID_HANDLE_VALUE) {
            return h;
        }
        const DWORD err = GetLastError();
        if (err == ERROR_PIPE_BUSY || err == ERROR_FILE_NOT_FOUND) {
            WaitNamedPipeW(pipeName, 200);
            Sleep(10);
            continue;
        }
        break;
    }
    return INVALID_HANDLE_VALUE;
}

// ── S4-2c-2b：postcard 线格式 helper（手工构造 Vec<SpecFrame> 字节喂 spec_match）──

static void AppendVarint(std::vector<uint8_t>& v, uint64_t x)
{
    do {
        uint8_t b = static_cast<uint8_t>(x & 0x7F);
        x >>= 7;
        if (x != 0) {
            b |= 0x80;
        }
        v.push_back(b);
    } while (x != 0);
}

/// 追加单帧 SpecFrame（host_tx=None、next_state=EditState::default() 全零 16 字节）。
/// 字段序严格对齐 protocol::SpecFrame：base_hash → epoch → intent → verdict →
/// host_tx → next_state → next_hash；verdict 固定 EatAndStep(2)。
static void AppendSpecFrame(std::vector<uint8_t>& f,
                            uint64_t baseHash,
                            uint32_t epoch,
                            const std::vector<uint8_t>& intent)
{
    AppendVarint(f, baseHash);
    AppendVarint(f, epoch);
    f.insert(f.end(), intent.begin(), intent.end());
    f.push_back(2); // verdict = EatAndStep
    f.push_back(0); // host_tx = None
    for (int i = 0; i < 16; ++i) {
        f.push_back(0); // EditState::default()：全字段零值
    }
    AppendVarint(f, baseHash * 31 + 7); // next_hash
}

/// 构造单帧 postcard Vec<SpecFrame>（含 varint 帧数前缀）。
static std::vector<uint8_t> MakeSpecFrames(uint64_t baseHash,
                                           uint32_t epoch,
                                           const std::vector<uint8_t>& intent)
{
    std::vector<uint8_t> f;
    AppendVarint(f, 1);
    AppendSpecFrame(f, baseHash, epoch, intent);
    return f;
}

int main()
{
    std::printf("[INFO] test_render_ipc ptr_bits=%zu\n", sizeof(void*) * 8);

    // 1. V2 JSON 编解码往返
    {
        taishen::ipc::RenderCommand src;
        src.op = taishen::ipc::RenderOp::Show;
        src.sessionId = 0x123456789ABCDEF0ULL;
        src.hostPid = 4321;
        src.pinyin = "suan'fa";
        src.candidates = {"算法", "断\"法\\", "测试\t词"};
        src.caret = {100, 200, 102, 224};
        src.page = 1;
        src.totalPages = 4;
        src.selectedIndex = 2;
        src.cursorPos = 3;
        src.inlinePreedit = false;
        src.multiRow = true;

        const std::string encoded = taishen::ipc::EncodeShowCommand(src);
        taishen::ipc::RenderCommand dst;
        const bool ok = taishen::ipc::DecodeCommand(encoded, dst);
        Check(ok, "V4 EncodeShowCommand -> DecodeCommand round-trip ok");
        Check(dst.version == taishen::ipc::kRenderIpcVersion, "version == 4");
        Check(dst.op == taishen::ipc::RenderOp::Show, "op == Show");
        Check(dst.sessionId == src.sessionId, "sessionId exact match");
        Check(dst.hostPid == src.hostPid, "hostPid exact match");
        Check(dst.pinyin == src.pinyin, "pinyin exact match");
        Check(dst.candidates == src.candidates, "candidates UTF-8 & escaping match");
        Check(dst.caret.left == 100 && dst.caret.top == 200 &&
              dst.caret.right == 102 && dst.caret.bottom == 224,
              "caret rect match");
        Check(dst.page == 1 && dst.totalPages == 4 && dst.selectedIndex == 2 &&
              dst.cursorPos == 3,
              "page/total/sel/cursor match");
        Check(!dst.inlinePreedit && dst.multiRow, "flags match");

        // IPC v6 收口（F8 任务单 D1）：旧版本帧在编解码层即被拒绝（Fail-Fast，不混跑）。
        // 原「不含 cursor 的旧帧默认解码为 -1」向下兼容语义随 min=6 收口退役。
        taishen::ipc::RenderCommand noCursorDst;
        Check(!taishen::ipc::DecodeCommand(
                  "{\"v\":2,\"op\":\"show\",\"sid\":1,\"pid\":2,\"pinyin\":\"ni\",\"cands\":[\"你\"],\"caret\":[0,0,1,1],\"page\":0,\"total\":1,\"sel\":0}",
                  noCursorDst),
              "Legacy v2 show frame rejected by codec (min=6 fail-fast)");

        // focus_state / show_langbar_menu / pong(asciiPunct, toolbar) 编解码往返
        taishen::ipc::FocusStateMessage fsSrc;
        fsSrc.hostPid = 1234;
        fsSrc.threadId = 5678;
        fsSrc.notifyHwnd = 0x00123456ULL;
        fsSrc.active = true;
        fsSrc.focused = true;
        fsSrc.asciiMode = true;
        fsSrc.traditional = true;
        fsSrc.shuangpin = false;
        taishen::ipc::FocusStateMessage fsDst;
        Check(taishen::ipc::DecodeFocusState(taishen::ipc::EncodeFocusState(fsSrc), fsDst) &&
                  fsDst.hostPid == 1234 && fsDst.threadId == 5678 &&
                  fsDst.notifyHwnd == 0x00123456ULL && fsDst.active && fsDst.focused &&
                  fsDst.asciiMode && fsDst.traditional && !fsDst.shuangpin,
              "FocusStateMessage encode/decode round-trip ok");

        taishen::ipc::LangBarMenuRequest lmSrc;
        lmSrc.hostPid = 4321;
        lmSrc.threadId = 8765;
        lmSrc.notifyHwnd = 0x00ABCDEFULL;
        lmSrc.hasAnchor = true;
        lmSrc.anchorX = 1840;
        lmSrc.anchorY = 1060;
        lmSrc.asciiMode = false;
        lmSrc.traditional = true;
        lmSrc.shuangpin = true;
        lmSrc.asciiPunct = true;
        lmSrc.toolbarEnabled = false;
        taishen::ipc::LangBarMenuRequest lmDst;
        Check(taishen::ipc::DecodeShowLangBarMenu(taishen::ipc::EncodeShowLangBarMenu(lmSrc), lmDst) &&
                  lmDst.hostPid == 4321 && lmDst.threadId == 8765 &&
                  lmDst.notifyHwnd == 0x00ABCDEFULL && lmDst.hasAnchor &&
                  lmDst.anchorX == 1840 && lmDst.anchorY == 1060 &&
                  !lmDst.asciiMode && lmDst.traditional && lmDst.shuangpin &&
                  lmDst.asciiPunct && !lmDst.toolbarEnabled,
              "LangBarMenuRequest encode/decode round-trip ok");

        taishen::ipc::PongInfo pongDst;
        const std::string pongEnc = taishen::ipc::EncodePongReply(
            true, 100, "test", true, 2, true, false, taishen::ipc::kRenderIpcVersion, true, false);
        Check(taishen::ipc::DecodePong(pongEnc, pongDst) &&
                  pongDst.ok && pongDst.traditional && !pongDst.shuangpin &&
                  pongDst.asciiPunct && !pongDst.toolbarEnabled,
              "PongInfo asciiPunct/toolbar round-trip ok");
    }

    {
        taishen::ipc::KeyInputRequest ksrc;
        ksrc.seq = 42;
        ksrc.sessionId = 0xAABBCCDDEEFF0011ULL;
        ksrc.hostPid = 7788;
        ksrc.vk = 'N';
        ksrc.rawVk = VK_NUMPAD1;
        ksrc.modifiers = taishen::ipc::kModShift | taishen::ipc::kModCapsLock;
        ksrc.asciiMode = true;
        ksrc.fresh = true;
        ksrc.flags = taishen::ipc::kFlagHasTraditional |
                     taishen::ipc::kFlagTraditional |
                     taishen::ipc::kFlagHasShuangpin;
        ksrc.intentB64 = "YWJjZA==";  // F4b：v6 意图字段

        const std::string kjson = taishen::ipc::EncodeKeyInput(ksrc);
        taishen::ipc::KeyInputRequest kdst;
        Check(taishen::ipc::DecodeKeyInput(kjson, kdst), "EncodeKeyInput -> DecodeKeyInput ok");
        Check(kdst.seq == 42 && kdst.sessionId == ksrc.sessionId && kdst.hostPid == 7788 &&
              kdst.vk == 'N' && kdst.rawVk == VK_NUMPAD1 &&
              kdst.modifiers == ksrc.modifiers && kdst.asciiMode && kdst.fresh &&
              kdst.flags == ksrc.flags && kdst.intentB64 == "YWJjZA==",
              "KeyInputRequest fields exact match (incl. intentB64)");
        // F4b 向后兼容：无 intentB64 字段的旧 JSON → 解码为空（v5 旧 DLL）
        {
            taishen::ipc::KeyInputRequest legacy;
            const std::string legacyJson =
                "{\"v\":6,\"op\":\"key_input\",\"seq\":1,\"sid\":2,\"pid\":3,\"vk\":65,"
                "\"rawVk\":65,\"modifiers\":0,\"asciiMode\":0,\"fresh\":1,\"flags\":0}";
            Check(taishen::ipc::DecodeKeyInput(legacyJson, legacy) && legacy.intentB64.empty(),
                  "DecodeKeyInput without intentB64 -> empty (v5 compat)");
        }

        taishen::ipc::CandidateListResponse csrc;
        csrc.seq = 42;
        csrc.sessionId = ksrc.sessionId;
        csrc.eaten = true;
        csrc.pinyin = "nihao";
        csrc.preedit = "nihao";
        csrc.syllable = "ni'hao";
        csrc.candidates = {
            {"你好", 1, 29, -120, true},
            {"拟好", 1, 1, 0, false},
        };
        csrc.page = 0;
        csrc.totalPages = 3;
        csrc.totalCandidates = 15;
        csrc.pageSize = 5;
        csrc.selectedIndex = 0;
        csrc.cursor = 2;
        csrc.inCompose = true;
        csrc.composePrefix = "泰";
        csrc.committed = "";
        csrc.inputMode = 0;
        csrc.symbolPrefix = false;
        csrc.semicolonActive = true;

        const std::string cjson = taishen::ipc::EncodeCandidateList(csrc);
        taishen::ipc::CandidateListResponse cdst;
        Check(taishen::ipc::DecodeCandidateList(cjson, cdst),
              "EncodeCandidateList -> DecodeCandidateList ok");
        Check(cdst.candidates.size() == 2 &&
              cdst.candidates[0].text == "你好" &&
              cdst.candidates[0].tier == 1 &&
              cdst.candidates[0].reasons == 29 &&
              cdst.candidates[0].hasScore &&
              cdst.candidates[0].score == -120 &&
              cdst.candidates[1].text == "拟好" &&
              !cdst.candidates[1].hasScore,
              "CandidateItem tier/reasons/nullable score match");
        Check(cdst.eaten && cdst.pinyin == "nihao" && cdst.syllable == "ni'hao" &&
              cdst.cursor == 2 &&
              cdst.inCompose && cdst.composePrefix == "泰" && cdst.semicolonActive,
              "CandidateListResponse metadata & cursor match");

        taishen::ipc::CommitRequest cmsrc;
        cmsrc.sessionId = ksrc.sessionId;
        cmsrc.hostPid = 7788;
        cmsrc.pinyin = "nihao";
        cmsrc.word = "你好";
        cmsrc.index = 0;
        const std::string cmjson = taishen::ipc::EncodeCommit(cmsrc);
        taishen::ipc::CommitRequest cmdst;
        Check(taishen::ipc::DecodeCommit(cmjson, cmdst) &&
              cmdst.sessionId == cmsrc.sessionId && cmdst.pinyin == "nihao" &&
              cmdst.word == "你好" && cmdst.index == 0,
              "EncodeCommit -> DecodeCommit ok");

        const std::string pongJson =
            taishen::ipc::EncodePongReply(true, 123, "b3", true, 2, true, false);
        taishen::ipc::PongInfo pongDst;
        Check(taishen::ipc::DecodePong(pongJson, pongDst) && pongDst.ok &&
              pongDst.dictReady && pongDst.entries == 123 && pongDst.uiAccess &&
              pongDst.windowBand == 2 && pongDst.traditional && !pongDst.shuangpin,
              "V3 EncodePongReply -> DecodePong round-trip ok");

        // IPC v6 收口（F8 任务单 D1）：编解码层对旧版本业务帧一律拒绝（Fail-Fast，不混跑）。
        // 例外：DecodePong 的校验是 version > 0 + op 白名单（version_mismatch 错误回包也走
        // DecodePong），不受 min 限制，故 v2 pong 往返保留。
        const std::string v2PongJson =
            taishen::ipc::EncodePongReply(true, 123, "b2", true, 2, false, false, 2);
        taishen::ipc::PongInfo v2PongDst;
        Check(taishen::ipc::DecodePong(v2PongJson, v2PongDst) &&
              v2PongDst.version == 2 && v2PongDst.ok && v2PongDst.dictReady,
              "V2 EncodePongReply -> DecodePong round-trip ok");

        // 旧版本业务帧在编解码层被拒绝：v2 key_input / candidate_list。
        taishen::ipc::KeyInputRequest v2KeyDst;
        Check(!taishen::ipc::DecodeKeyInput(
                  "{\"v\":2,\"op\":\"key_input\",\"seq\":1,\"sid\":99,\"pid\":42,"
                  "\"vk\":78,\"rawVk\":78,\"modifiers\":0,\"asciiMode\":0,\"fresh\":1}",
                  v2KeyDst),
              "V2 key_input frame rejected by codec (min=6 fail-fast)");

        const std::string v2CandJson = taishen::ipc::EncodeCandidateList(csrc, 2);
        taishen::ipc::CandidateListResponse v2CandDst;
        Check(!taishen::ipc::DecodeCandidateList(v2CandJson, v2CandDst),
              "V2 candidate_list frame rejected by codec (min=6 fail-fast)");

        // F10：数字越界校验
        taishen::ipc::KeyInputRequest badKey;
        Check(!taishen::ipc::DecodeKeyInput(
                  "{\"v\":3,\"op\":\"key_input\",\"seq\":99999999999999999999999}", badKey),
              "DecodeKeyInput rejects uint64 overflow");
        Check(!taishen::ipc::DecodeKeyInput(
                  "{\"v\":3,\"op\":\"key_input\",\"vk\":4294967296}", badKey),
              "DecodeKeyInput rejects uint32 overflow");
        taishen::ipc::CandidateListResponse badCand;
        Check(!taishen::ipc::DecodeCandidateList(
                  "{\"v\":3,\"op\":\"candidate_list\",\"candidates\":[{\"text\":\"a\",\"tier\":256}]}",
                  badCand),
              "DecodeCandidateList rejects uint8 tier overflow");
        Check(!taishen::ipc::DecodeCandidateList(
                  "{\"v\":3,\"op\":\"candidate_list\",\"candidates\":[{\"text\":\"a\",\"score\":2147483648}]}",
                  badCand),
              "DecodeCandidateList rejects int32 score overflow");
        taishen::ipc::RenderCommand badCmd;
        Check(!taishen::ipc::DecodeCommand(
                  "{\"v\":3,\"op\":\"move\",\"sid\":1,\"caret\":[0,0,0,2147483648]}",
                  badCmd),
              "DecodeCommand rejects int32 caret overflow");

        // V1.2 open_settings / toggle_voice / ack 编解码往返
        {
            const std::string osJson = taishen::ipc::EncodeOpenSettingsCommand(6, 9527);
            taishen::ipc::RenderCommand osCmd;
            Check(taishen::ipc::DecodeCommand(osJson, osCmd) &&
                  osCmd.op == taishen::ipc::RenderOp::OpenSettings &&
                  osCmd.hostPid == 9527 && osCmd.tabIndex == 6,
                  "EncodeOpenSettingsCommand -> DecodeCommand round-trip ok");

            const std::string tvJson = taishen::ipc::EncodeToggleVoiceCommand(9527);
            taishen::ipc::RenderCommand tvCmd;
            Check(taishen::ipc::DecodeCommand(tvJson, tvCmd) &&
                  tvCmd.op == taishen::ipc::RenderOp::ToggleVoice &&
                  tvCmd.hostPid == 9527,
                  "EncodeToggleVoiceCommand -> DecodeCommand round-trip ok");

            const std::string ackJson = taishen::ipc::EncodeAckReply(true, true);
            taishen::ipc::AckReply ackDst;
            Check(taishen::ipc::DecodeAck(ackJson, ackDst) &&
                  ackDst.version == taishen::ipc::kRenderIpcVersion &&
                  ackDst.ok && ackDst.listening,
                  "EncodeAckReply -> DecodeAck round-trip ok");

            // IPC v4 ClassifyRequest / ClassifyResponse / Base64 往返
            const uint8_t sampleRaw[] = {0x54, 0x53, 0x43, 0x47, 0x01, 0x00, 0xFF, 0xAB};
            const std::string b64 = taishen::Base64Encode(sampleRaw, sizeof(sampleRaw));
            std::vector<uint8_t> decodedRaw;
            Check(taishen::Base64Decode(b64, decodedRaw) &&
                  decodedRaw.size() == sizeof(sampleRaw) &&
                  memcmp(decodedRaw.data(), sampleRaw, sizeof(sampleRaw)) == 0,
                  "Base64Encode -> Base64Decode exact round-trip ok");

            taishen::ipc::ClassifyRequest clsReq;
            clsReq.sessionId = 0x11223344ULL;
            clsReq.hostPid = 9527;
            clsReq.code = 'A';
            clsReq.mods = taishen::kInterpModShift;
            clsReq.caps = taishen::kInterpCapsShiftUpper;
            clsReq.stateB64 = b64;
            taishen::ipc::ClassifyRequest clsReqDst;
            Check(taishen::ipc::DecodeClassifyRequest(
                      taishen::ipc::EncodeClassifyRequest(clsReq), clsReqDst) &&
                  clsReqDst.version == taishen::ipc::kRenderIpcVersion &&
                  clsReqDst.sessionId == clsReq.sessionId &&
                  clsReqDst.hostPid == 9527 &&
                  clsReqDst.code == 'A' &&
                  clsReqDst.mods == taishen::kInterpModShift &&
                  clsReqDst.caps == taishen::kInterpCapsShiftUpper &&
                  clsReqDst.stateB64 == b64,
                  "V4 ClassifyRequest encode/decode round-trip ok");

            taishen::ipc::ClassifyResponse clsResp;
            clsResp.ok = true;
            clsResp.verdict = taishen::kKeyVerdictEatAndStep;
            clsResp.intentB64 = b64;
            taishen::ipc::ClassifyResponse clsRespDst;
            Check(taishen::ipc::DecodeClassifyResponse(
                      taishen::ipc::EncodeClassifyResponse(clsResp), clsRespDst) &&
                  clsRespDst.ok &&
                  clsRespDst.verdict == taishen::kKeyVerdictEatAndStep &&
                  clsRespDst.intentB64 == b64,
                  "V4 ClassifyResponse encode/decode round-trip ok");
        }

        // IPC v6（FIX-PLAN-OMNIPLATFORM F0）：版本 bump 至 6（v5 投机帧三元组 + host_consumed 契约延续）
        {
            Check(taishen::ipc::kRenderIpcVersion == 6, "kRenderIpcVersion == 6");
            // 只追加校验：Classify 仍为 16，HostConsumed 紧随其后为 17
            Check(static_cast<uint8_t>(taishen::ipc::RenderOp::Classify) == 16 &&
                      static_cast<uint8_t>(taishen::ipc::RenderOp::HostConsumed) == 17,
                  "RenderOp append-only: Classify=16, HostConsumed=17");

            // v6 candidate_list 带投机帧：三元组往返（F8 收口：min=6 后 v5 编码被编解码层
            // 拒绝，投机三元组功能由 v6 承载验证——v6 回包同样携带三元组）。
            taishen::ipc::CandidateListResponse v6src;
            v6src.seq = 7;
            v6src.sessionId = 0x5678ULL;
            v6src.pinyin = "ni";
            v6src.specFramesB64 = "3q2+7w==";
            v6src.specEpoch = 3;
            v6src.stateHash = 0xDEADBEEFCAFEULL;
            const std::string v6json =
                taishen::ipc::EncodeCandidateList(v6src, taishen::ipc::kRenderIpcVersion);
            taishen::ipc::CandidateListResponse v6dst;
            Check(taishen::ipc::DecodeCandidateList(v6json, v6dst) &&
                      v6dst.version == taishen::ipc::kRenderIpcVersion &&
                      v6dst.specFramesB64 == "3q2+7w==" &&
                      v6dst.specEpoch == 3 && v6dst.stateHash == 0xDEADBEEFCAFEULL,
                  "V6 EncodeCandidateList -> DecodeCandidateList spec triple round-trip ok");

            // 空帧：三字段全部省略（禁止 "AA==" 占位），解码回空串/0
            taishen::ipc::CandidateListResponse nospec;
            nospec.seq = 8;
            nospec.pinyin = "hao";
            const std::string nospecJson =
                taishen::ipc::EncodeCandidateList(nospec, taishen::ipc::kRenderIpcVersion);
            Check(nospecJson.find("specFramesB64") == std::string::npos &&
                      nospecJson.find("specEpoch") == std::string::npos &&
                      nospecJson.find("stateHash") == std::string::npos,
                  "V6 empty spec frames omit all three fields (no AA== placeholder)");
            taishen::ipc::CandidateListResponse nospecDst;
            Check(taishen::ipc::DecodeCandidateList(nospecJson, nospecDst) &&
                      nospecDst.specFramesB64.empty() && nospecDst.specEpoch == 0 &&
                      nospecDst.stateHash == 0,
                  "V6 candidate_list without spec fields decodes to empty/0");

            // 旧 v4 回包：即使三元组被置位也不得下发 v5 字段（Encode 版本门控行为）
            taishen::ipc::CandidateListResponse v4src = v6src;
            const std::string v4json = taishen::ipc::EncodeCandidateList(v4src, 4);
            Check(v4json.find("specFramesB64") == std::string::npos &&
                      v4json.find("specEpoch") == std::string::npos &&
                      v4json.find("stateHash") == std::string::npos,
                  "V4 EncodeCandidateList suppresses v5 spec fields for legacy clients");

            // host_consumed 编解码往返
            taishen::ipc::HostConsumedRequest hcSrc;
            hcSrc.sessionId = 0x9ABCULL;
            hcSrc.hostPid = 4321;
            hcSrc.baseHash = 0x1234567890ABCDEFULL;
            hcSrc.intentB64 = "YQ==";
            taishen::ipc::HostConsumedRequest hcDst;
            Check(taishen::ipc::DecodeHostConsumed(
                      taishen::ipc::EncodeHostConsumed(hcSrc), hcDst) &&
                      hcDst.version == taishen::ipc::kRenderIpcVersion &&
                      hcDst.sessionId == hcSrc.sessionId && hcDst.hostPid == 4321 &&
                      hcDst.baseHash == hcSrc.baseHash && hcDst.intentB64 == hcSrc.intentB64,
                  "V5 HostConsumedRequest encode/decode round-trip ok");
        }
    }

    // 2. SDDL 合法性（不含 AU，含 OW + AC + LPAC + LW 标签在当前 Windows 上有效）
    {
        const std::wstring sddl(taishen::ipc::kRenderPipeSddl);
        Check(sddl.find(L";;;AU)") == std::wstring::npos,
              "kRenderPipeSddl excludes broad AU grant");
        PSECURITY_DESCRIPTOR pSd = nullptr;
        const BOOL sdOk = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            taishen::ipc::kRenderPipeSddl, SDDL_REVISION_1, &pSd, nullptr);
        Check(sdOk != FALSE && pSd != nullptr, "kRenderPipeSddl valid (AC + LPAC + LW)");
        if (pSd != nullptr) {
            LocalFree(pSd);
        }
    }

    // 3. 端到端管道测试（在隔离测试管道与临时配置目录拉起同目录 taishen_server.exe，绝不触碰用户真实桌面常驻服务）
    const std::wstring dir = GetExeDir();
    const std::wstring serverExe = dir + L"taishen_server.exe";
    const std::wstring isoPipe =
        L"\\\\.\\pipe\\taishen-ime-test-e2e-" + std::to_wstring(GetCurrentProcessId());
    wchar_t tempBase[MAX_PATH] = {0};
    GetTempPathW(MAX_PATH, tempBase);
    const std::wstring testCfgDir =
        std::wstring(tempBase) + L"taishen_ipc_cfg_" + std::to_wstring(GetCurrentProcessId());
    CreateDirectoryW(testCfgDir.c_str(), nullptr);
    const std::wstring testCfgPath = testCfgDir + L"\\config.ini";
    auto writeTestConfig = [&](bool pageCommaPeriod) {
        std::ofstream ofs(testCfgPath, std::ios::binary | std::ios::trunc);
        if (ofs) {
            ofs << "key_page_extra="
                << (pageCommaPeriod ? "comma_period,minus_equal" : "minus_equal") << "\n";
            ofs << "pair_punct=1\n";
        }
    };
    writeTestConfig(false);

    auto spawnTestServer = [&](const std::wstring& pipe, const std::wstring& extraArgs) -> HANDLE {
        if (GetFileAttributesW(serverExe.c_str()) == INVALID_FILE_ATTRIBUTES) {
            return nullptr;
        }
        STARTUPINFOW si{};
        si.cb = sizeof(si);
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_HIDE;
        PROCESS_INFORMATION pi{};
        std::wstring cmd = L"\"" + serverExe + L"\" --test-pipe \"" + pipe + L"\"";
        if (!extraArgs.empty()) {
            cmd += L" ";
            cmd += extraArgs;
        }
        if (CreateProcessW(serverExe.c_str(), &cmd[0], nullptr, nullptr, FALSE,
                           CREATE_NO_WINDOW, nullptr, dir.c_str(), &si, &pi)) {
            CloseHandle(pi.hThread);
            Sleep(120);
            return pi.hProcess;
        }
        return nullptr;
    };

    auto killTestServer = [](HANDLE& hProc) {
        if (hProc != nullptr) {
            TerminateProcess(hProc, 0);
            WaitForSingleObject(hProc, 2000);
            CloseHandle(hProc);
            hProc = nullptr;
        }
    };

    HANDLE spawnedProc = spawnTestServer(
        isoPipe, L"--test-config-dir \"" + testCfgDir + L"\"");

    taishen::CRenderIpcClient client(isoPipe);

    // F4c：第一刀删除 16 路由后，测试侧按键必须携带 classify 意图（真实 DLL 亦然）。
    // 用服务端 classify（与 server 消费同源）从「上一帧 stateB64」算 intentB64；
    // 不吞键（Pass）时不带意图，与真实链路一致。
    std::string keyStateB64 = client.LastPongInfo().stateB64;
    auto sendKeyWithIntent = [&](taishen::CRenderIpcClient& cl, taishen::ipc::KeyInputRequest req,
                                 taishen::ipc::CandidateListResponse& resp, DWORD budgetMs) {
        std::vector<uint8_t> stateBytes;
        const std::string stateB64 =
            keyStateB64.empty() ? cl.LastPongInfo().stateB64 : keyStateB64;
        if (!stateB64.empty() && taishen::Base64Decode(stateB64, stateBytes) &&
            !stateBytes.empty()) {
            uint8_t verdict = taishen::kKeyVerdictPass;
            std::vector<uint8_t> intentBytes;
            if (cl.SendClassifySync(req.sessionId, req.rawVk != 0 ? req.rawVk : req.vk, 0, 0,
                                    stateBytes.data(), stateBytes.size(), verdict, &intentBytes,
                                    50) &&
                verdict == taishen::kKeyVerdictEatAndStep && !intentBytes.empty()) {
                req.intentB64 = taishen::Base64Encode(intentBytes.data(), intentBytes.size());
            }
        }
        const bool ok = cl.SendKeyInput(req, resp, budgetMs);
        if (ok && !resp.stateB64.empty()) {
            keyStateB64 = resp.stateB64;
        }
        return ok;
    };

    bool pingOk = false;
    bool dictReady = false;
    for (int i = 0; i < 120; ++i) {
        if (client.Ping()) {
            pingOk = true;
            if (client.LastPongInfo().dictReady) {
                dictReady = true;
                break;
            }
        }
        Sleep(50);
    }
    Check(pingOk, "Named pipe V4 Ping -> Pong with taishen_server.exe");
    Check(dictReady, "Server dictionary ready");
    Check(client.LastPongInfo().protocolVersion == taishen::wire::kProtocolVersion,
          "S6-1: V4 handshake returns matching wire protocolVersion");
    std::printf("[INFO] Server pong: v=%u dictReady=%d entries=%d uiAccess=%d band=%u trad=%d sp=%d "
                "serverIsa=%u graphIsa=%u graphGen=%llu hash=%s build=%s\n",
                client.LastPongInfo().version,
                client.LastPongInfo().dictReady ? 1 : 0,
                client.LastPongInfo().entries,
                client.LastPongInfo().uiAccess ? 1 : 0,
                client.LastPongInfo().windowBand,
                client.LastPongInfo().traditional ? 1 : 0,
                client.LastPongInfo().shuangpin ? 1 : 0,
                client.LastPongInfo().serverIsa,
                client.LastPongInfo().graphIsa,
                static_cast<unsigned long long>(client.LastPongInfo().graphGen),
                client.ClassifyGraphHash().c_str(),
                client.LastPongInfo().build.c_str());

    if (pingOk) {
        // 3a. 协议版本不一致校验（发 V1 ping/show 帧必须被拒绝并返回 error）
        HANDLE rawPipe = OpenRawPipeWithWait(isoPipe.c_str());
        Check(rawPipe != INVALID_HANDLE_VALUE, "Raw pipe connect for version-mismatch test");
        if (rawPipe != INVALID_HANDLE_VALUE) {
            const bool wrote = taishen::ipc::WritePipeFrame(rawPipe, "{\"v\":1,\"op\":\"ping\"}");
            std::string errReply;
            const bool read = wrote && taishen::ipc::ReadPipeFrame(rawPipe, errReply);
            taishen::ipc::PongInfo errInfo;
            const bool decoded = read && taishen::ipc::DecodePong(errReply, errInfo);
            Check(decoded && !errInfo.ok && errInfo.errorCode == "version_mismatch" &&
                  errInfo.expectedVersion == taishen::ipc::kRenderIpcVersion &&
                  errInfo.gotVersion == 1,
                  "Server rejects V1 handshake with version_mismatch error");
            CloseHandle(rawPipe);
        }

        // F4 #4: 非 ping 操作（show）版本不匹配也返回 version_mismatch error 帧
        {
            HANDLE showVerPipe = OpenRawPipeWithWait(isoPipe.c_str());
            if (showVerPipe != INVALID_HANDLE_VALUE) {
                const bool wrote = taishen::ipc::WritePipeFrame(
                    showVerPipe, "{\"v\":1,\"op\":\"show\",\"sid\":1}");
                std::string errReply;
                const bool read = wrote && taishen::ipc::ReadPipeFrame(showVerPipe, errReply);
                taishen::ipc::PongInfo errInfo;
                const bool decoded = read && taishen::ipc::DecodePong(errReply, errInfo);
                Check(decoded && !errInfo.ok && errInfo.errorCode == "version_mismatch" &&
                      errInfo.expectedVersion == taishen::ipc::kRenderIpcVersion &&
                      errInfo.gotVersion == 1,
                      "Server rejects V1 show op with version_mismatch error");
                CloseHandle(showVerPipe);
            } else {
                Check(false, "Raw pipe connect for V1 show error test");
            }
        }

        // F5: 伪造 hostPid 必须被服务端直接拒绝断开
        {
            HANDLE spoofPipe = OpenRawPipeWithWait(isoPipe.c_str());
            Check(spoofPipe != INVALID_HANDLE_VALUE, "Raw pipe connect for spoofed pid test");
            if (spoofPipe != INVALID_HANDLE_VALUE) {
                taishen::ipc::KeyInputRequest spoofReq;
                spoofReq.seq = 1;
                spoofReq.sessionId = 12345;
                spoofReq.hostPid = GetCurrentProcessId() + 1;
                spoofReq.vk = 'N';
                spoofReq.rawVk = 'N';
                spoofReq.fresh = true;
                const bool wrote = taishen::ipc::WritePipeFrame(
                    spoofPipe, taishen::ipc::EncodeKeyInput(spoofReq));
                std::string spoofReply;
                const bool gotReply = wrote && taishen::ipc::ReadPipeFrame(spoofPipe, spoofReply);
                Check(!gotReply, "Server rejects key_input with spoofed hostPid");
                CloseHandle(spoofPipe);
            }
        }

        // 确保 spoof 测试后客户端拥有干净健康的连接
        client.Disconnect();
        Check(client.Ping(), "Client reconnect after spoofed-pid test");

        // 3b. nihao KeyInput -> CandidateList 往返与延迟实测
        LARGE_INTEGER freq{};
        QueryPerformanceFrequency(&freq);
        const uint64_t sid = (static_cast<uint64_t>(GetCurrentProcessId()) << 32) | 1001ULL;
        const char* shortKeys = "NIHAO";
        taishen::ipc::CandidateListResponse resp;
        double shortTotalMs = 0.0;
        double shortMaxMs = 0.0;
        uint64_t seq = 1;
        for (int i = 0; shortKeys[i] != '\0'; ++i) {
            taishen::ipc::KeyInputRequest req;
            req.seq = seq++;
            req.sessionId = sid;
            req.hostPid = GetCurrentProcessId();
            req.vk = static_cast<uint32_t>(shortKeys[i]);
            req.rawVk = req.vk;
            req.asciiMode = false;
            req.fresh = (i == 0);
            LARGE_INTEGER t1{}, t2{};
            QueryPerformanceCounter(&t1);
            const bool ok = sendKeyWithIntent(client, req, resp, 200);
            QueryPerformanceCounter(&t2);
            const double ms = QpcToMs(t1, t2, freq);
            shortTotalMs += ms;
            shortMaxMs = (std::max)(shortMaxMs, ms);
            if (!ok) {
                Check(false, "SendKeyInput nihao key failed");
                break;
            }
        }
        std::printf("[INFO] nihao 5-key IPC: total=%.2fms maxKey=%.2fms pinyin=%s cands=%zu\n",
                    shortTotalMs, shortMaxMs, resp.pinyin.c_str(), resp.candidates.size());
        for (size_t i = 0; i < resp.candidates.size(); ++i) {
            const auto& c = resp.candidates[i];
            std::printf("  cand[%zu]: %s (tier=%u reasons=%u hasScore=%d score=%d)\n",
                        i, c.text.c_str(), c.tier, c.reasons,
                        c.hasScore ? 1 : 0, c.score);
        }
        Check(resp.eaten && resp.pinyin == "nihao" && !resp.candidates.empty() &&
              resp.candidates[0].text == "你好",
              "KeyInput(nihao) top candidate == 你好");
        Check(shortMaxMs < 50.0, "nihao max per-key RTT < 50ms");

        // 3c. 异步 Commit（走活跃候选索引学习，无返回）
        taishen::ipc::CommitRequest commit;
        commit.sessionId = sid;
        commit.hostPid = GetCurrentProcessId();
        commit.pinyin = "nihao";
        commit.word = "你好";
        commit.index = 0;
        Check(client.SendCommit(commit), "SendCommit nihao->你好 succeeded");

        // 3d. 14 键长句 zhongguorenmin 延迟实测（首轮冷态 + 次轮热态）
        const char* longKeys = "ZHONGGUORENMIN";
        for (int round = 0; round < 2; ++round) {
            double longTotalMs = 0.0;
            double longMaxMs = 0.0;
            for (int i = 0; longKeys[i] != '\0'; ++i) {
                taishen::ipc::KeyInputRequest req;
                req.seq = seq++;
                req.sessionId = sid;
                req.hostPid = GetCurrentProcessId();
                req.vk = static_cast<uint32_t>(longKeys[i]);
                req.rawVk = req.vk;
                req.asciiMode = false;
                req.fresh = (i == 0);
                LARGE_INTEGER t1{}, t2{};
                QueryPerformanceCounter(&t1);
                const bool ok = sendKeyWithIntent(client, req, resp, 200);
                QueryPerformanceCounter(&t2);
                const double ms = QpcToMs(t1, t2, freq);
                longTotalMs += ms;
                longMaxMs = (std::max)(longMaxMs, ms);
                if (!ok) {
                    Check(false, "SendKeyInput zhongguorenmin key failed");
                    break;
                }
            }
            std::printf("[INFO] zhongguorenmin 14-key IPC (round %d %s): total=%.2fms maxKey=%.2fms top1=%s\n",
                        round + 1, round == 0 ? "cold" : "warm",
                        longTotalMs, longMaxMs,
                        resp.candidates.empty() ? "(none)" : resp.candidates[0].text.c_str());
            Check(resp.pinyin == "zhongguorenmin" && !resp.candidates.empty() && longMaxMs < 50.0,
                  round == 0 ? "zhongguorenmin cold round per-key < 50ms"
                             : "zhongguorenmin warm round per-key < 50ms");
            if (round == 1) {
                // 阈值给数据：0.2.0 实测 14 键 warm 合计 54.22ms（maxKey 12.02ms），
                // 原 50ms 阈值贴着实测值，轻微抖动即失败；放宽到 150ms（约 2.7x 余量），
                // 仍能拦住数量级回归。用户体感的单键红线由上面的 longMaxMs < 50ms 守住。
                Check(longTotalMs < 150.0, "zhongguorenmin warm 14-key total < 150ms");
            }

            commit.pinyin = "zhongguorenmin";
            commit.word = "";
            client.SendCommit(commit);
        }

        // 3e. 渲染帧往返
        taishen::ipc::RenderCommand show;
        show.op = taishen::ipc::RenderOp::Show;
        show.sessionId = 99999;
        show.hostPid = GetCurrentProcessId();
        show.pinyin = "suanfa";
        show.candidates = {"算法", "算法语言"};
        show.caret = {300, 300, 302, 320};
        show.page = 0;
        show.totalPages = 1;
        Check(client.SendShow(show), "SendShow succeeded");
        Sleep(50);
        RECT moved = {320, 320, 322, 340};
        Check(client.SendMove(99999, moved), "SendMove succeeded");
        Sleep(50);
        Check(client.SendHide(99999), "SendHide succeeded");
        Check(client.SendReloadConfig(), "SendReloadConfig succeeded");
        Sleep(50);

        // 3f. F4：远程引擎简繁与双拼模式实时切换（并在结束前恢复简体全拼）
        {
            const uint32_t kClearFlags =
                taishen::ipc::kFlagHasTraditional | taishen::ipc::kFlagHasShuangpin;
            auto sendWord = [&](const char* keys, uint32_t flags) -> bool {
                commit.pinyin = "";
                commit.word = "";
                client.SendCommit(commit);
                for (int i = 0; keys[i] != '\0'; ++i) {
                    taishen::ipc::KeyInputRequest req;
                    req.seq = seq++;
                    req.sessionId = sid;
                    req.hostPid = GetCurrentProcessId();
                    req.vk = static_cast<uint32_t>(keys[i]);
                    req.rawVk = req.vk;
                    req.asciiMode = false;
                    req.fresh = (i == 0);
                    req.flags = flags;
                    if (!sendKeyWithIntent(client, req, resp, 50)) {
                        return false;
                    }
                }
                return true;
            };

            const bool tradOk = sendWord(
                "CESHI", kClearFlags | taishen::ipc::kFlagTraditional);
            Check(tradOk && !resp.candidates.empty() && resp.candidates[0].text == "測試",
                  "F4: Remote traditional toggle CESHI -> 測試");

            const bool simpOk = sendWord("CESHI", kClearFlags);
            Check(simpOk && !resp.candidates.empty() && resp.candidates[0].text == "测试",
                  "F4: Remote simplified restore CESHI -> 测试");

            const bool spOk = sendWord(
                "VS", kClearFlags | taishen::ipc::kFlagShuangpin);
            bool hasZhong = false;
            for (const auto& c : resp.candidates) {
                if (c.text == "中") {
                    hasZhong = true;
                    break;
                }
            }
            Check(spOk && resp.eaten && resp.pinyin == "vs" && hasZhong,
                  "F4: Remote shuangpin toggle VS -> vs/中");

            // 恢复全拼简体并清会话
            sendWord("NI", kClearFlags);
            commit.pinyin = "";
            commit.word = "";
            client.SendCommit(commit);
        }

        // 3g. IPC v6 收口（F8 任务单 D1）：min_ipc_version=6，旧版本握手一律
        //     version_mismatch 干净拒绝（Fail-Fast，单真源不混跑）。旧 DLL(v2/v3/v5)
        //     连新 server 不再被接受——宿主侧 TryHealVersionMismatch 自愈重启服务端。
        for (uint32_t legacyVer : {2u, 3u, 5u}) {
            HANDLE legacyPipe = OpenRawPipeWithWait(isoPipe.c_str());
            Check(legacyPipe != INVALID_HANDLE_VALUE,
                  legacyVer == 2u ? "Raw pipe connect for V2 reject test"
                  : legacyVer == 3u ? "Raw pipe connect for V3 reject test"
                                    : "Raw pipe connect for V5 reject test");
            if (legacyPipe != INVALID_HANDLE_VALUE) {
                const std::string legacyPing =
                    "{\"v\":" + std::to_string(legacyVer) +
                    ",\"op\":\"ping\",\"sid\":0,\"pid\":" +
                    std::to_string(GetCurrentProcessId()) + "}";
                std::string legacyReply;
                taishen::ipc::PongInfo legacyPong;
                const bool gotReply =
                    taishen::ipc::WritePipeFrame(legacyPipe, legacyPing) &&
                    taishen::ipc::ReadPipeFrame(legacyPipe, legacyReply) &&
                    taishen::ipc::DecodePong(legacyReply, legacyPong);
                Check(gotReply && !legacyPong.ok &&
                          legacyPong.errorCode == "version_mismatch" &&
                          legacyPong.expectedVersion == taishen::ipc::kRenderIpcVersion &&
                          legacyPong.gotVersion == legacyVer,
                      legacyVer == 2u
                          ? "Server rejects V2 handshake with version_mismatch (min=6 fail-fast)"
                          : legacyVer == 3u
                              ? "Server rejects V3 handshake with version_mismatch (min=6 fail-fast)"
                              : "Server rejects V5 handshake with version_mismatch (min=6 fail-fast)");
                CloseHandle(legacyPipe);
            }
        }

        // 3h. S0.5-5：ISA v1 分类图装载、零 IPC 本地吞键判定、配置变更重推与 key_input 附带推图
        {
            Check(client.HasClassifyGraph() && !client.NeedsSyncClassifyFallback(),
                  "S0.5-5: V4 client loaded ISA v1 classify.bin on handshake");
            Check(client.ClassifyGraphIsa() == taishen::kSupportedInterpIsa &&
                  client.ClassifyGraphGen() >= 1 &&
                  client.ClassifyGraphHash().size() == 32 &&
                  !client.LastServerStatePostcard().empty(),
                  "S0.5-5: classify.bin metadata (isa=1, gen>=1, hash32) & EditState postcard present");

            taishen::EditStateCache cnState;
            std::vector<uint8_t> intent;
            Check(client.ClassifyKey(cnState, 'A', 0, taishen::kInterpCapsLower, sid, &intent) ==
                      taishen::kKeyVerdictEatAndStep && !intent.empty(),
                  "S0.5-5: local interp eats CN 'A' with intent");

            taishen::EditStateCache enState;
            enState.SetAscii(true);
            Check(client.ClassifyKey(enState, 'A', 0, taishen::kInterpCapsLower, sid) ==
                      taishen::kKeyVerdictPass,
                  "S0.5-5: local interp passes ASCII 'A'");

            taishen::EditStateCache secState;
            secState.bufferUtf8 = "ni";
            secState.cursor = 2;
            secState.pageLen = 5;
            secState.SetSecure(true);
            Check(client.ClassifyKey(secState, VK_SPACE, taishen::kInterpModCtrl, 0, sid) ==
                      taishen::kKeyVerdictPass &&
                  client.ClassifyKey(secState, 'A', 0, 0, sid) == taishen::kKeyVerdictPass,
                  "S0.5-5: N11 SECURE always passes even Ctrl+Space & 'A'");

            taishen::EditStateCache vimState;
            vimState.SetVimApp(true);
            Check(client.ClassifyKey(vimState, VK_ESCAPE, 0, 0, sid) == taishen::kKeyVerdictPass &&
                  client.ClassifyKey(vimState, 'C', taishen::kInterpModCtrl, 0, sid) ==
                      taishen::kKeyVerdictPass,
                  "S0.5-5: Vim app passes Esc & Ctrl+C");

            // E1：Esc 组字 Cancel 吞键——buffer 非空 + Esc → EatAndStep + 意图；空闲态 Esc → Pass。
            // （Vim 透传已由上方 vimState 断言覆盖；规则 2 优先于组字 Cancel 规则。）
            taishen::EditStateCache escActiveSt;
            escActiveSt.bufferUtf8 = "ni";
            escActiveSt.cursor = 2;
            std::vector<uint8_t> escIntent;
            Check(client.ClassifyKey(escActiveSt, VK_ESCAPE, 0, taishen::kInterpCapsLower, sid,
                                     &escIntent) == taishen::kKeyVerdictEatAndStep &&
                      !escIntent.empty(),
                  "E1: Esc during composition eats with intent (Cancel)");
            taishen::EditStateCache escIdleSt;
            Check(client.ClassifyKey(escIdleSt, VK_ESCAPE, 0, taishen::kInterpCapsLower, sid) ==
                      taishen::kKeyVerdictPass,
                  "E1: idle Esc passes through");

            // V0.5.10 / B-20：Shift/CapsLock 字母经 ClassifyKey 产出 CommitChar（直接上屏大写），
            // caps=ShiftUpper/CapsLock → 大写；CapsLock+Shift → 小写。
            taishen::EditStateCache shiftSt;
            std::vector<uint8_t> shiftIntent;
            Check(client.ClassifyKey(shiftSt, 'R', taishen::kInterpModShift,
                                     taishen::kInterpCapsShiftUpper, sid, &shiftIntent) ==
                          taishen::kKeyVerdictEatAndStep &&
                      !shiftIntent.empty() &&
                      shiftIntent[0] == taishen::keyintent::kTagCommitChar,
                  "E1: Shift+R eats with CommitChar intent (direct output)");
            taishen::DecodedKeyIntent shiftDec;
            Check(!shiftIntent.empty() &&
                      taishen::DecodeKeyIntentPostcard(shiftIntent.data(),
                                                       shiftIntent.size(), shiftDec) &&
                      shiftDec.TextUtf8() == "R",
                  "E1: Shift+R (caps=ShiftUpper) outputs uppercase R");
            std::vector<uint8_t> shiftUIntent;
            Check(client.ClassifyKey(shiftSt, 'U', taishen::kInterpModShift,
                                     taishen::kInterpCapsShiftUpper, sid, &shiftUIntent) ==
                          taishen::kKeyVerdictEatAndStep,
                  "E1: Shift+U eats with intent");
            taishen::DecodedKeyIntent shiftUDec;
            Check(!shiftUIntent.empty() &&
                      taishen::DecodeKeyIntentPostcard(shiftUIntent.data(),
                                                       shiftUIntent.size(), shiftUDec) &&
                      shiftUDec.TextUtf8() == "U",
                  "E1: Shift+U (caps=ShiftUpper) outputs uppercase U");

            // A2 回归：ni 有候选时 ,/./?/! 必须 EatAndStep（d698029 全局 page_len 守卫曾判 Pass 穿透）
            taishen::EditStateCache punctSt;
            punctSt.bufferUtf8 = "ni";
            punctSt.cursor = 2;
            punctSt.pageLen = 5;
            std::vector<uint8_t> punctIntent;
            Check(client.ClassifyKey(punctSt, VK_OEM_COMMA, 0, taishen::kInterpCapsLower, sid,
                                     &punctIntent) == taishen::kKeyVerdictEatAndStep,
                  "A2: ',' with candidates must eat");
            taishen::DecodedKeyIntent punctDec;
            Check(!punctIntent.empty() &&
                      taishen::DecodeKeyIntentPostcard(punctIntent.data(), punctIntent.size(),
                                                       punctDec) &&
                      punctDec.TextUtf8() == "\xEF\xBC\x8C",
                  "A2: ',' with candidates outputs fullwidth comma");
            Check(client.ClassifyKey(punctSt, VK_OEM_PERIOD, 0, taishen::kInterpCapsLower, sid) ==
                      taishen::kKeyVerdictEatAndStep,
                  "A2: '.' with candidates must eat");
            Check(client.ClassifyKey(punctSt, VK_OEM_2, taishen::kInterpModShift,
                                     taishen::kInterpCapsLower, sid) ==
                      taishen::kKeyVerdictEatAndStep,
                  "A2: '?' with candidates must eat");
            Check(client.ClassifyKey(punctSt, '1', taishen::kInterpModShift,
                                     taishen::kInterpCapsLower, sid) ==
                      taishen::kKeyVerdictEatAndStep,
                  "A2: '!' with candidates must eat");

            // 修改临时 config.ini 开启 page_comma_period=1，校验 reload 推新图且行为立即切换
            const uint64_t genBefore = client.ClassifyGraphGen();
            const std::string hashBefore = client.ClassifyGraphHash();
            taishen::EditStateCache pageSt;
            pageSt.bufferUtf8 = "ni";
            pageSt.cursor = 2;
            pageSt.pageLen = 5;
            pageSt.SetAsciiPunct(true); // 英文标点态下关闭 page_comma_period 时 ',' 应 Pass
            Check(client.ClassifyKey(pageSt, VK_OEM_COMMA, 0, 0, sid) == taishen::kKeyVerdictPass,
                  "S0.5-5: before config reload, ',' passes in asciiPunct with page_comma_period=0");

            writeTestConfig(true);
            Check(client.SendReloadConfig() && client.RefreshClassifyGraph(100),
                  "S0.5-5: SendReloadConfig + RefreshClassifyGraph ok");
            Check(client.ClassifyGraphGen() > genBefore &&
                  client.ClassifyGraphHash() != hashBefore &&
                  client.HasClassifyGraph(),
                  "S0.5-5: config reload incremented graphGen & updated graphHash");
            Check(client.ClassifyKey(pageSt, VK_OEM_COMMA, 0, 0, sid) ==
                      taishen::kKeyVerdictEatAndStep,
                  "S0.5-5: after config reload, ',' eats (PagePrev) in updated classify.bin");

            // 校验 key_input 附带推图（陈旧 graphGen 触发服务端自动回传最新 classify.bin）
            taishen::CRenderIpcClient staleClient(isoPipe);
            Check(staleClient.Ping() && staleClient.ClassifyGraphGen() == client.ClassifyGraphGen(),
                  "S0.5-5: second client syncs latest graphGen on handshake");
            writeTestConfig(false);
            Check(client.SendReloadConfig(), "S0.5-5: restore page_comma_period=0 via reload");
            Sleep(50);
            taishen::ipc::KeyInputRequest piggyReq;
            piggyReq.seq = 1;
            piggyReq.sessionId = sid + 7;
            piggyReq.hostPid = GetCurrentProcessId();
            piggyReq.vk = 'N';
            piggyReq.rawVk = 'N';
            piggyReq.fresh = true;
            taishen::ipc::CandidateListResponse piggyResp;
            const uint64_t staleGenBefore = staleClient.ClassifyGraphGen();
            Check(staleClient.SendKeyInput(piggyReq, piggyResp, 200) &&
                  !piggyResp.stateB64.empty() &&
                  !piggyResp.graphB64.empty() &&
                  staleClient.ClassifyGraphGen() > staleGenBefore &&
                  staleClient.ClassifyKey(pageSt, VK_OEM_COMMA, 0, 0, sid) ==
                      taishen::kKeyVerdictPass,
                  "S0.5-5: key_input piggybacks updated classify.bin & EditState on graphGen drift");
            staleClient.Disconnect();
        }

        // 3i. B1/F5：SurroundingSync 透传上报 + StepEvent 标点端到端（真实 taishen_server 管道）。
        //     覆盖 3.14 保半角、after_digit 清零、配对符 caretDelta、Shift+数字标点提交。
        //     权威语义对齐 core::step 测试 b1_after_digit_surrounding_sync_and_buffer_entry_reset。
        {
            const uint64_t f5Sid =
                (static_cast<uint64_t>(GetCurrentProcessId()) << 32) | 2050ULL;
            std::string f5StateB64; // 权威态跟踪（SurroundingSync / key_input 回包）
            // 缓冲态跟踪：req.fresh 语义 = 「开始新输入」，仅当缓冲空且非组词时为 true。
            // 缓冲非空时发 fresh=true 会触发 server 跨输入 Reset，清掉已累积拼音
            // （F5-3/5 buffer=ni 红灯根因；对齐 3b 的 req.fresh=(i==0) 与 TSF 生产路径
            //  req.fresh = !HasBuffer() && !inCompose）。
            bool f5BufferNonEmpty = false;

            auto syncF5 = [&](const std::string& before,
                              taishen::ipc::CandidateListResponse& r) -> bool {
                const bool ok = client.SendSurroundingSync(f5Sid, before, "", r);
                if (ok && !r.stateB64.empty()) {
                    f5StateB64 = r.stateB64;
                }
                if (ok) {
                    f5BufferNonEmpty = !r.pinyin.empty() || r.inCompose;
                }
                return ok;
            };
            auto sendKeyF5 = [&](uint32_t vk, uint32_t interpMods,
                                 taishen::ipc::CandidateListResponse& r) -> bool {
                taishen::ipc::KeyInputRequest req;
                req.seq = seq++;
                req.sessionId = f5Sid;
                req.hostPid = GetCurrentProcessId();
                req.vk = vk;
                req.rawVk = vk;
                req.modifiers =
                    ((interpMods & taishen::kInterpModShift) != 0
                         ? taishen::ipc::kModShift
                         : 0u) |
                    ((interpMods & taishen::kInterpModCtrl) != 0
                         ? taishen::ipc::kModCtrl
                         : 0u);
                req.asciiMode = false;
                req.fresh = !f5BufferNonEmpty;
                // LastPongInfo().stateB64 是 BuildInitialEditStateB64 的干净初始态
                const std::string stateB64 =
                    f5StateB64.empty() ? client.LastPongInfo().stateB64 : f5StateB64;
                std::vector<uint8_t> stateBytes;
                if (!stateB64.empty() && taishen::Base64Decode(stateB64, stateBytes) &&
                    !stateBytes.empty()) {
                    uint8_t verdict = taishen::kKeyVerdictPass;
                    std::vector<uint8_t> intentBytes;
                    if (client.SendClassifySync(f5Sid, vk, interpMods, 0,
                                                stateBytes.data(), stateBytes.size(),
                                                verdict, &intentBytes, 50) &&
                        verdict == taishen::kKeyVerdictEatAndStep &&
                        !intentBytes.empty()) {
                        req.intentB64 =
                            taishen::Base64Encode(intentBytes.data(), intentBytes.size());
                    }
                }
                const bool ok = client.SendKeyInput(req, r, 200);
                if (ok && !r.stateB64.empty()) {
                    f5StateB64 = r.stateB64;
                }
                if (ok) {
                    f5BufferNonEmpty = !r.pinyin.empty() || r.inCompose;
                }
                return ok;
            };

            // 会话建立：首个 key_input 令 server Reset 并置 activeInputSessionId=f5Sid；
            // 后续同 sid 的 SurroundingSync / key_input 不再被跨会话 Reset 清掉权威态。
            // 用空缓冲态 Pass 的 '8' 键（无 intent，Reset 后状态保持干净）。
            taishen::ipc::CandidateListResponse r;
            Check(sendKeyF5('8', 0, r), "F5: session-establish key_input ok");

            // 断言 1：surrounding_sync("3") → '.' 半角 '.'，再按 '.' → 全角 '。'
            Check(syncF5("3", r), "F5-1: SurroundingSync(before=3) ok");
            Check(r.afterDigit, "F5-1: SurroundingSync(3) -> afterDigit=true");
            Check(sendKeyF5(VK_OEM_PERIOD, 0, r), "F5-1: send '.' ok");
            Check(r.committed == ".", "F5-1: after digit '.' -> halfwidth .");
            Check(!r.afterDigit, "F5-1: '.' commit clears afterDigit");
            Check(sendKeyF5(VK_OEM_PERIOD, 0, r), "F5-1: send '.' again ok");
            Check(r.committed == "。", "F5-1: second '.' -> fullwidth 。");

            // 断言 2：surrounding_sync("3") → surrounding_sync(" ") → '.' → '。'
            Check(syncF5("3", r), "F5-2: SurroundingSync(3) ok");
            Check(r.afterDigit, "F5-2: afterDigit=true after sync(3)");
            Check(syncF5(" ", r), "F5-2: SurroundingSync(space) ok");
            Check(!r.afterDigit, "F5-2: sync(space) clears afterDigit");
            Check(sendKeyF5(VK_OEM_PERIOD, 0, r), "F5-2: send '.' ok");
            Check(r.committed == "。", "F5-2: '.' after space-sync -> fullwidth 。");

            // 断言 3：surrounding_sync("1") → n → i → '.' → '你。'（全角）。
            // 注：任务单原断言「返回 你.」与 core 权威测试相反；core::step 字母入缓冲即清
            // after_digit（step.rs:805），1+ni+. 必须输出 你。（b1_after_digit...:3435）。
            Check(syncF5("1", r), "F5-3: SurroundingSync(1) ok");
            Check(r.afterDigit, "F5-3: afterDigit=true after sync(1)");
            Check(sendKeyF5('N', 0, r), "F5-3: send n ok");
            Check(!r.afterDigit, "F5-3: letter into buffer clears afterDigit");
            Check(sendKeyF5('I', 0, r), "F5-3: send i ok");
            Check(r.pinyin == "ni", "F5-3: buffer=ni");
            Check(sendKeyF5(VK_OEM_PERIOD, 0, r), "F5-3: send '.' ok");
            Check(r.committed == "你。", "F5-3: 1+ni+. -> 你。 (fullwidth, not 你.)");

            // 断言 4：配对符 caretDelta==-1，双字符破折号 caretDelta==0
            Check(sendKeyF5('9', taishen::kInterpModShift, r), "F5-4: send Shift+9 ok");
            Check(r.committed == "（）", "F5-4: Shift+9 -> （）");
            Check(r.caretDelta == -1, "F5-4: pair symbol caretDelta == -1");
            Check(sendKeyF5(VK_OEM_MINUS, taishen::kInterpModShift, r),
                  "F5-4: send Shift+- ok");
            Check(r.committed == "——", "F5-4: Shift+- -> ——");
            Check(r.caretDelta == 0, "F5-4: two-char dash caretDelta == 0");

            // 断言 5：Shift+1（！）/ Shift+0（））空缓冲与 ni 有候选两态均正常提交
            Check(sendKeyF5('1', taishen::kInterpModShift, r),
                  "F5-5: send Shift+1 (empty buffer) ok");
            Check(r.committed == "！", "F5-5: Shift+1 empty buffer -> ！");
            Check(sendKeyF5('0', taishen::kInterpModShift, r),
                  "F5-5: send Shift+0 (empty buffer) ok");
            Check(r.committed == "）", "F5-5: Shift+0 empty buffer -> ）");
            Check(sendKeyF5('N', 0, r), "F5-5: send n ok");
            Check(sendKeyF5('I', 0, r), "F5-5: send i ok");
            Check(r.pinyin == "ni", "F5-5: buffer=ni");
            Check(sendKeyF5('1', taishen::kInterpModShift, r),
                  "F5-5: send Shift+1 (ni candidates) ok");
            Check(r.committed == "你！", "F5-5: Shift+1 with ni -> 你！");

            // 断言 6：非配对态引号 " 连按两次交替输出 “ / ”（权威 stateB64 驱动）。
            // 临时切 pair_punct=0，测后恢复。
            {
                // 显式作用域：ofs 出作用域即析构、配置 flush 到盘，再触发 reload，
                // 避免 server 读到未落盘的旧配置（F5-6 红灯根因：pair_punct 未生效）。
                {
                    std::ofstream ofs(testCfgPath, std::ios::binary | std::ios::trunc);
                    if (ofs) {
                        ofs << "key_page_extra=minus_equal\n";
                        ofs << "pair_punct=0\n";
                    }
                }
                const uint64_t quoteGenBefore = client.ClassifyGraphGen();
                Check(client.SendReloadConfig() && client.RefreshClassifyGraph(100),
                      "F5-6: reload pair_punct=0 config");
                Check(client.ClassifyGraphGen() > quoteGenBefore,
                      "F5-6: classify graph rebuilt after pair_punct=0 reload");
                taishen::ipc::CandidateListResponse q;
                Check(sendKeyF5(VK_OEM_7, taishen::kInterpModShift, q),
                      "F5-6: send quote (1st) ok");
                Check(q.committed == "\xE2\x80\x9C", "F5-6: 1st quote -> “ (open)");
                Check(sendKeyF5(VK_OEM_7, taishen::kInterpModShift, q),
                      "F5-6: send quote (2nd) ok");
                Check(q.committed == "\xE2\x80\x9D", "F5-6: 2nd quote -> ” (close)");
                writeTestConfig(false);
                Check(client.SendReloadConfig() && client.RefreshClassifyGraph(100),
                      "F5-6: restore pair_punct=1 config");
            }

            // 断言 7（DLL 层）：EditStateCache 空缓冲中文态 → ReportSurroundingPassthrough('1')
            // → afterDigit=true → 本地图 ClassifyKey('.') 产出半角 '.'
            {
                taishen::EditStateCache dllSt;
                taishen::ReportSurroundingPassthrough(dllSt, client, f5Sid, '1', '1',
                                                      false, false, false);
                Check(dllSt.afterDigit,
                      "F5-7: DLL report(1) -> EditStateCache.afterDigit=true");
                std::vector<uint8_t> dotIntent;
                Check(client.ClassifyKey(dllSt, VK_OEM_PERIOD, 0, taishen::kInterpCapsLower,
                                         f5Sid, &dotIntent) == taishen::kKeyVerdictEatAndStep,
                      "F5-7: DLL afterDigit=true '.' eats");
                taishen::DecodedKeyIntent dotDec;
                Check(!dotIntent.empty() &&
                          taishen::DecodeKeyIntentPostcard(dotIntent.data(),
                                                           dotIntent.size(), dotDec) &&
                          dotDec.TextUtf8() == ".",
                      "F5-7: DLL afterDigit=true '.' -> halfwidth .");
                // 幂等语义：数字重报不改状态；非数字透传上报才清 0。
                // 注：OnKeyDown/ImeToAsciiEx 的调用点无自动化覆盖，靠真机 [PUNCT] 日志验证。
                taishen::ReportSurroundingPassthrough(dllSt, client, f5Sid, '1', '1',
                                                      false, false, false);
                Check(dllSt.afterDigit,
                      "F5-7: second report(1) keeps afterDigit=true (idempotent)");
                taishen::ReportSurroundingPassthrough(dllSt, client, f5Sid, VK_SPACE, VK_SPACE,
                                                      false, false, false);
                Check(!dllSt.afterDigit,
                      "F5-7: non-digit passthrough report clears afterDigit");
            }
        }
    }

    client.Disconnect();
    killTestServer(spawnedProc);
    DeleteFileW(testCfgPath.c_str());
    // Why: testCfgDir 被后续 S6(1578/1625) 与 F4c(1961) 段复用为父目录。此处若删除，
    // F4c 的 CreateDirectoryW(diff_b) 会因父目录不存在而失败，writeDiffCfg 写不出
    // config.ini，server 读不到 user_dict_path 便回落共享 APPDATA 用户库（含 逆向/你妈
    // 等墙钟衰减用户词），引入跨进程候选非确定性（A1-bis 根因）。故只删 config.ini，保留目录。

    // 4. 客户端协议失配持久化标记、30s 限频重连与成功自清验证（独立模拟管道）
    {
        const std::wstring mockPipeName =
            L"\\\\.\\pipe\\taishen-ime-test-mismatch-" +
            std::to_wstring(GetCurrentProcessId());
        std::atomic<bool> stop{false};
        std::atomic<bool> replyValid{false};
        std::atomic<bool> serverReady{false};
        std::atomic<int> acceptCount{0};

        std::thread mockServer([&]() {
            while (!stop.load()) {
                HANDLE hPipe = CreateNamedPipeW(
                    mockPipeName.c_str(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    4,
                    taishen::ipc::kMaxFrameBytes,
                    taishen::ipc::kMaxFrameBytes,
                    0,
                    nullptr);
                if (hPipe == INVALID_HANDLE_VALUE) {
                    Sleep(10);
                    continue;
                }
                serverReady.store(true);

                HANDLE hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
                if (hEvent == nullptr) {
                    CloseHandle(hPipe);
                    break;
                }
                OVERLAPPED ov{};
                ov.hEvent = hEvent;
                bool connected = false;
                if (ConnectNamedPipe(hPipe, &ov)) {
                    connected = true;
                } else {
                    const DWORD err = GetLastError();
                    if (err == ERROR_PIPE_CONNECTED) {
                        connected = true;
                    } else if (err == ERROR_IO_PENDING) {
                        while (!stop.load()) {
                            const DWORD w = WaitForSingleObject(hEvent, 20);
                            if (w == WAIT_OBJECT_0) {
                                DWORD dummy = 0;
                                connected = GetOverlappedResult(hPipe, &ov, &dummy, FALSE) != FALSE;
                                break;
                            }
                            if (w != WAIT_TIMEOUT) {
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
                CloseHandle(hEvent);

                if (!connected || stop.load()) {
                    CloseHandle(hPipe);
                    continue;
                }

                acceptCount.fetch_add(1);
                std::string reqFrame;
                if (!replyValid.load()) {
                    if (taishen::ipc::ReadPipeFrameTimed(hPipe, reqFrame, 500)) {
                        taishen::ipc::WritePipeFrameTimed(
                            hPipe,
                            "{\"v\":5,\"op\":\"error\",\"ok\":0,\"code\":\"version_mismatch\","
                            "\"expected\":5,\"got\":4}",
                            500);
                        FlushFileBuffers(hPipe);
                    }
                } else {
                    while (!stop.load() &&
                           taishen::ipc::ReadPipeFrameTimed(hPipe, reqFrame, 500)) {
                        uint32_t ver = 0;
                        std::string op;
                        std::string replyFrame;
                        if (taishen::ipc::PeekEnvelope(reqFrame, ver, op) &&
                            (op == "open_settings" || op == "toggle_voice")) {
                            replyFrame = taishen::ipc::EncodeAckReply(true, op == "toggle_voice");
                        } else {
                            replyFrame = taishen::ipc::EncodePongReply(true, 100, "mock-v3");
                        }
                        taishen::ipc::WritePipeFrameTimed(hPipe, replyFrame, 500);
                    }
                }
                DisconnectNamedPipe(hPipe);
                CloseHandle(hPipe);
            }
        });

        for (int i = 0; i < 100 && !serverReady.load(); ++i) {
            Sleep(10);
        }
        WaitNamedPipeW(mockPipeName.c_str(), 500);

        taishen::CRenderIpcClient mismatchClient(mockPipeName);
        Check(!mismatchClient.IsProtocolIncompatible(),
              "Mismatch client starts compatible");

        taishen::ipc::KeyInputRequest keyReq;
        keyReq.seq = 1;
        keyReq.sessionId = 777;
        keyReq.hostPid = GetCurrentProcessId();
        keyReq.vk = 'N';
        keyReq.rawVk = 'N';
        keyReq.fresh = true;
        taishen::ipc::CandidateListResponse keyResp;
        Check(!mismatchClient.SendKeyInput(keyReq, keyResp, 50),
              "SendKeyInput fails on v4 version_mismatch reply");
        Check(mismatchClient.IsProtocolIncompatible(),
              "IsProtocolIncompatible persists true after handshake mismatch");
        Check(acceptCount.load() == 1,
              "Mock server accepted exactly 1 connection on mismatch");

        keyReq.seq = 2;
        Check(!mismatchClient.SendKeyInput(keyReq, keyResp, 50),
              "Second SendKeyInput returns false immediately during mismatch window");
        Check(!mismatchClient.TryReconnectIfMismatchDue(),
              "TryReconnectIfMismatchDue throttles within 30s window");
        Check(acceptCount.load() == 1,
              "Zero reconnects/writes occurred during 30s mismatch window");

        replyValid.store(true);
        for (int w = 0; w < 20 && !WaitNamedPipeW(mockPipeName.c_str(), 50); ++w) {
            Sleep(10);
        }
        Check(mismatchClient.Ping(),
              "Explicit Ping recovers when mock server upgrades to v3");
        Check(!mismatchClient.IsProtocolIncompatible(),
              "IsProtocolIncompatible clears after valid v3 handshake");

        // V1.2 客户端 SendOpenSettings / SendToggleVoice 命名管道端到端验证
        Check(mismatchClient.SendOpenSettings(6, 200),
              "SendOpenSettings IPC ack round-trip ok");
        bool voiceListening = false;
        Check(mismatchClient.SendToggleVoice(&voiceListening, 200) && voiceListening,
              "SendToggleVoice IPC ack round-trip ok");

        mismatchClient.Disconnect();
        stop.store(true);
        mockServer.join();
    }

    // 5. V2.1 指数短探测重连（50 -> 150 -> 500 ms）与延迟就绪快速恢复验证
    {
        const std::wstring missingPipeName =
            L"\\\\.\\pipe\\taishen-ime-test-missing-" +
            std::to_wstring(GetCurrentProcessId());
        taishen::CRenderIpcClient backoffClient(missingPipeName);
        taishen::ipc::KeyInputRequest req;
        req.seq = 1;
        req.sessionId = 888;
        req.hostPid = GetCurrentProcessId();
        req.vk = 'N';
        req.rawVk = 'N';
        req.fresh = true;
        taishen::ipc::CandidateListResponse resp;

        // 5a: 连续失败按 50ms -> 150ms -> 500ms 步进，而非 5s 黑洞
        Check(!backoffClient.SendKeyInput(req, resp, 45) &&
              backoffClient.ConsecutiveFailCount() == 1 &&
              backoffClient.IsInHardBackoff(),
              "V2.1 fail #1 enters ~50ms backoff");
        Check(!backoffClient.SendKeyInput(req, resp, 45) &&
              backoffClient.ConsecutiveFailCount() == 1,
              "V2.1 call inside 50ms backoff skips IPC cleanly");
        Sleep(75);
        Check(!backoffClient.IsInHardBackoff(),
              "V2.1 fail #1 ~50ms backoff expires before 75ms (no 5s blackhole)");

        req.seq = 2;
        Check(!backoffClient.SendKeyInput(req, resp, 45) &&
              backoffClient.ConsecutiveFailCount() == 2 &&
              backoffClient.IsInHardBackoff(),
              "V2.1 fail #2 enters ~150ms backoff");
        Sleep(70);
        Check(backoffClient.IsInHardBackoff(),
              "V2.1 fail #2 stays in 150ms backoff at 70ms");
        Sleep(125);
        Check(!backoffClient.IsInHardBackoff(),
              "V2.1 fail #2 ~150ms backoff expires");

        req.seq = 3;
        Check(!backoffClient.SendKeyInput(req, resp, 45) &&
              backoffClient.ConsecutiveFailCount() == 3 &&
              backoffClient.IsInHardBackoff(),
              "V2.1 fail #3 enters ~500ms backoff");
        Sleep(200);
        Check(backoffClient.IsInHardBackoff(),
              "V2.1 fail #3 stays in 500ms backoff at 200ms");

        // 5b: server 延迟 80ms 就绪时，纯走 SendKeyInput 在 1s 内自动恢复并清零计数
        const std::wstring recoverPipeName =
            L"\\\\.\\pipe\\taishen-ime-test-recover-" +
            std::to_wstring(GetCurrentProcessId());
        std::atomic<bool> stopRecover{false};
        std::thread delayedServer([&]() {
            Sleep(80);
            while (!stopRecover.load()) {
                HANDLE hPipe = CreateNamedPipeW(
                    recoverPipeName.c_str(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    2,
                    taishen::ipc::kMaxFrameBytes,
                    taishen::ipc::kMaxFrameBytes,
                    0,
                    nullptr);
                if (hPipe == INVALID_HANDLE_VALUE) {
                    Sleep(10);
                    continue;
                }
                HANDLE hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
                if (hEvent == nullptr) {
                    CloseHandle(hPipe);
                    break;
                }
                OVERLAPPED ov{};
                ov.hEvent = hEvent;
                bool connected = false;
                if (ConnectNamedPipe(hPipe, &ov)) {
                    connected = true;
                } else {
                    const DWORD err = GetLastError();
                    if (err == ERROR_PIPE_CONNECTED) {
                        connected = true;
                    } else if (err == ERROR_IO_PENDING) {
                        while (!stopRecover.load()) {
                            const DWORD w = WaitForSingleObject(hEvent, 20);
                            if (w == WAIT_OBJECT_0) {
                                DWORD dummy = 0;
                                connected = GetOverlappedResult(hPipe, &ov, &dummy, FALSE) != FALSE;
                                break;
                            }
                            if (w != WAIT_TIMEOUT) {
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
                CloseHandle(hEvent);

                if (connected && !stopRecover.load()) {
                    std::string frame;
                    while (!stopRecover.load() &&
                           taishen::ipc::ReadPipeFrameTimed(hPipe, frame, 200)) {
                        uint32_t ver = 0;
                        std::string op;
                        if (!taishen::ipc::PeekEnvelope(frame, ver, op)) {
                            break;
                        }
                        if (op == "ping") {
                            taishen::ipc::WritePipeFrameTimed(
                                hPipe,
                                taishen::ipc::EncodePongReply(true, 100, "mock-v2-recover"),
                                200);
                        } else if (op == "key_input") {
                            taishen::ipc::KeyInputRequest inReq;
                            if (taishen::ipc::DecodeKeyInput(frame, inReq)) {
                                taishen::ipc::CandidateListResponse outCand;
                                outCand.seq = inReq.seq;
                                outCand.sessionId = inReq.sessionId;
                                outCand.eaten = true;
                                outCand.pinyin = "ni";
                                outCand.preedit = "ni";
                                outCand.candidates = {{"你", 1, 1, 100, true}};
                                outCand.pageSize = 5;
                                taishen::ipc::WritePipeFrameTimed(
                                    hPipe, taishen::ipc::EncodeCandidateList(outCand), 200);
                            }
                        }
                    }
                }
                DisconnectNamedPipe(hPipe);
                CloseHandle(hPipe);
            }
        });

        LARGE_INTEGER freq{};
        QueryPerformanceFrequency(&freq);
        LARGE_INTEGER t0{}, tNow{};
        QueryPerformanceCounter(&t0);

        taishen::CRenderIpcClient recoverClient(recoverPipeName);
        taishen::ipc::KeyInputRequest rReq;
        rReq.seq = 1;
        rReq.sessionId = 999;
        rReq.hostPid = GetCurrentProcessId();
        rReq.vk = 'N';
        rReq.rawVk = 'N';
        rReq.fresh = true;
        taishen::ipc::CandidateListResponse rResp;

        const bool firstFail = !recoverClient.SendKeyInput(rReq, rResp, 45);
        Check(firstFail && recoverClient.ConsecutiveFailCount() == 1,
              "V2.1 initial SendKeyInput before server ready fails into 50ms probe");

        bool recovered = false;
        double recoverMs = 0.0;
        for (int iter = 0; iter < 50; ++iter) {
            Sleep(20);
            rReq.seq = static_cast<uint64_t>(iter + 2);
            if (recoverClient.SendKeyInput(rReq, rResp, 50)) {
                QueryPerformanceCounter(&tNow);
                recoverMs = QpcToMs(t0, tNow, freq);
                recovered = true;
                break;
            }
        }
        std::printf("[INFO] V2.1 delayed-ready recovery elapsed=%.2fms pinyin=%s cands=%zu\n",
                    recoverMs, rResp.pinyin.c_str(), rResp.candidates.size());
        Check(recovered && recoverMs < 1000.0 && rResp.eaten && rResp.pinyin == "ni" &&
              !rResp.candidates.empty() && rResp.candidates[0].text == "你" &&
              recoverClient.ConsecutiveFailCount() == 0 && !recoverClient.IsInHardBackoff(),
              "V2.1 recovers cleanly within < 1000ms and resets backoff state");

        recoverClient.Disconnect();
        stopRecover.store(true);
        delayedServer.join();
    }

    // 6. S0.5-6 回退路径、故障注入与 §7 兼容矩阵（x64 + x86 均执行）
    {
        auto waitServerReady = [](taishen::CRenderIpcClient& c) -> bool {
            for (int i = 0; i < 120; ++i) {
                if (c.Ping() && c.LastPongInfo().dictReady) {
                    return true;
                }
                Sleep(50);
            }
            return false;
        };

        const DWORD pid = GetCurrentProcessId();
        taishen::EditStateCache cnState;
        taishen::EditStateCache enState;
        enState.SetAscii(true);
        taishen::EditStateCache secState;
        secState.SetSecure(true);

        // 6p. F4c 路径覆盖计数：intent 键计 intentPath、legacy 键计 legacyPath。
        //     「legacyPath == 0」是删除 16 路由的门槛判据；本用例同时充当差分 harness 的路径守卫——
        //     证明 server 真的消费了 intentB64，而不是静默回落 16 路由导致差分「假通过」。
        {
            const std::wstring pipe6p =
                L"\\\\.\\pipe\\taishen-ime-test-pathcount-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(
                pipe6p, L"--test-config-dir \"" + testCfgDir + L"\"");
            taishen::CRenderIpcClient c(pipe6p);
            const bool ready = waitServerReady(c);

            bool intentOk = false;
            if (ready) {
                std::vector<uint8_t> stateBytes;
                std::vector<uint8_t> intentBytes;
                uint8_t verdict = taishen::kKeyVerdictPass;
                const bool classified =
                    taishen::Base64Decode(c.LastPongInfo().stateB64, stateBytes) &&
                    !stateBytes.empty() &&
                    c.SendClassifySync(1001, 'A', 0, 0, stateBytes.data(), stateBytes.size(),
                                       verdict, &intentBytes, 50) &&
                    verdict == taishen::kKeyVerdictEatAndStep && !intentBytes.empty();
                if (classified) {
                    taishen::ipc::KeyInputRequest req;
                    req.seq = 1;
                    req.sessionId = 1001;
                    req.hostPid = GetCurrentProcessId();
                    req.vk = 'A';
                    req.rawVk = 'A';
                    req.fresh = true;
                    req.intentB64 =
                        taishen::Base64Encode(intentBytes.data(), intentBytes.size());
                    taishen::ipc::CandidateListResponse resp;
                    intentOk = c.SendKeyInput(req, resp, 200) && resp.eaten && resp.pinyin == "a";
                }
            }
            const bool pingOk = ready && c.Ping();
            const taishen::ipc::PongInfo pathPong = c.LastPongInfo();
            Check(ready, "F4c path counters: isolated server ready");
            Check(intentOk, "F4c path counters: intentB64 key consumed by intent path");
            Check(pingOk && pathPong.intentPath == 1 && pathPong.legacyPath == 0,
                  "F4c path counters: intent key -> intentPath==1, legacyPath==0");
            c.Disconnect();
            killTestServer(proc);
        }

        // 6q. F4c 第二刀：删尽 16 条 vk 路由后，按键经 intentB64 → rt::StepEvent 唯一通路。
        //     严格覆盖新意图变体（Ctrl+Backspace 删音节、Tab/Shift+Tab 移光标）与隔音符 /
        //     Ctrl+Delete；特殊模式（计算器 / 大写 R / Unicode）序列做连通性校验。
        //     收尾断言 legacyPath==0（路由已删，legacy 分支不可达）。
        {
            const std::wstring pipe6q =
                L"\\\\.\\pipe\\taishen-ime-test-f4c-8class-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(
                pipe6q, L"--test-config-dir \"" + testCfgDir + L"\"");
            taishen::CRenderIpcClient c(pipe6q);
            const bool ready = waitServerReady(c);
            Check(ready, "F4c 8-class e2e: isolated server ready");

            if (ready) {
                const uint64_t sid = 2001;
                std::string state = c.LastPongInfo().stateB64;
                uint64_t seq = 1;
                taishen::ipc::CandidateListResponse resp;

                // 发单键：用服务端 classify（与 server 消费同源）从上一帧 stateB64 算 intentB64。
                auto send = [&](uint32_t vk, uint32_t mods, bool fresh) -> bool {
                    taishen::ipc::KeyInputRequest req;
                    req.seq = seq++;
                    req.sessionId = sid;
                    req.hostPid = GetCurrentProcessId();
                    req.vk = vk;
                    req.rawVk = vk;
                    req.modifiers = mods;
                    req.asciiMode = false;
                    req.fresh = fresh;
                    std::vector<uint8_t> stateBytes;
                    std::vector<uint8_t> intentBytes;
                    uint8_t verdict = taishen::kKeyVerdictPass;
                    if (!state.empty() && taishen::Base64Decode(state, stateBytes) &&
                        !stateBytes.empty()) {
                        // E1：caps 随 mods 计算（Shift → ShiftUpper），与 BuildInterpModsAndCaps
                        // 口径一致——否则 Shift+字母 会按 Lower 产出小写，特殊模式无法触发。
                        const uint32_t caps =
                            (mods & taishen::ipc::kModShift) != 0
                                ? taishen::kInterpCapsShiftUpper
                                : taishen::kInterpCapsLower;
                        if (c.SendClassifySync(sid, vk, mods, caps, stateBytes.data(),
                                               stateBytes.size(), verdict, &intentBytes, 50) &&
                            verdict == taishen::kKeyVerdictEatAndStep && !intentBytes.empty()) {
                            req.intentB64 =
                                taishen::Base64Encode(intentBytes.data(), intentBytes.size());
                        }
                    }
                    const bool ok = c.SendKeyInput(req, resp, 200);
                    if (ok && !resp.stateB64.empty()) {
                        state = resp.stateB64;
                    }
                    return ok;
                };
                const uint32_t kCtrl = taishen::ipc::kModCtrl;
                const uint32_t kShift = taishen::ipc::kModShift;

                // (1) Ctrl+Backspace 删音节：zhongguo → Ctrl+Backspace → zhong
                bool ok = send('Z', 0, true);
                for (char ch : {'H', 'O', 'N', 'G', 'G', 'U', 'O'}) {
                    ok = ok && send(static_cast<uint32_t>(ch), 0, false);
                }
                Check(ok && resp.pinyin == "zhongguo", "F4c e2e: typed zhongguo");
                Check(send(VK_BACK, kCtrl, false) && resp.eaten && resp.pinyin == "zhong",
                      "F4c e2e: Ctrl+Backspace deletes syllable -> pinyin==zhong");

                // (2) Tab/Shift+Tab 按音节移光标：重打 zhongguo，Shift+Tab 8→5，Tab 5→8
                ok = send('Z', 0, true);
                for (char ch : {'H', 'O', 'N', 'G', 'G', 'U', 'O'}) {
                    ok = ok && send(static_cast<uint32_t>(ch), 0, false);
                }
                const int cur0 = resp.cursor;
                Check(ok && cur0 == 8, "F4c e2e: cursor at end (8) before Tab test");
                Check(send(VK_TAB, kShift, false) && resp.eaten && resp.cursor == cur0 - 3,
                      "F4c e2e: Shift+Tab moves cursor one syllable left (8->5)");
                Check(send(VK_TAB, 0, false) && resp.eaten && resp.cursor == cur0,
                      "F4c e2e: Tab moves cursor one syllable right (5->8)");

                // (3) Ctrl+Delete 删候选：nihao 出候选后 Ctrl+Delete 经 intent 路径吞键
                ok = send('N', 0, true);
                for (char ch : {'I', 'H', 'A', 'O'}) {
                    ok = ok && send(static_cast<uint32_t>(ch), 0, false);
                }
                Check(ok && !resp.candidates.empty(), "F4c e2e: nihao has candidates");
                Check(send(VK_DELETE, kCtrl, false) && resp.eaten,
                      "F4c e2e: Ctrl+Delete eaten via intent path");

                // (4) 全拼隔音符：xi + ' + an，' 经 intent 路径吞键入缓冲
                ok = send('X', 0, true) && send('I', 0, false);
                Check(ok && send(VK_OEM_7, 0, false) && resp.eaten,
                      "F4c e2e: apostrophe eaten as separator");
                Check(send('A', 0, false) && send('N', 0, false), "F4c e2e: typed an after quote");

                // (5) 特殊模式序列连通性（计算器 c1+2 / 大写 R12 / Unicode U4e2d）
                Check(send('C', 0, true) && send('1', 0, false) &&
                          send(VK_OEM_PLUS, 0, false) && send('2', 0, false),
                      "F4c e2e: calculator c1+2 sequence IPC ok");
                // TD-5：c1+2 端到端真实候选断言（恢复 E1 暂撤断言）——buffer="c" 前缀态
                // 经 special_prefix（VAR 0x21）放行数字入缓冲，Calculator 激活后求值 1+2=3。
                Check(!resp.candidates.empty() && resp.candidates[0].text == "3",
                      "TD-5 e2e: c1+2 produces calculator candidate 3");
                Check(send('R', 0, true) && send('1', 0, false) && send('2', 0, false) &&
                          send(VK_OEM_PERIOD, 0, false) && send('5', 0, false),
                      "F4c e2e: NumberUpper R12.5 sequence IPC ok");
                Check(send('U', 0, true) && send('4', 0, false) && send('E', 0, false) &&
                          send('2', 0, false) && send('D', 0, false),
                      "F4c e2e: Unicode U4e2d sequence IPC ok");

                // (5b) V0.5.10 / B-20：中文模式 Shift+字母直接上屏大写（不再入拼音缓冲）。
                Check(send('R', kShift, true) && resp.eaten && resp.committed == "R" &&
                          resp.pinyin.empty(),
                      "V0.5.10 e2e: Shift+R directly commits uppercase R");
                Check(send('U', kShift, true) && resp.eaten && resp.committed == "U" &&
                          resp.pinyin.empty(),
                      "V0.5.10 e2e: Shift+U directly commits uppercase U");

                // (5c) TD-5 特殊模式入口（R12.5 / U4e2d）：Shift+字母已改为直出大写，
                //      这里显式送 Char('R')/Char('U') intent（postcard: tag 0 + len 1 + byte）
                //      覆盖 special_prefix（VAR 0x21）数字放行链。
                auto sendExplicitIntent = [&](const std::vector<uint8_t>& intent) -> bool {
                    taishen::ipc::KeyInputRequest req;
                    req.seq = seq++;
                    req.sessionId = sid;
                    req.hostPid = GetCurrentProcessId();
                    req.vk = 0;
                    req.rawVk = 0;
                    req.fresh = true;
                    req.asciiMode = false;
                    req.intentB64 = taishen::Base64Encode(intent.data(), intent.size());
                    const bool ok = c.SendKeyInput(req, resp, 200);
                    if (ok && !resp.stateB64.empty()) {
                        state = resp.stateB64;
                    }
                    return ok;
                };
                Check(sendExplicitIntent({taishen::keyintent::kTagChar, 1,
                                          static_cast<uint8_t>('R')}) &&
                          send('1', 0, false) && send('2', 0, false) &&
                          send(VK_OEM_PERIOD, 0, false) && send('5', 0, false),
                      "TD-5 e2e: R12.5 sequence IPC ok");
                Check(std::any_of(resp.candidates.begin(), resp.candidates.end(),
                                  [](const auto& c) { return c.text == "壹拾贰元伍角"; }),
                      "TD-5 e2e: R12.5 produces uppercase amount candidate 壹拾贰元伍角");
                Check(sendExplicitIntent({taishen::keyintent::kTagChar, 1,
                                          static_cast<uint8_t>('U')}) &&
                          send('4', 0, false) && send('E', 0, false) &&
                          send('2', 0, false) && send('D', 0, false),
                      "TD-5 e2e: U4e2d sequence IPC ok");
                // Unicode 候选 DisplayText 带注释：text="中" + comment="U+4E2D" → "中\tU+4E2D"
                Check(!resp.candidates.empty() && resp.candidates[0].text == "中\tU+4E2D",
                      "TD-5 e2e: U4e2d produces candidate 中 (U+4E2D)");

                // (6) 全量用例走 intent 唯一通路 → legacyPath==0
                const bool pingOk = c.Ping();
                const taishen::ipc::PongInfo pong = c.LastPongInfo();
                std::printf("[INFO] F4c 8-class e2e pong: intentPath=%llu legacyPath=%llu\n",
                            static_cast<unsigned long long>(pong.intentPath),
                            static_cast<unsigned long long>(pong.legacyPath));
                Check(pingOk && pong.legacyPath == 0,
                      "F4c 8-class e2e: legacyPath==0 after all cases (routes removed)");
                Check(pong.intentPath > 0, "F4c 8-class e2e: intentPath>0 (intent path active)");
            }
            c.Disconnect();
            killTestServer(proc);
        }

        // 6a. ISA v2 服务端 + ISA v1 宿主：服务端只下发当前 ISA 图（高 ISA 头），宿主检出失配退化为同步 IPC classify
        // （C3：N-1 双图降级已退役，不养残缺 v1 图；失配/同步回退行为维持）
        {
            const std::wstring pipe6a =
                L"\\\\.\\pipe\\taishen-ime-test-isa2-downgrade-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(pipe6a, L"--test-isa 2");
            taishen::CRenderIpcClient c(pipe6a);
            c.SetInterpIsaOverride(1); // F4c：模拟只支持 ISA v1 的旧 DLL
            const bool ready = waitServerReady(c);
            std::vector<uint8_t> syncIntent;
            Check(ready &&
                  c.LastPongInfo().serverIsa == 2 &&
                  c.NeedsSyncClassifyFallback() &&
                  c.ClassifyKey(cnState, 'A', 0, 0, 100, &syncIntent, 50) ==
                      taishen::kKeyVerdictEatAndStep &&
                  !syncIntent.empty() &&
                  c.ClassifyKey(enState, 'A', 0, 0, 100, nullptr, 50) ==
                      taishen::kKeyVerdictPass,
                  "S0.5-6 / §7 (6a): ISA v2 server with ISA v1 host falls back to sync IPC classify (N-1 graph retired)");
            c.Disconnect();
            killTestServer(proc);
        }

        // 6b. 不支持 ISA v2 且无 N-1 降级图 → 回退 50ms 同步 IPC classify
        {
            const std::wstring pipe6b =
                L"\\\\.\\pipe\\taishen-ime-test-isa2-sync-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(pipe6b, L"--test-isa 2");
            taishen::CRenderIpcClient c(pipe6b);
            c.SetInterpIsaOverride(1); // F4c：模拟只支持 ISA v1 的旧 DLL
            const bool ready = waitServerReady(c);
            std::vector<uint8_t> syncIntent;
            Check(ready &&
                  !c.HasClassifyGraph() &&
                  c.NeedsSyncClassifyFallback() &&
                  c.ClassifyKey(cnState, 'A', 0, 0, 100, &syncIntent, 50) ==
                      taishen::kKeyVerdictEatAndStep &&
                  !syncIntent.empty() &&
                  c.ClassifyKey(enState, 'A', 0, 0, 100, nullptr, 50) ==
                      taishen::kKeyVerdictPass &&
                  c.ClassifyKey(secState, VK_SPACE, taishen::kInterpModCtrl, 0, 100, nullptr, 50) ==
                      taishen::kKeyVerdictPass,
                  "S0.5-6 / §7 (6b): unsupported ISA v2 falls back to 50ms sync IPC classify");
            c.Disconnect();
            killTestServer(proc);
        }

        // 6c. 同步 IPC classify 超时（服务端阻塞 200ms > 50ms 预算）→ 超时恒 Pass、绝不卡死
        {
            const std::wstring pipe6c =
                L"\\\\.\\pipe\\taishen-ime-test-isa2-timeout-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(
                pipe6c, L"--test-isa 2 --test-classify-delay-ms 200");
            taishen::CRenderIpcClient c(pipe6c);
            c.SetInterpIsaOverride(1); // F4c：模拟只支持 ISA v1 的旧 DLL
            const bool ready = waitServerReady(c);
            LARGE_INTEGER freq{}, t1{}, t2{};
            QueryPerformanceFrequency(&freq);
            QueryPerformanceCounter(&t1);
            const uint8_t verdict = c.ClassifyKey(cnState, 'A', 0, 0, 101, nullptr, 50);
            QueryPerformanceCounter(&t2);
            const double elapsedMs = QpcToMs(t1, t2, freq);
            std::printf("[INFO] S0.5-6 (6c) sync classify timeout elapsed=%.2fms verdict=%u\n",
                        elapsedMs, static_cast<unsigned>(verdict));
            Check(ready &&
                  verdict == taishen::kKeyVerdictPass &&
                  elapsedMs < 180.0,
                  "S0.5-6 (6c): stalled sync classify times out within 50ms budget -> Pass");
            c.Disconnect();
            killTestServer(proc);
        }

        // 6d. 服务端推送畸形 classify.bin → taishen_interp_load 拒载，宿主恒 Pass、绝不吞键
        {
            const std::wstring pipe6d =
                L"\\\\.\\pipe\\taishen-ime-test-corrupt-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(pipe6d, L"--test-corrupt-graph");
            taishen::CRenderIpcClient c(pipe6d);
            const bool ready = waitServerReady(c);
            const uint32_t probeKeys[] = {'A', VK_SPACE, VK_RETURN, VK_OEM_COMMA, VK_SHIFT};
            bool allPass = true;
            for (uint32_t vk : probeKeys) {
                if (c.ClassifyKey(cnState, vk, 0, 0) != taishen::kKeyVerdictPass) {
                    allPass = false;
                }
            }
            Check(ready && !c.HasClassifyGraph() && !c.NeedsSyncClassifyFallback() && allPass,
                  "S0.5-6 (6d): corrupt classify.bin rejected -> host always Pass");
            c.Disconnect();
            killTestServer(proc);
        }

        // 6e. 服务端未下发分类图 → 宿主恒 Pass、绝不吞键
        {
            const std::wstring pipe6e =
                L"\\\\.\\pipe\\taishen-ime-test-nograph-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(pipe6e, L"--test-no-graph");
            taishen::CRenderIpcClient c(pipe6e);
            const bool ready = waitServerReady(c);
            Check(ready &&
                  !c.HasClassifyGraph() &&
                  !c.NeedsSyncClassifyFallback() &&
                  c.ClassifyKey(cnState, 'A', 0, 0) == taishen::kKeyVerdictPass &&
                  c.ClassifyKey(cnState, VK_OEM_COMMA, 0, 0) == taishen::kKeyVerdictPass,
                  "S0.5-6 (6e): server pushes no graph -> host always Pass");
            c.Disconnect();
            killTestServer(proc);
        }

        // 6f. 运行中强杀 server → 首键即立刻感知断管并 Pass，绝不吞键、绝不卡死
        {
            const std::wstring pipe6f =
                L"\\\\.\\pipe\\taishen-ime-test-kill-" + std::to_wstring(pid);
            HANDLE proc = spawnTestServer(pipe6f, L"");
            taishen::CRenderIpcClient c(pipe6f);
            const bool ready = waitServerReady(c);
            const bool ateBeforeKill =
                ready && c.HasClassifyGraph() &&
                (c.ClassifyKey(cnState, 'A', 0, 0) == taishen::kKeyVerdictEatAndStep);
            killTestServer(proc);

            LARGE_INTEGER freq{}, t1{}, t2{};
            QueryPerformanceFrequency(&freq);
            QueryPerformanceCounter(&t1);
            const uint8_t v1 = c.ClassifyKey(cnState, 'A', 0, 0);
            const uint8_t v2 = c.ClassifyKey(cnState, VK_SPACE, 0, 0);
            QueryPerformanceCounter(&t2);
            const double elapsedMs = QpcToMs(t1, t2, freq);
            std::printf("[INFO] S0.5-6 (6f) post-kill ClassifyKey elapsed=%.2fms v1=%u v2=%u\n",
                        elapsedMs, static_cast<unsigned>(v1), static_cast<unsigned>(v2));
            Check(ateBeforeKill &&
                  v1 == taishen::kKeyVerdictPass &&
                  v2 == taishen::kKeyVerdictPass &&
                  !c.HasClassifyGraph() &&
                  elapsedMs < 50.0,
                  "S0.5-6 (6f): killed server -> immediate Pass on first key, never eats or hangs");
            c.Disconnect();
        }

        // 6g. S6-1 协议版本握手：旧 server 缺省 proto=0 或未来 server proto=99 → 拒绝进入输入流程
        {
            for (uint32_t badProto : {0u, 99u}) {
                const std::wstring pipe6g =
                    L"\\\\.\\pipe\\taishen-ime-test-proto-" +
                    std::to_wstring(badProto) + L"-" + std::to_wstring(pid);
                HANDLE proc = spawnTestServer(
                    pipe6g, L"--test-protocol-version " + std::to_wstring(badProto));
                taishen::CRenderIpcClient c(pipe6g);
                bool handshakeOk = false;
                for (int i = 0; i < 120; ++i) {
                    if (c.Ping()) {
                        handshakeOk = true;
                        break;
                    }
                    if (c.IsProtocolIncompatible()) {
                        break;
                    }
                    Sleep(50);
                }
                taishen::ipc::KeyInputRequest keyReq;
                keyReq.seq = 1;
                keyReq.sessionId = 555;
                keyReq.hostPid = pid;
                keyReq.vk = 'N';
                keyReq.rawVk = 'N';
                keyReq.fresh = true;
                taishen::ipc::CandidateListResponse keyResp;
                const bool keyOk = c.SendKeyInput(keyReq, keyResp, 50);
                const uint8_t clsVerdict = c.ClassifyKey(cnState, 'A', 0, 0);
                Check(!handshakeOk &&
                      c.IsProtocolIncompatible() &&
                      !c.IsConnected() &&
                      !keyOk &&
                      clsVerdict == taishen::kKeyVerdictPass,
                      badProto == 0u
                          ? "S6-1 (6g): old server without wire proto rejected before ProcessKey"
                          : "S6-1 (6g): mismatched server wire proto=99 rejected before ProcessKey");
                c.Disconnect();
                killTestServer(proc);
            }
        }
    }

    // 7. F4c 差分 harness：同一按键序列跑两遍——A 不带 intentB64（16 路由），B 带（intent 路径）。
    //    吞键裁决两条路径共用同一 classify（真实链路亦如此），故差异只可能来自 server 路由语义。
    //    语料：手工边界序列（组词 Enter / SPACE / 翻页 / Esc / 分号 / 隔音符 / 以词定字 / 数字选词 / 标点）。
    {
        const DWORD pid = GetCurrentProcessId();
        struct DiffSeq {
            const char* name;
            std::vector<uint32_t> keys;
            std::vector<uint32_t> mods; // 短于 keys 时余下视为 0
        };
        const std::vector<DiffSeq> corpus = {
            {"nihao+space", {'N', 'I', 'H', 'A', 'O', VK_SPACE}, {}},
            {"zhongguo+space+space", {'Z', 'H', 'O', 'N', 'G', 'G', 'U', 'O', VK_SPACE, VK_SPACE}, {}},
            {"zhongguo+space+enter", {'Z', 'H', 'O', 'N', 'G', 'G', 'U', 'O', VK_SPACE, VK_RETURN}, {}},
            {"ni+next+next+space", {'N', 'I', VK_NEXT, VK_NEXT, VK_SPACE}, {}},
            {"ni+minus+plus+space", {'N', 'I', VK_OEM_MINUS, VK_OEM_PLUS, VK_SPACE}, {}},
            {"ni+brackets", {'N', 'I', VK_OEM_4, VK_OEM_6}, {}},
            {"ni+back+back", {'N', 'I', VK_BACK, VK_BACK}, {}},
            {"nihao+left+left+right", {'N', 'I', 'H', 'A', 'O', VK_LEFT, VK_LEFT, VK_RIGHT}, {}},
            {"nihao+tab", {'N', 'I', 'H', 'A', 'O', VK_TAB}, {}},
            {"ni+digit1", {'N', 'I', '1'}, {}},
            {"ni+digit0", {'N', 'I', '0'}, {}},
            {"ni+esc", {'N', 'I', VK_ESCAPE}, {}},
            {"nihao+enter", {'N', 'I', 'H', 'A', 'O', VK_RETURN}, {}},
            {"v+digit1", {'V', '1'}, {}},
            {"ni+comma", {'N', 'I', VK_OEM_COMMA}, {}},
            {"ni+period", {'N', 'I', VK_OEM_PERIOD}, {}},
            {"ni+semicolon", {'N', 'I', VK_OEM_1}, {}},
            {"ni+apostrophe", {'N', 'I', VK_OEM_7}, {}},
            {"nihao+minus+space", {'N', 'I', 'H', 'A', 'O', VK_OEM_MINUS, VK_SPACE}, {}},
            {"zhongguo+ctrl+back",
             {'Z', 'H', 'O', 'N', 'G', 'G', 'U', 'O', VK_BACK},
             {0, 0, 0, 0, 0, 0, 0, 0, taishen::kInterpModCtrl}},
        };

        // A/B 必须在独立进程 + 独立用户词库上跑：server 的选词学习会写用户库，
        // 同进程先跑 A 再跑 B 会让 A 的学习结果影响 B 的候选排序（假分歧）。
        auto toUtf8 = [](const std::wstring& w) {
            if (w.empty()) {
                return std::string();
            }
            const int len = WideCharToMultiByte(CP_UTF8, 0, w.c_str(),
                                                static_cast<int>(w.size()), nullptr, 0,
                                                nullptr, nullptr);
            std::string out(static_cast<size_t>(len), '\0');
            WideCharToMultiByte(CP_UTF8, 0, w.c_str(), static_cast<int>(w.size()), out.data(),
                                len, nullptr, nullptr);
            return out;
        };
        const std::wstring diffDirA = testCfgDir + L"\\diff_a";
        const std::wstring diffDirB = testCfgDir + L"\\diff_b";
        CreateDirectoryW(diffDirA.c_str(), nullptr);
        CreateDirectoryW(diffDirB.c_str(), nullptr);
        auto writeDiffCfg = [&](const std::wstring& dir) {
            std::ofstream ofs(dir + L"\\config.ini", std::ios::binary | std::ios::trunc);
            if (ofs) {
                ofs << "key_page_extra=minus_equal\n";
                ofs << "pair_punct=1\n";
                ofs << "user_dict_path=" << toUtf8(dir + L"\\user.db") << "\n";
            }
            DeleteFileW((dir + L"\\user.db").c_str());
        };
        writeDiffCfg(diffDirA);
        writeDiffCfg(diffDirB);
        // A1-bis 锁死：隔离配置必须真实落在 testCfgDir 下；目录缺失时 ofstream 静默失败，
        // server 回落共享 APPDATA 用户库，墙钟衰减会导致跨进程候选序翻转。
        Check(GetFileAttributesW((diffDirA + L"\\config.ini").c_str()) !=
                      INVALID_FILE_ATTRIBUTES &&
                  GetFileAttributesW((diffDirB + L"\\config.ini").c_str()) !=
                      INVALID_FILE_ATTRIBUTES,
              "F4c diff: isolated config.ini written under testCfgDir");

        const std::wstring pipeA =
            L"\\\\.\\pipe\\taishen-ime-test-diff-a-" + std::to_wstring(pid);
        const std::wstring pipeB =
            L"\\\\.\\pipe\\taishen-ime-test-diff-b-" + std::to_wstring(pid);
        HANDLE procA = spawnTestServer(pipeA, L"--test-config-dir \"" + diffDirA + L"\"");
        HANDLE procB = spawnTestServer(pipeB, L"--test-config-dir \"" + diffDirB + L"\"");
        taishen::CRenderIpcClient clientA(pipeA);
        taishen::CRenderIpcClient clientB(pipeB);
        auto waitReady = [](taishen::CRenderIpcClient& cl) {
            for (int i = 0; i < 120; ++i) {
                if (cl.Ping() && cl.LastPongInfo().dictReady) {
                    return true;
                }
                Sleep(50);
            }
            return false;
        };
        const bool diffReadyA = waitReady(clientA);
        const bool diffReadyB = waitReady(clientB);
        Check(diffReadyA && diffReadyB, "F4c diff: isolated A/B servers ready");
        Check(clientA.LastPongInfo().stateB64.size() > 0 &&
                  clientB.LastPongInfo().stateB64.size() > 0,
              "F4c diff: initial stateB64 present");

        // 探针：区分「classify 规则缺失」与「harness 传入的 state.pageLen 有损」。
        {
            taishen::EditStateCache probe;
            probe.bufferUtf8 = "ni";
            probe.cursor = 2;
            probe.pageLen = 5;
            std::vector<uint8_t> pi;
            const uint8_t vp5 = clientA.ClassifyKey(probe, VK_OEM_MINUS, 0, 0, 7001, &pi);
            std::printf("[PROBE] minus pageLen=5 -> verdict=%u tag=%02X\n",
                        static_cast<unsigned>(vp5),
                        pi.empty() ? 0u : static_cast<unsigned>(pi[0]));
            probe.pageLen = 0;
            std::vector<uint8_t> pi0;
            const uint8_t vp0 = clientA.ClassifyKey(probe, VK_OEM_MINUS, 0, 0, 7001, &pi0);
            std::printf("[PROBE] minus pageLen=0 -> verdict=%u tag=%02X\n",
                        static_cast<unsigned>(vp0),
                        pi0.empty() ? 0u : static_cast<unsigned>(pi0[0]));
        }

        if (diffReadyA && diffReadyB) {
            struct Frame {
                bool sent = false;
                bool eaten = false;
                std::string pinyin;
                std::string preedit;
                std::string committed;
                int page = 0;
                int totalCands = 0;
                int cursor = 0;
                bool inCompose = false;
                std::vector<std::string> cands;
                std::string diag; // "verdict=N intent=XX"
            };

            auto runSeq = [&](taishen::CRenderIpcClient& cl, const DiffSeq& s, uint64_t sid,
                              bool withIntent) {
                std::vector<Frame> frames;
                std::string stateB64 = cl.LastPongInfo().stateB64;
                for (size_t i = 0; i < s.keys.size(); ++i) {
                    Frame f;
                    const uint32_t vk = s.keys[i];
                    const uint32_t mods = (i < s.mods.size()) ? s.mods[i] : 0u;
                    uint8_t verdict = taishen::kKeyVerdictPass;
                    std::vector<uint8_t> intentBytes;
                    std::vector<uint8_t> curState;
                    const bool haveState =
                        taishen::Base64Decode(stateB64, curState) && !curState.empty();
                    if (haveState) {
                        cl.SendClassifySync(sid, vk, mods, 0, curState.data(),
                                            curState.size(), verdict, &intentBytes, 50);
                    }
                    if (verdict == taishen::kKeyVerdictPass) {
                        frames.push_back(f); // 不吞键：两条路径都不发送，帧占位保持对齐
                        continue;
                    }
                    taishen::ipc::KeyInputRequest req;
                    req.seq = static_cast<uint64_t>(i + 1);
                    req.sessionId = sid;
                    req.hostPid = GetCurrentProcessId();
                    req.vk = vk;
                    req.rawVk = vk;
                    req.modifiers =
                        ((mods & taishen::kInterpModShift) != 0 ? taishen::ipc::kModShift : 0u) |
                        ((mods & taishen::kInterpModCtrl) != 0 ? taishen::ipc::kModCtrl : 0u);
                    req.fresh = (i == 0);
                    if (withIntent && verdict == taishen::kKeyVerdictEatAndStep &&
                        !intentBytes.empty()) {
                        req.intentB64 =
                            taishen::Base64Encode(intentBytes.data(), intentBytes.size());
                    }
                    taishen::ipc::CandidateListResponse resp;
                    if (cl.SendKeyInput(req, resp, 200)) {
                        f.sent = true;
                        f.eaten = resp.eaten;
                        f.pinyin = resp.pinyin;
                        f.preedit = resp.preedit;
                        f.committed = resp.committed;
                        f.page = resp.page;
                        f.totalCands = resp.totalCandidates;
                        f.cursor = resp.cursor;
                        f.inCompose = resp.inCompose;
                        for (const auto& item : resp.candidates) {
                            f.cands.push_back(item.text);
                        }
                        stateB64 = resp.stateB64;
                    }
                    {
                        char tagbuf[8] = "none";
                        if (!intentBytes.empty()) {
                            std::snprintf(tagbuf, sizeof(tagbuf), "%02X",
                                          static_cast<unsigned>(intentBytes[0]));
                        }
                        char buf[96];
                        std::snprintf(buf, sizeof(buf),
                                      "v=%u it=%s sent=%d eat=%d pg=%d cnd=%zu",
                                      static_cast<unsigned>(verdict), tagbuf,
                                      f.sent ? 1 : 0, f.eaten ? 1 : 0, f.page, f.cands.size());
                        f.diag = buf;
                    }
                    frames.push_back(f);
                }
                return frames;
            };

            auto diffFrames = [](const Frame& a, const Frame& b, std::string& why) {
                if (a.sent != b.sent) {
                    why = a.sent ? "sent[A=1 B=0]" : "sent[A=0 B=1]";
                    return false;
                }
                if (!a.sent) return true;
                if (a.eaten != b.eaten) {
                    why = a.eaten ? "eaten[A=1 B=0]" : "eaten[A=0 B=1]";
                    return false;
                }
                if (a.pinyin != b.pinyin) {
                    why = "pinyin[" + (a.pinyin.empty() ? "<empty>" : a.pinyin) + "!=" +
                          (b.pinyin.empty() ? "<empty>" : b.pinyin) + "]";
                    return false;
                }
                if (a.preedit != b.preedit) { why = "preedit"; return false; }
                if (a.committed != b.committed) {
                    why = "committed[" + (a.committed.empty() ? "<empty>" : a.committed) + "!=" +
                          (b.committed.empty() ? "<empty>" : b.committed) + "]";
                    return false;
                }
                if (a.page != b.page) { why = "page"; return false; }
                if (a.totalCands != b.totalCands) { why = "totalCandidates"; return false; }
                if (a.cursor != b.cursor) { why = "cursor"; return false; }
                if (a.inCompose != b.inCompose) { why = "inCompose"; return false; }
                if (a.cands != b.cands) {
                    why = "candidates[";
                    for (size_t i = 0; i < a.cands.size() && i < 3; ++i) {
                        why += a.cands[i] + (i + 1 < a.cands.size() && i < 2 ? "/" : "");
                    }
                    why += " != ";
                    for (size_t i = 0; i < b.cands.size() && i < 3; ++i) {
                        why += b.cands[i] + (i + 1 < b.cands.size() && i < 2 ? "/" : "");
                    }
                    why += "]";
                    return false;
                }
                return true;
            };

            // 第一刀删除的验收判据：删除路由前后 intent 路径输出必须逐位相同。
            // F4C_GOLDEN=<path>：文件不存在 → 落盘基线；已存在 → 逐行比对（只跑 B 路径）。
            const char* goldenPath = std::getenv("F4C_GOLDEN");
            const bool goldenOnly = goldenPath != nullptr && *goldenPath != '\0';
            auto serializeFrame = [](const char* seqName, size_t idx, const Frame& f) {
                // 候选文本全量进入 golden 判据：排序 tie-break 已补全序（词文本字典序决胜），
                // 跨进程候选文本+顺序必须逐项一致（任务单 A1）。
                std::string s = std::string(seqName) + "\t" + std::to_string(idx) + "\t" +
                                (f.sent ? "1" : "0") + (f.eaten ? "1" : "0") + "\t" + f.pinyin +
                                "\t" + f.preedit + "\t" + f.committed + "\t" +
                                std::to_string(f.page) + "\t" + std::to_string(f.totalCands) + "\t" +
                                std::to_string(f.cursor) + "\t" + (f.inCompose ? "1" : "0") + "\t" +
                                std::to_string(f.cands.size());
                for (const auto& c : f.cands) {
                    s += "\t" + c;
                }
                return s;
            };
            std::vector<std::string> goldenFrames;

            for (size_t k = 0; k < corpus.size(); ++k) {
                // 第一刀后 16 路由已删，A/B 差分退役；此处只跑 intent 路径并采集帧。
                const auto intent = runSeq(clientB, corpus[k], 7001, true);
                for (size_t i = 0; i < intent.size(); ++i) {
                    goldenFrames.push_back(serializeFrame(corpus[k].name, i, intent[i]));
                }
            }
            if (goldenOnly) {
                std::ifstream gin(goldenPath);
                if (!gin) {
                    std::ofstream gout(goldenPath, std::ios::binary | std::ios::trunc);
                    for (const auto& line : goldenFrames) {
                        gout << line << "\n";
                    }
                    std::printf("[GOLDEN] baseline written: %zu frames -> %s\n",
                                goldenFrames.size(), goldenPath);
                    Check(true, "F4c golden: baseline written");
                } else {
                    std::vector<std::string> expect;
                    std::string line;
                    while (std::getline(gin, line)) {
                        if (!line.empty()) {
                            expect.push_back(line);
                        }
                    }
                    int goldenDiff = 0;
                    const size_t n = (std::min)(expect.size(), goldenFrames.size());
                    for (size_t i = 0; i < n; ++i) {
                        if (expect[i] != goldenFrames[i]) {
                            if (goldenDiff < 10) {
                                std::printf("[GOLDEN-DIFF] #%zu\n  expect: %s\n  actual: %s\n", i,
                                            expect[i].c_str(), goldenFrames[i].c_str());
                            }
                            ++goldenDiff;
                        }
                    }
                    if (expect.size() != goldenFrames.size()) {
                        ++goldenDiff;
                        std::printf("[GOLDEN-DIFF] frame count %zu -> %zu\n", expect.size(),
                                    goldenFrames.size());
                    }
                    std::printf("[GOLDEN] compared %zu frames, %d diffs\n", n, goldenDiff);
                    Check(goldenDiff == 0, "F4c golden: intent path unchanged after route removal");
                }
            } else {
                Check(!goldenFrames.empty(), "F4c: intent path processed boundary corpus");
                std::printf(
                    "[INFO] F4c: %zu sequences -> %zu frames (A/B diff retired after route removal)\n",
                    corpus.size(), goldenFrames.size());
            }
            // F8 任务单 D1：golden 边界语料同样走 intent 唯一通路 → legacyPath==0。
            {
                const bool goldenPingOk = clientB.Ping();
                const taishen::ipc::PongInfo goldenPong = clientB.LastPongInfo();
                Check(goldenPingOk && goldenPong.legacyPath == 0,
                      "F4c golden: legacyPath==0 after boundary corpus (routes removed)");
            }
        }
        clientA.Disconnect();
        clientB.Disconnect();
        killTestServer(procA);
        killTestServer(procB);
    }

    // ── S4-2c-2b（WP-Q8b）：DLL 侧投机帧消费与 HostConsumed 回报 ──────────────

    // 1) SpecFramesCache 单元：空缓存恒未命中；真实 postcard 帧命中/不命中；
    //    stateHash=0 恒 -1；会话变化旧帧作废；多帧批返回首个命中下标。
    {
        taishen::SpecFramesCache cache;
        Check(cache.Empty(), "S4-2c-2b: fresh cache Empty");
        Check(cache.Match(nullptr, 0) == -1, "S4-2c-2b: empty cache Match -> -1");
        const std::vector<uint8_t> intentCharA = {0x00, 0x01, 0x61}; // Char('a')
        Check(cache.Match(intentCharA.data(), intentCharA.size()) == -1,
              "S4-2c-2b: empty cache Match(nonempty intent) -> -1");

        const std::vector<uint8_t> frames = MakeSpecFrames(0xAAAA, 5, intentCharA);
        cache.Update(frames, 0xAAAA, 5, 0x1111);
        Check(!cache.Empty(), "S4-2c-2b: cache non-empty after Update");
        Check(cache.Match(intentCharA.data(), intentCharA.size()) == 0,
              "S4-2c-2b: matching intent -> frame index 0");
        const std::vector<uint8_t> intentConfirm = {0x0F}; // Confirm
        Check(cache.Match(intentConfirm.data(), intentConfirm.size()) == -1,
              "S4-2c-2b: mismatched intent -> -1");
        Check(cache.Match(nullptr, 0) == -1, "S4-2c-2b: null intent -> -1");

        // stateHash=0 → 恒不命中（硬约束 1：异常一律无损回退）
        taishen::SpecFramesCache zeroHash;
        zeroHash.Update(frames, 0, 5, 1);
        Check(zeroHash.Match(intentCharA.data(), intentCharA.size()) == -1,
              "S4-2c-2b: stateHash=0 -> -1");

        // 会话变化旧帧作废（硬约束 4：防跨会话用旧帧命中）
        taishen::SpecFramesCache sess;
        sess.Update(frames, 0xAAAA, 5, 1);
        Check(sess.Match(intentCharA.data(), intentCharA.size()) == 0,
              "S4-2c-2b: session 1 hit");
        sess.Update(std::vector<uint8_t>(), 0, 0, 2);
        Check(sess.Match(intentCharA.data(), intentCharA.size()) == -1,
              "S4-2c-2b: session change -> old frames invalid");

        // 多帧批：同一 base state 的两个 intent，返回各自首个命中下标
        std::vector<uint8_t> two;
        AppendVarint(two, 2);
        AppendSpecFrame(two, 0xAAAA, 5, intentConfirm); // 帧 0
        AppendSpecFrame(two, 0xAAAA, 5, intentCharA);   // 帧 1
        taishen::SpecFramesCache batch;
        batch.Update(two, 0xAAAA, 5, 1);
        Check(batch.Match(intentConfirm.data(), intentConfirm.size()) == 0,
              "S4-2c-2b: batch first frame hit -> 0");
        Check(batch.Match(intentCharA.data(), intentCharA.size()) == 1,
              "S4-2c-2b: batch second frame hit -> 1");
        Check(batch.Match(nullptr, 0) == -1, "S4-2c-2b: batch null intent -> -1");
    }

    // 2) UpdateSpecFrames：有效三元组入缓存；空串 / 畸形 Base64 清空缓存（不留旧帧）。
    {
        taishen::CRenderIpcClient client; // 不连管道：UpdateSpecFrames/TrySpecMatch 不触管道
        const std::vector<uint8_t> intentCharB = {0x00, 0x01, 0x62}; // Char('b')
        const std::vector<uint8_t> frames = MakeSpecFrames(0xBBBB, 7, intentCharB);
        taishen::ipc::CandidateListResponse resp;
        resp.seq = 1;
        resp.sessionId = 99;
        resp.specFramesB64 = taishen::Base64Encode(frames.data(), frames.size());
        resp.specEpoch = 7;
        resp.stateHash = 0xBBBB;
        client.UpdateSpecFrames(resp);
        Check(client.TrySpecMatch(intentCharB.data(), intentCharB.size()) == 0,
              "S4-2c-2b: UpdateSpecFrames -> TrySpecMatch hit");
        Check(client.LastStateHash() == 0xBBBB, "S4-2c-2b: LastStateHash tracked");

        // 空 specFramesB64（默认态 / 无投机）→ 清空缓存
        taishen::ipc::CandidateListResponse emptyResp;
        emptyResp.seq = 2;
        emptyResp.sessionId = 99;
        client.UpdateSpecFrames(emptyResp);
        Check(client.TrySpecMatch(intentCharB.data(), intentCharB.size()) == -1,
              "S4-2c-2b: empty specFramesB64 -> cache cleared");
        Check(client.LastStateHash() == 0, "S4-2c-2b: empty resp -> LastStateHash reset");

        // 畸形 Base64 → 清空缓存（硬约束 1）
        taishen::ipc::CandidateListResponse badResp;
        badResp.sessionId = 99;
        badResp.specFramesB64 = "!!!!not-base64!!!!";
        badResp.specEpoch = 1;
        badResp.stateHash = 0xCCCC;
        client.UpdateSpecFrames(badResp);
        Check(client.TrySpecMatch(intentCharB.data(), intentCharB.size()) == -1,
              "S4-2c-2b: corrupt base64 -> cache cleared");
    }

    // 3) 不含三字段的旧 JSON → 解码为默认值（不报错）且缓存被清空。
    {
        taishen::CRenderIpcClient client;
        const std::vector<uint8_t> intentConfirm = {0x0F};
        const std::vector<uint8_t> frames = MakeSpecFrames(0xAAAA, 5, intentConfirm);
        taishen::ipc::CandidateListResponse resp;
        resp.sessionId = 7;
        resp.specFramesB64 = taishen::Base64Encode(frames.data(), frames.size());
        resp.specEpoch = 5;
        resp.stateHash = 0xAAAA;
        client.UpdateSpecFrames(resp);
        Check(client.TrySpecMatch(intentConfirm.data(), intentConfirm.size()) == 0,
              "S4-2c-2b: precondition cache hit");

        // F8 收口后：无投机帧的 v6 回包（编码省略三字段）→ DLL 缓存被清空。
        // 原「v5 编码等价旧 server 回包形态」随 min=6 收口退役，防御语义由 v6 无三字段回包承载。
        taishen::ipc::CandidateListResponse legacy;
        legacy.seq = 3;
        legacy.sessionId = 7;
        legacy.pinyin = "ni";
        const std::string legacyJson =
            taishen::ipc::EncodeCandidateList(legacy, taishen::ipc::kRenderIpcVersion);
        Check(legacyJson.find("specFramesB64") == std::string::npos &&
                  legacyJson.find("stateHash") == std::string::npos,
              "S4-2c-2b: no-spec json omits spec triple");
        taishen::ipc::CandidateListResponse decoded;
        Check(taishen::ipc::DecodeCandidateList(legacyJson, decoded) &&
                  decoded.specFramesB64.empty() && decoded.specEpoch == 0 &&
                  decoded.stateHash == 0,
              "S4-2c-2b: no-spec json decodes to defaults (no error)");
        client.UpdateSpecFrames(decoded);
        Check(client.TrySpecMatch(intentConfirm.data(), intentConfirm.size()) == -1,
              "S4-2c-2b: no-spec resp -> cache cleared");
    }

    std::printf("\nResult: %s (fails=%d)\n", g_fails == 0 ? "ALL PASS" : "FAILED", g_fails);
    return g_fails == 0 ? 0 : 1;
}
