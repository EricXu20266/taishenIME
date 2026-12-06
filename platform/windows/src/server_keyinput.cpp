/// 泰深输入法进程外服务端 — 按键语义与候选响应组装
///
/// 职责：把 DLL 侧上报的原始按键翻译成引擎调用（翻页 / 选词 / 移动光标 /
/// 组词中间态 / 特殊输入模式），并组装 `CandidateListResponse` 回给宿主。

#include "server_state.h"

#include <algorithm>
#include <cstring>
#include <string>
#include <utility>
#include <vector>

#include "debug_log.h"
#include "engine_bridge.h"
#include "engine_text.h"
#include "interp_host.h"
#include "render_ipc.h"

namespace taishen {
namespace server {

namespace {

bool IsServerKeypadKey(uint32_t rawVk)
{
    if (rawVk >= VK_NUMPAD0 && rawVk <= VK_NUMPAD9) {
        return true;
    }
    switch (rawVk) {
    case VK_MULTIPLY:
    case VK_ADD:
    case VK_SEPARATOR:
    case VK_SUBTRACT:
    case VK_DECIMAL:
    case VK_DIVIDE:
        return true;
    default:
        return false;
    }
}

bool ServerKeypadShiftEquivalent(uint32_t rawVk)
{
    return rawVk == VK_ADD || rawVk == VK_MULTIPLY;
}

} // namespace

void PopulateCandidateResponse(taishen::ipc::CandidateListResponse& resp)
{
    taishen::ReadEngineUtf8(
        [](char* buf, int cap) { return engine_get_preedit_str(buf, cap); },
        resp.preedit);
    taishen::ReadEnginePinyin(resp.pinyin);
    taishen::ReadEngineSyllableDisplay(resp.syllable);

    resp.inCompose = (engine_in_compose() == 1);
    if (resp.inCompose) {
        taishen::ReadEngineUtf8(
            [](char* buf, int cap) { return engine_compose_prefix(buf, cap); },
            resp.composePrefix);
    } else {
        resp.composePrefix.clear();
    }

    resp.page = engine_get_current_page();
    resp.totalPages = engine_get_total_pages();
    resp.totalCandidates = engine_get_total_candidate_count();
    resp.pageSize = engine_get_page_size();
    resp.selectedIndex = 0;
    resp.cursor = engine_get_cursor();
    resp.inputMode = engine_input_mode();
    resp.symbolPrefix = (engine_is_symbol_prefix() == 1);
    resp.semicolonActive = (engine_semicolon_key_active() == 1);

    resp.candidates.clear();
    const int count = engine_get_candidate_count();
    for (int i = 0; i < count; ++i) {
        taishen::ipc::CandidateItem item;
        if (!taishen::ReadEngineCandidate(i, item.text)) {
            continue;
        }
        EngineCandidateMeta meta{};
        if (engine_get_candidate_meta(i, &meta) == 0) {
            item.tier = meta.tier;
            item.reasons = meta.reasons;
            item.hasScore = (meta.has_score != 0);
            item.score = meta.score;
        }
        resp.candidates.push_back(std::move(item));
    }
}

void ProcessServerKeyInputLocked(ServerState& st,
                                 const taishen::ipc::KeyInputRequest& req,
                                 taishen::ipc::CandidateListResponse& resp)
{
    resp = taishen::ipc::CandidateListResponse{};
    resp.seq = req.seq;
    resp.sessionId = req.sessionId;

    // 切换活跃会话或客户端无未完成拼音时重置，杜绝跨会话拼音串串扰；
    // 保留 last_committed / context_map / pin_words / demoted_words，确保跨宿主排序一致。
    if (st.activeInputSessionId != req.sessionId) {
        engine_reset();
        st.activeInputSessionId = req.sessionId;
    } else if (req.fresh &&
               (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1)) {
        engine_reset();
    }

    engine_set_ascii_mode(req.asciiMode ? 1 : 0);
    if ((req.flags & taishen::ipc::kFlagHasTraditional) != 0) {
        const bool targetTrad = (req.flags & taishen::ipc::kFlagTraditional) != 0;
        if ((engine_get_traditional() == 1) != targetTrad) {
            engine_set_traditional(targetTrad ? 1 : 0);
        }
        st.curTraditional.store(engine_get_traditional() == 1);
    }
    if ((req.flags & taishen::ipc::kFlagHasShuangpin) != 0) {
        const bool targetSp = (req.flags & taishen::ipc::kFlagShuangpin) != 0;
        if ((engine_get_shuangpin() == 1) != targetSp) {
            engine_set_shuangpin(targetSp ? 1 : 0);
        }
        st.curShuangpin.store(engine_get_shuangpin() == 1);
    }

    const uint32_t effVk = req.vk;
    const uint32_t rawVk = (req.rawVk != 0) ? req.rawVk : req.vk;
    const bool shift = (req.modifiers & taishen::ipc::kModShift) != 0;
    const bool ctrl = (req.modifiers & taishen::ipc::kModCtrl) != 0;
    const bool alt = (req.modifiers & taishen::ipc::kModAlt) != 0;
    const bool capsLock = (req.modifiers & taishen::ipc::kModCapsLock) != 0;
    const bool keypad = IsServerKeypadKey(rawVk);
    const bool shiftDown = shift || ServerKeypadShiftEquivalent(rawVk);
    const taishen::KeyBindings& keys = st.cfg.keys;

    bool handled = false;
    bool eaten = false;

    // 1. 组词中间态回车 / 退格优先接管
    if (effVk == VK_RETURN && engine_in_compose() == 1) {
        std::string prefix;
        taishen::ReadEngineComposePrefix(prefix);
        if (!prefix.empty()) {
            engine_reset();
            resp.committed = std::move(prefix);
            eaten = true;
            handled = true;
        }
    }
    if (!handled && effVk == VK_BACK && !ctrl && engine_in_compose() == 1) {
        std::string prefix;
        taishen::ReadEngineComposePrefix(prefix);
        if (!prefix.empty()) {
            std::string undone;
            taishen::ReadEngineComposeUndo(undone);
            eaten = true;
            handled = true;
        }
    }

    // 2. 特殊模式（计算器 c / 数字大写 R / Unicode U）
    if (!handled) {
        const int mode = engine_input_mode();
        if (mode == 1 || mode == 2 || mode == 3) {
            if (keypad && (mode == 1 || mode == 2)) {
                char kp = 0;
                switch (rawVk) {
                case VK_ADD:       kp = '+'; break;
                case VK_SUBTRACT:  kp = '-'; break;
                case VK_MULTIPLY:  kp = '*'; break;
                case VK_DIVIDE:    kp = '/'; break;
                case VK_DECIMAL:   kp = '.'; break;
                case VK_SEPARATOR: kp = ','; break;
                default: break;
                }
                if (kp != 0) {
                    engine_process_key(kp);
                    eaten = true;
                    handled = true;
                }
            }
            if (!handled && effVk >= '0' && effVk <= '9') {
                char ch = static_cast<char>(effVk);
                bool badShift = false;
                if (shift && effVk == '8') ch = '*';
                else if (shift && effVk == '9') ch = '(';
                else if (shift && effVk == '0') ch = ')';
                else if (shift) badShift = true;
                if (!badShift) {
                    engine_process_key(ch);
                    eaten = true;
                }
                handled = true;
            }
            if (!handled && (mode == 1 || mode == 2)) {
                char ch = 0;
                if (effVk == VK_OEM_PERIOD && !shift) ch = '.';
                else if (effVk == VK_OEM_PLUS && !shift) ch = '+';
                else if (effVk == VK_OEM_MINUS && !shift) ch = '-';
                else if (effVk == VK_OEM_2 && !shift) ch = '/';
                else if (effVk == VK_OEM_5 && !shift) ch = '%';
                else if (effVk == '6' && shift) ch = '^';
                if (ch != 0) {
                    engine_process_key(ch);
                    eaten = true;
                    handled = true;
                }
            }
        }
    }

    // 3. 翻页（优先于标点语义）
    if (!handled && engine_get_candidate_count() > 0) {
        const bool plusMinus =
            (effVk == VK_OEM_PLUS || effVk == VK_OEM_MINUS) &&
            (keypad ? keys.page_numpad : keys.page_minus_equal);
        const bool commaPeriod =
            (effVk == VK_OEM_COMMA || effVk == VK_OEM_PERIOD) &&
            !keypad && !shiftDown && keys.page_comma_period;
        if (effVk == VK_PRIOR || effVk == VK_NEXT || plusMinus || commaPeriod) {
            const bool forward =
                (effVk == VK_NEXT || effVk == VK_OEM_PLUS || effVk == VK_OEM_PERIOD);
            if (engine_page(forward ? 1 : -1) > 0) {
                eaten = true;
            }
            handled = true;
        }
    }

    // 4. 以词定字（[ 首字 / ] 末字）
    if (!handled && (effVk == VK_OEM_4 || effVk == VK_OEM_6) && !shiftDown &&
        keys.page_brackets && engine_get_candidate_count() > 0) {
        std::string selected;
        if (taishen::ReadEngineTakenChar(effVk == VK_OEM_4, selected)) {
            resp.committed = std::move(selected);
            eaten = true;
            handled = true;
        }
    }

    // 5. 双拼分号编码键
    if (!handled && effVk == VK_OEM_1 && !shift &&
        engine_semicolon_key_active() == 1) {
        engine_process_key(';');
        eaten = true;
        handled = true;
    }

    // 5b. 全拼显式隔音符 '（xi'an / fan'gan）：普通中文全拼输入非空时送入引擎
    // engine_process_key 返回候选数而非 1/0 布尔码，此处无条件吞键（与字母分支一致），
    // 防止候选数 >1 或连按两次 ' 时漏键回文档导致组合串状态分叉。
    if (!handled && effVk == VK_OEM_7 && !shift && !ctrl && !alt &&
        !req.asciiMode && !st.curShuangpin.load() &&
        engine_in_compose() == 0 && engine_input_mode() == 0 &&
        engine_get_pinyin_str(nullptr, 0) > 1) {
        engine_process_key('\'');
        eaten = true;
        handled = true;
    }

    // 6. 字母 A-Z
    if (!handled && effVk >= 'A' && effVk <= 'Z') {
        if (!ctrl && !alt && !req.asciiMode && !capsLock && !shift) {
            const char ch = static_cast<char>(effVk + ('a' - 'A'));
            engine_process_key(static_cast<int>(ch));
            eaten = true;
        }
        handled = true;
    }

    // 7. Ctrl+BackSpace 删音节
    if (!handled && effVk == VK_BACK && ctrl) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_backspace_syllable();
            eaten = true;
        }
        handled = true;
    }

    // 8. Tab / Shift+Tab 移光标
    if (!handled && effVk == VK_TAB) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_move_cursor(shift ? -1 : 1);
            eaten = true;
        }
        handled = true;
    }

    // 8b. ←/→/Home/End 移光标（S2.1：逐字符 ±2 / Ctrl 音节 ±1 / 首尾 ∓3）
    if (!handled && (effVk == VK_LEFT || effVk == VK_RIGHT ||
                     effVk == VK_HOME || effVk == VK_END)) {
        if (!alt && engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_move_cursor(taishen::ipc::CursorDeltaForNavKey(effVk, ctrl));
            eaten = true;
        }
        handled = true;
    }

    // 9. Ctrl+Delete 删候选
    if (!handled && effVk == VK_DELETE && ctrl) {
        if (engine_get_candidate_count() > 0) {
            engine_delete_candidate(0);
            eaten = true;
        }
        handled = true;
    }

    // 10. 退格
    if (!handled && effVk == VK_BACK) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_backspace();
            eaten = true;
        }
        handled = true;
    }

    // 11. 空格选第 0 候选（组词态中间音节继续留组词，末音节返回整词 committed）
    if (!handled && effVk == VK_SPACE) {
        if (engine_get_candidate_count() > 0) {
            std::string selected;
            const bool selectedOk = taishen::ReadEngineSelectedCandidate(0, selected);
            if (selectedOk || engine_in_compose() == 1) {
                if (engine_in_compose() != 1 && selectedOk) {
                    resp.committed = std::move(selected);
                }
                eaten = true;
            }
        }
        handled = true;
    }

    // 12. v 前缀数字分类别名（v1-v9）
    if (!handled && !keypad && effVk >= '1' && effVk <= '9' &&
        engine_is_symbol_prefix() == 1) {
        engine_process_key(static_cast<int>(effVk));
        eaten = true;
        handled = true;
    }

    // 13. 数字键 1-9 选词
    if (!handled && !keypad && effVk >= '1' && effVk <= '9') {
        const int index = static_cast<int>(effVk - '1');
        if (engine_get_candidate_count() > index) {
            std::string selected;
            const bool selectedOk = taishen::ReadEngineSelectedCandidate(index, selected);
            if (selectedOk || engine_in_compose() == 1) {
                if (engine_in_compose() != 1 && selectedOk) {
                    resp.committed = std::move(selected);
                }
                eaten = true;
            }
        } else if (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1) {
            eaten = true;
        }
        handled = true;
    }

    // 14. 输入进行中按 0 或小键盘数字
    if (!handled && effVk >= '0' && effVk <= '9' &&
        (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1)) {
        eaten = true;
        handled = true;
    }

    // 15. 回车提交原拼音串
    if (!handled && effVk == VK_RETURN) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            std::string py;
            taishen::ReadEnginePinyin(py);
            engine_reset();
            resp.committed = std::move(py);
            eaten = true;
        }
        handled = true;
    }

    // 16. Esc 取消
    if (!handled && effVk == VK_ESCAPE) {
        if (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_reset();
        }
        eaten = false;
        handled = true;
    }

    resp.eaten = eaten;
    PopulateCandidateResponse(resp);
    resp.stateB64 = BuildServerEditStateB64Locked(
        st,
        req.asciiMode,
        resp.pinyin,
        resp.cursor,
        resp.inputMode,
        resp.semicolonActive,
        resp.inCompose,
        resp.candidates.size(),
        resp.page);
}

ServerClassifyConfigC BuildServerClassifyConfig(const taishen::ImeConfig& cfg)
{
    ServerClassifyConfigC out{};
    out.key_toggle_ascii_ctrl_space = cfg.keys.toggle_ascii_ctrl_space ? 1u : 0u;
    out.key_toggle_ascii_shift = cfg.keys.toggle_ascii_shift ? 1u : 0u;
    out.key_toggle_fullwidth = static_cast<uint8_t>(cfg.keys.toggle_fullwidth & 0xFF);
    out.key_toggle_punct = static_cast<uint8_t>(cfg.keys.toggle_punct & 0xFF);
    out.key_toggle_traditional = static_cast<uint8_t>(cfg.keys.toggle_traditional_key & 0xFF);
    out.page_comma_period = cfg.keys.page_comma_period ? 1u : 0u;
    out.page_minus_equal = cfg.keys.page_minus_equal ? 1u : 0u;
    out.page_brackets = cfg.keys.page_brackets ? 1u : 0u;
    out.page_numpad = cfg.keys.page_numpad ? 1u : 0u;
    out.pair_punct = cfg.pair_punct ? 1u : 0u;
    return out;
}

void RebuildServerClassifyGraph(ServerState& st, const taishen::ImeConfig& cfg)
{
    const ServerClassifyConfigC nextCfg = BuildServerClassifyConfig(cfg);
    uint8_t* ptr = nullptr;
    size_t len = 0;
    const int32_t rc = taishen_server_build_classify_graph(&nextCfg, &ptr, &len);
    if (rc != 0 || ptr == nullptr || len < 0x3C) {
        if (ptr != nullptr) {
            taishen_server_free_bytes(ptr, len);
        }
        taishen::ForceLog("taishen_server: failed to compile classify.bin rc=" +
                          std::to_string(rc));
        return;
    }

    // TSCG 头部 0x0C..0x1C 为 16 字节 content_hash（docs/modules/interp/ISA-v1.md §二）
    const std::string newHash = taishen::HexEncode16(ptr + 0x0C);
    const std::string newB64 = taishen::Base64Encode(ptr, len);
    std::vector<uint8_t> rawCopy(ptr, ptr + len);
    taishen_server_free_bytes(ptr, len);

    uint64_t newGen = 0;
    bool changed = false;
    {
        std::lock_guard<std::mutex> lock(st.classifyMutex);
        st.classifyCfg = nextCfg;
        if (st.classifyGraphGen == 0 || st.classifyGraphHash != newHash) {
            ++st.classifyGraphGen;
            st.classifyGraphIsa = taishen::kSupportedInterpIsa;
            st.classifyGraphHash = newHash;
            st.classifyGraphB64 = newB64;
            st.classifyGraphRaw = std::move(rawCopy);
            changed = true;
        }
        newGen = st.classifyGraphGen;
    }

    if (changed) {
        taishen::ForceLog("taishen_server: compiled classify.bin isa=1 gen=" +
                          std::to_string(newGen) + " bytes=" + std::to_string(len) +
                          " hash=" + newHash);
    }
}

void SelectGraphForClient(ServerState& st,
                          uint16_t clientIsa,
                          uint16_t& outServerIsa,
                          uint16_t& outGraphIsa,
                          uint64_t& outGraphGen,
                          std::string& outGraphHash,
                          std::string& outGraphB64)
{
    std::lock_guard<std::mutex> lock(st.classifyMutex);
    outServerIsa = st.serverMaxIsa;
    outGraphIsa = 0;
    outGraphGen = 0;
    outGraphHash.clear();
    outGraphB64.clear();

    if (st.testIsolatedMode && st.testNoGraph) {
        return;
    }
    if (st.classifyGraphRaw.empty() || st.classifyGraphGen == 0) {
        return;
    }

    // 测试态畸形图注入（S0.5-6）：保留合法 ISA=1 头部以便宿主加载器执行哈希/结构校验并拒绝
    if (st.testIsolatedMode && st.testCorruptGraph) {
        std::vector<uint8_t> corrupt = st.classifyGraphRaw;
        if (corrupt.size() > 0x20) {
            corrupt[corrupt.size() - 1] ^= 0xFFu;
            corrupt[0x0C] ^= 0x5Au;
        }
        outGraphIsa = taishen::kSupportedInterpIsa;
        outGraphGen = st.classifyGraphGen;
        outGraphHash = st.classifyGraphHash;
        outGraphB64 = taishen::Base64Encode(corrupt.data(), corrupt.size());
        return;
    }

    // ISA 协商：若服务端主 ISA 高于宿主支持版本
    if (st.serverMaxIsa > clientIsa) {
        // N-1 降级：服务端同时具备 v1 编译器且未关闭降级时，下发 max(common ISA) = v1 图
        if (!(st.testIsolatedMode && st.testNoV1Fallback) &&
            clientIsa >= taishen::kSupportedInterpIsa) {
            outGraphIsa = taishen::kSupportedInterpIsa;
            outGraphGen = st.classifyGraphGen;
            outGraphHash = st.classifyGraphHash;
            outGraphB64 = st.classifyGraphB64;
            return;
        }
        // 无共同 ISA（或测试关闭 N-1 降级）：下发高 ISA 版本头，驱动宿主退化为 50ms 同步 IPC classify
        std::vector<uint8_t> higherIsa = st.classifyGraphRaw;
        if (higherIsa.size() >= 6) {
            higherIsa[4] = static_cast<uint8_t>(st.serverMaxIsa & 0xFFu);
            higherIsa[5] = static_cast<uint8_t>((st.serverMaxIsa >> 8) & 0xFFu);
        }
        outGraphIsa = st.serverMaxIsa;
        outGraphGen = st.classifyGraphGen;
        outGraphHash = st.classifyGraphHash;
        outGraphB64 = taishen::Base64Encode(higherIsa.data(), higherIsa.size());
        return;
    }

    outGraphIsa = st.classifyGraphIsa;
    outGraphGen = st.classifyGraphGen;
    outGraphHash = st.classifyGraphHash;
    outGraphB64 = st.classifyGraphB64;
}

static std::string EncodeServerEditStateC(const ServerEditStateC& cState)
{
    uint8_t* ptr = nullptr;
    size_t len = 0;
    if (taishen_server_encode_edit_state(&cState, &ptr, &len) != 0 || ptr == nullptr) {
        if (ptr != nullptr) {
            taishen_server_free_bytes(ptr, len);
        }
        return std::string();
    }
    const std::string b64 = taishen::Base64Encode(ptr, len);
    taishen_server_free_bytes(ptr, len);
    return b64;
}

std::string BuildServerEditStateB64Locked(ServerState& st,
                                          bool asciiMode,
                                          const std::string& rawPinyin,
                                          int32_t cursor,
                                          int32_t inputMode,
                                          bool semicolonActive,
                                          bool inCompose,
                                          size_t pageLen,
                                          int32_t page)
{
    ServerEditStateC cState{};
    cState.buffer_utf8 = rawPinyin.empty()
                             ? nullptr
                             : reinterpret_cast<const uint8_t*>(rawPinyin.data());
    cState.buffer_utf8_len = rawPinyin.size();
    const size_t clampedCursor =
        (cursor >= 0) ? (std::min)(static_cast<size_t>(cursor), taishen::kEditStateBufferCap)
                      : (std::min)(rawPinyin.size(), taishen::kEditStateBufferCap);
    cState.cursor = static_cast<uint8_t>(clampedCursor);

    uint16_t modeBits = 0;
    if (asciiMode) {
        modeBits |= taishen::kModeBitAscii;
    }
    if (st.curAsciiPunct.load()) {
        modeBits |= taishen::kModeBitAsciiPunct;
    }
    if (st.curTraditional.load()) {
        modeBits |= taishen::kModeBitTraditional;
    }
    cState.mode_bits = modeBits;
    cState.special = (inputMode >= 1 && inputMode <= 3)
                         ? static_cast<uint8_t>(inputMode)
                         : taishen::kSpecialModeNone;
    cState.semicolon_active = semicolonActive ? 1u : 0u;
    cState.in_compose = inCompose ? 1u : 0u;
    cState.page_len = static_cast<uint8_t>((std::min)(pageLen, static_cast<size_t>(10)));
    cState.page_cursor = (page > 0) ? static_cast<uint16_t>((std::min)(page, 65535)) : 0u;
    cState.view_rev = st.stateViewRev.fetch_add(1) + 1;
    cState.last_ts_ms = static_cast<uint64_t>(GetTickCount64());
    return EncodeServerEditStateC(cState);
}

std::string BuildInitialEditStateB64(ServerState& st)
{
    ServerEditStateC cState{};
    uint16_t modeBits = 0;
    if (st.curAsciiPunct.load()) {
        modeBits |= taishen::kModeBitAsciiPunct;
    }
    if (st.curTraditional.load()) {
        modeBits |= taishen::kModeBitTraditional;
    }
    cState.mode_bits = modeBits;
    cState.view_rev = st.stateViewRev.load();
    cState.last_ts_ms = static_cast<uint64_t>(GetTickCount64());
    return EncodeServerEditStateC(cState);
}

bool HandleServerClassify(ServerState& st,
                          const taishen::ipc::ClassifyRequest& req,
                          taishen::ipc::ClassifyResponse& resp)
{
    resp = taishen::ipc::ClassifyResponse{};
    if (st.testIsolatedMode && st.testClassifyDelayMs > 0) {
        Sleep(st.testClassifyDelayMs);
    }

    std::vector<uint8_t> stateBytes;
    if (!taishen::Base64Decode(req.stateB64, stateBytes) || stateBytes.empty() ||
        stateBytes.size() > taishen::kEditStateMaxBytes) {
        resp.ok = false;
        resp.verdict = taishen::kKeyVerdictPass;
        return true;
    }

    ServerClassifyConfigC cfgCopy{};
    {
        std::lock_guard<std::mutex> lock(st.classifyMutex);
        cfgCopy = st.classifyCfg;
    }

    uint8_t intentBuf[256] = {0};
    size_t intentLen = 0;
    const uint8_t verdict = taishen_server_classify_sync(
        &cfgCopy,
        stateBytes.data(),
        stateBytes.size(),
        req.code,
        req.mods,
        req.caps,
        intentBuf,
        sizeof(intentBuf),
        &intentLen);

    resp.ok = true;
    resp.verdict = verdict;
    if (intentLen > 0 && intentLen <= sizeof(intentBuf)) {
        resp.intentB64 = taishen::Base64Encode(intentBuf, intentLen);
    }
    return true;
}

void HandleServerCommit(ServerState& st, const taishen::ipc::CommitRequest& req)
{
    std::lock_guard<std::mutex> lock(st.engineMutex);
    if (req.word.empty()) {
        if (st.activeInputSessionId == req.sessionId) {
            engine_reset();
        }
        return;
    }
    if (st.activeInputSessionId == req.sessionId && req.index >= 0) {
        std::string curPy;
        std::string curWord;
        taishen::ReadEnginePinyin(curPy);
        const bool gotCand = taishen::ReadEngineCandidate(req.index, curWord);
        if (curPy == req.pinyin && gotCand && curWord == req.word) {
            std::string dummy;
            taishen::ReadEngineSelectedCandidate(req.index, dummy);
            return;
        }
    }
    engine_commit_word(req.pinyin.c_str(), req.word.c_str());
}

} // namespace server
} // namespace taishen
