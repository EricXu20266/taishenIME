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
#include "generated_input_event_tags.h"
#include "interp_host.h"
#include "postcard_codec.h"
#include "render_ipc.h"
#include "runtime_bridge.h"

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

void PopulateCandidateResponse(ServerState& st,
                               const taishen::rt::SessionSnapshot& snap,
                               taishen::ipc::CandidateListResponse& resp)
{
    resp.preedit = snap.preedit;
    resp.pinyin = snap.pinyin;
    resp.syllable = snap.syllableDisplay;

    // F3：把权威数字槽位区间记入 ServerState（start | end<<16）。
    // UI 线程 Show handler 原子读取后喂候选窗；0xFFFFFFFF 才是「未设置」哨兵。
    st.serverDigitSlotsPacked.store(static_cast<uint32_t>(snap.digitSlotStart) |
                                    (static_cast<uint32_t>(snap.digitSlotEnd) << 16));

    resp.inCompose = snap.inCompose;
    resp.composePrefix = snap.inCompose ? snap.composePrefix : std::string();

    resp.page = static_cast<int>(snap.currentPage);
    resp.totalPages = static_cast<int>(snap.totalPages);
    resp.totalCandidates = static_cast<int>(snap.totalCandidates);
    resp.pageSize = static_cast<int>(snap.pageSize);
    resp.selectedIndex = 0;
    resp.cursor = static_cast<int>(snap.cursor);
    resp.inputMode = static_cast<int>(snap.inputMode);
    resp.symbolPrefix = snap.isSymbolPrefix;
    resp.semicolonActive = snap.semicolonActive;

    resp.candidates.clear();
    resp.candidates.reserve(snap.pageCandidates.size());
    for (const auto& src : snap.pageCandidates) {
        taishen::ipc::CandidateItem item;
        item.text = src.DisplayText();
        item.tier = src.tier;
        item.reasons = src.reasons;
        item.hasScore = src.hasScore;
        item.score = src.score;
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

    taishen::rt::SessionSnapshot snap = taishen::rt::GetSnapshot();

    // S4-2c-2a：投机帧透传——捕获最后一个 StepReply 的投机三元组。
    // 帧由 step_event 同步块生成，最后一步的帧对应当前权威态；
    // SetOption 等非步进路径不产帧，runtime 侧另有 base_hash 守卫兜底。
    std::vector<uint8_t> specBytes;
    uint32_t specEpoch = 0;
    uint64_t specStateHash = 0;
    auto captureStep = [&](const taishen::rt::StepReply& reply) {
        snap = reply.snapshot;
        specBytes = reply.speculative;
        specEpoch = reply.specEpoch;
        specStateHash = reply.stateHash;
    };

    // 切换活跃会话或客户端无未完成拼音时重置，杜绝跨会话拼音串串扰；
    // 保留 last_committed / context_map / pin_words / demoted_words，确保跨宿主排序一致。
    if (st.activeInputSessionId != req.sessionId) {
        captureStep(taishen::rt::Reset());
        st.activeInputSessionId = req.sessionId;
    } else if (req.fresh && (snap.inCompose || !snap.pinyin.empty())) {
        captureStep(taishen::rt::Reset());
    }

    if (snap.IsAscii() != req.asciiMode) {
        snap = taishen::rt::SetOption(taishen::rt::kOptAsciiMode, req.asciiMode ? 1u : 0u);
    }
    if ((req.flags & taishen::ipc::kFlagHasTraditional) != 0) {
        const bool targetTrad = (req.flags & taishen::ipc::kFlagTraditional) != 0;
        if (snap.IsTraditional() != targetTrad) {
            snap = taishen::rt::SetOption(taishen::rt::kOptTraditional, targetTrad ? 1u : 0u);
        }
        st.curTraditional.store(snap.IsTraditional());
    }
    if ((req.flags & taishen::ipc::kFlagHasShuangpin) != 0) {
        const bool targetSp = (req.flags & taishen::ipc::kFlagShuangpin) != 0;
        if (st.curShuangpin.load() != targetSp) {
            snap = taishen::rt::SetOption(taishen::rt::kOptShuangpin, targetSp ? 1u : 0u);
            st.curShuangpin.store(targetSp);
        }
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
    bool intentConsumed = false;

    // F4b：intent 驱动（v6 新 DLL 发 classify 意图）。v5 旧 DLL 不发 intentB64，
    // 或解码失败 / StepEvent 未消费 → handled 保持 false，无损回落下方 16 路由。
    if (!req.intentB64.empty()) {
        std::vector<uint8_t> intentBytes;
        if (taishen::Base64Decode(req.intentB64, intentBytes) && !intentBytes.empty()) {
            // 包成 InputEvent::Key{intent}：tag + 原样 KeyIntent 字节（内联枚举，无长度前缀）
            std::vector<uint8_t> eventBytes;
            {
                taishen::postcard::Encoder enc(8 + intentBytes.size());
                enc.WriteVariant(taishen::inputevent::kTagKey);
                enc.AppendRaw(intentBytes.data(), intentBytes.size());
                eventBytes = enc.Bytes();
            }
            const taishen::rt::StepReply reply = taishen::rt::StepEvent(eventBytes);
            captureStep(reply);
            if (reply.consumed) {
                eaten = true;
                handled = true;
                intentConsumed = true;
                if (reply.hasCommitted && !reply.committedText.empty()) {
                    resp.committed = reply.committedText;
                }
            }
            // consumed=false：权威态零触碰，不置 handled → 回落 16 路由
        }
        // 解码失败：不置 handled → 回落 16 路由
    }

    // 1. 组词中间态回车 / 退格优先接管
    if (effVk == VK_RETURN && snap.inCompose && !snap.composePrefix.empty()) {
        resp.committed = snap.composePrefix;
        snap = taishen::rt::Reset().snapshot;
        eaten = true;
        handled = true;
        // F4c 观测：该键的最终语义由路由决定（意图已执行但结果被覆盖），计入 legacy。
        intentConsumed = false;
    }
    if (!handled && effVk == VK_BACK && !ctrl && snap.inCompose && !snap.composePrefix.empty()) {
        captureStep(taishen::rt::ComposeUndo());
        eaten = true;
        handled = true;
    }

    // 2. 特殊模式（计算器 c / 数字大写 R / Unicode U）
    if (!handled) {
        const int mode = static_cast<int>(snap.inputMode);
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
                    captureStep(taishen::rt::ProcessKey(static_cast<uint32_t>(kp)));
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
                    captureStep(taishen::rt::ProcessKey(static_cast<uint32_t>(ch)));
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
                    captureStep(taishen::rt::ProcessKey(static_cast<uint32_t>(ch)));
                    eaten = true;
                    handled = true;
                }
            }
        }
    }

    // 3. 翻页（优先于标点语义）
    if (!handled && snap.CandidateCount() > 0) {
        const bool plusMinus =
            (effVk == VK_OEM_PLUS || effVk == VK_OEM_MINUS) &&
            (keypad ? keys.page_numpad : keys.page_minus_equal);
        const bool commaPeriod =
            (effVk == VK_OEM_COMMA || effVk == VK_OEM_PERIOD) &&
            !keypad && !shiftDown && keys.page_comma_period;
        if (effVk == VK_PRIOR || effVk == VK_NEXT || plusMinus || commaPeriod) {
            const bool forward =
                (effVk == VK_NEXT || effVk == VK_OEM_PLUS || effVk == VK_OEM_PERIOD);
            const auto reply = taishen::rt::Page(forward ? 1 : -1);
            captureStep(reply);
            if (snap.CandidateCount() > 0) {
                eaten = true;
            }
            handled = true;
        }
    }

    // 4. 以词定字（[ 首字 / ] 末字）
    if (!handled && (effVk == VK_OEM_4 || effVk == VK_OEM_6) && !shiftDown &&
        keys.page_brackets && snap.CandidateCount() > 0) {
        const auto reply = taishen::rt::TakeChar(effVk == VK_OEM_4);
        captureStep(reply);
        if (reply.hasCommitted && !reply.committedText.empty()) {
            resp.committed = reply.committedText;
            eaten = true;
            handled = true;
        }
    }

    // 5. 双拼分号编码键
    if (!handled && effVk == VK_OEM_1 && !shift && snap.semicolonActive) {
        captureStep(taishen::rt::ProcessKey(static_cast<uint32_t>(';')));
        eaten = true;
        handled = true;
    }

    // 5b. 全拼显式隔音符 '（xi'an / fan'gan）：普通中文全拼输入非空时送入引擎
    if (!handled && effVk == VK_OEM_7 && !shift && !ctrl && !alt &&
        !req.asciiMode && !st.curShuangpin.load() &&
        !snap.inCompose && snap.inputMode == 0 && !snap.pinyin.empty()) {
        captureStep(taishen::rt::ProcessKey(static_cast<uint32_t>('\'')));
        eaten = true;
        handled = true;
    }

    // 6. 字母 A-Z
    if (!handled && effVk >= 'A' && effVk <= 'Z') {
        if (!ctrl && !alt && !req.asciiMode && !capsLock && !shift) {
            const uint32_t ch = static_cast<uint32_t>(effVk + ('a' - 'A'));
            captureStep(taishen::rt::ProcessKey(ch));
            eaten = true;
        }
        handled = true;
    }

    // 7. Ctrl+BackSpace 删音节
    if (!handled && effVk == VK_BACK && ctrl) {
        if (!snap.pinyin.empty()) {
            captureStep(taishen::rt::BackspaceSyllable());
            eaten = true;
        }
        handled = true;
    }

    // 8. Tab / Shift+Tab 移光标
    if (!handled && effVk == VK_TAB) {
        if (!snap.pinyin.empty()) {
            captureStep(taishen::rt::MoveCursor(shift ? -1 : 1));
            eaten = true;
        }
        handled = true;
    }

    // 8b. ←/→/Home/End 移光标（S2.1：逐字符 ±2 / Ctrl 音节 ±1 / 首尾 ∓3）
    if (!handled && (effVk == VK_LEFT || effVk == VK_RIGHT ||
                     effVk == VK_HOME || effVk == VK_END)) {
        if (!alt && !snap.pinyin.empty()) {
            captureStep(taishen::rt::MoveCursor(taishen::ipc::CursorDeltaForNavKey(effVk, ctrl)));
            eaten = true;
        }
        handled = true;
    }

    // 9. Ctrl+Delete 删候选
    if (!handled && effVk == VK_DELETE && ctrl) {
        if (snap.CandidateCount() > 0) {
            taishen::rt::CandidateMemoryOp(
                taishen::rt::kMemOpDeleteCandidate, nullptr, "", 0, &snap);
            eaten = true;
        }
        handled = true;
    }

    // 10. 退格
    if (!handled && effVk == VK_BACK) {
        if (!snap.pinyin.empty()) {
            captureStep(taishen::rt::Backspace());
            eaten = true;
        }
        handled = true;
    }

    // 11. 空格选第 0 候选（组词态中间音节继续留组词，末音节返回整词 committed）
    if (!handled && effVk == VK_SPACE) {
        if (snap.CandidateCount() > 0) {
            const auto reply = taishen::rt::SelectCandidate(0);
            captureStep(reply);
            if ((reply.hasCommitted && !reply.committedText.empty()) || snap.inCompose) {
                if (!snap.inCompose && reply.hasCommitted && !reply.committedText.empty()) {
                    resp.committed = reply.committedText;
                }
                eaten = true;
            }
        }
        handled = true;
    }

    // 12. v 前缀数字分类别名（v1-v9）
    if (!handled && !keypad && effVk >= '1' && effVk <= '9' && snap.isSymbolPrefix) {
        captureStep(taishen::rt::ProcessKey(effVk));
        eaten = true;
        handled = true;
    }

    // 13. 数字键 1-9 选词
    // F4 完成后删除：F1 起 classify 已对 page_len>0 的数字键统一返回 SelectDigit，
    // 此 vk 路由是 F4 intent 驱动收口前的生产路径过渡保留（旧 DLL 混跑期仍依赖）。
    if (!handled && !keypad && effVk >= '1' && effVk <= '9') {
        const int index = static_cast<int>(effVk - '1');
        if (snap.CandidateCount() > index) {
            const auto reply = taishen::rt::SelectCandidate(static_cast<uint8_t>(index));
            captureStep(reply);
            if ((reply.hasCommitted && !reply.committedText.empty()) || snap.inCompose) {
                if (!snap.inCompose && reply.hasCommitted && !reply.committedText.empty()) {
                    resp.committed = reply.committedText;
                }
                eaten = true;
            }
        } else if (snap.inCompose || !snap.pinyin.empty()) {
            eaten = true;
        }
        handled = true;
    }

    // 14. 输入进行中按 0 或小键盘数字
    if (!handled && effVk >= '0' && effVk <= '9' && (snap.inCompose || !snap.pinyin.empty())) {
        eaten = true;
        handled = true;
    }

    // 15. 回车提交原拼音串
    if (!handled && effVk == VK_RETURN) {
        if (!snap.pinyin.empty()) {
            resp.committed = snap.pinyin;
            captureStep(taishen::rt::Reset());
            eaten = true;
        }
        handled = true;
    }

    // 16. Esc 取消
    if (!handled && effVk == VK_ESCAPE) {
        if (snap.inCompose || !snap.pinyin.empty()) {
            captureStep(taishen::rt::Reset());
        }
        eaten = false;
        handled = true;
    }

    resp.eaten = eaten;
    if (intentConsumed) {
        st.intentPathCount.fetch_add(1, std::memory_order_relaxed);
    } else if (handled) {
        st.legacyPathCount.fetch_add(1, std::memory_order_relaxed);
    }
    PopulateCandidateResponse(st, snap, resp);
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
    // S4-2c-2a：投机帧透传——空字节 = 无投机，specFramesB64 保持空串
    // （DLL 侧以空串判定「无投机」；禁止编码成 "AA==" 之类非空占位）。
    if (!specBytes.empty()) {
        resp.specFramesB64 = taishen::Base64Encode(specBytes.data(), specBytes.size());
        resp.specEpoch = specEpoch;
        resp.stateHash = specStateHash;
    }
}

taishen::rt::ClassifyConfigWire BuildServerClassifyConfig(const taishen::ImeConfig& cfg)
{
    taishen::rt::ClassifyConfigWire out{};
    out.keyToggleAsciiCtrlSpace = cfg.keys.toggle_ascii_ctrl_space;
    out.keyToggleAsciiShift = cfg.keys.toggle_ascii_shift ? 1u : 0u;
    out.keyToggleFullwidth = static_cast<uint8_t>(cfg.keys.toggle_fullwidth & 0xFF);
    out.keyTogglePunct = static_cast<uint8_t>(cfg.keys.toggle_punct & 0xFF);
    out.keyToggleTraditional = static_cast<uint8_t>(cfg.keys.toggle_traditional_key & 0xFF);
    out.pageCommaPeriod = cfg.keys.page_comma_period;
    out.pageMinusEqual = cfg.keys.page_minus_equal;
    out.pageBrackets = cfg.keys.page_brackets;
    out.pageNumpad = cfg.keys.page_numpad;
    out.pairPunct = cfg.pair_punct;
    return out;
}

void RebuildServerClassifyGraph(ServerState& st, const taishen::ImeConfig& cfg)
{
    const auto nextCfg = BuildServerClassifyConfig(cfg);
    // v2 主图（当前 ISA，完整规则）
    std::vector<uint8_t> rawBytes;
    if (!taishen::rt::BuildClassifyGraph(nextCfg, taishen::kSupportedInterpIsa, rawBytes) ||
        rawBytes.size() < 0x3C) {
        taishen::ForceLog("taishen_server: failed to compile classify.bin via taishen_step");
        return;
    }
    // N-1 降级图（旧 DLL 快路径，规则 20 退化为仅 special）；kSupportedInterpIsa<2 时无 N-1
    std::vector<uint8_t> n1Bytes;
    const uint16_t n1Isa =
        taishen::kSupportedInterpIsa >= 2 ? static_cast<uint16_t>(taishen::kSupportedInterpIsa - 1) : 0;
    const bool haveN1 =
        n1Isa >= 1 && taishen::rt::BuildClassifyGraph(nextCfg, n1Isa, n1Bytes) &&
        n1Bytes.size() >= 0x3C;

    // TSCG 头部 0x0C..0x1C 为 16 字节 content_hash（docs/modules/interp/ISA-v1.md §二）
    const std::string newHash = taishen::HexEncode16(rawBytes.data() + 0x0C);
    const std::string newB64 = taishen::Base64Encode(rawBytes.data(), rawBytes.size());
    const std::string n1Hash =
        haveN1 ? taishen::HexEncode16(n1Bytes.data() + 0x0C) : std::string();
    const std::string n1B64 = haveN1 ? taishen::Base64Encode(n1Bytes.data(), n1Bytes.size()) : std::string();
    const size_t len = rawBytes.size();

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
            st.classifyGraphRaw = std::move(rawBytes);
            changed = true;
        }
        if (haveN1) {
            if (st.classifyGraphN1Gen == 0 || st.classifyGraphN1Hash != n1Hash) {
                ++st.classifyGraphN1Gen;
                st.classifyGraphN1Hash = n1Hash;
                st.classifyGraphN1B64 = n1B64;
                st.classifyGraphN1Raw = std::move(n1Bytes);
            }
        } else {
            st.classifyGraphN1Gen = 0;
            st.classifyGraphN1Hash.clear();
            st.classifyGraphN1B64.clear();
            st.classifyGraphN1Raw.clear();
        }
        newGen = st.classifyGraphGen;
    }

    if (changed) {
        taishen::ForceLog("taishen_server: compiled classify.bin isa=" +
                          std::to_string(taishen::kSupportedInterpIsa) + " gen=" +
                          std::to_string(newGen) + " bytes=" + std::to_string(len) +
                          " hash=" + newHash + (haveN1 ? " +N1" : "") +
                          " minusEqual=" + (nextCfg.pageMinusEqual ? "1" : "0") +
                          " numpad=" + (nextCfg.pageNumpad ? "1" : "0") +
                          " trad=" + std::to_string(nextCfg.keyToggleTraditional));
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
        // N-1 降级：服务端具备 N-1 图且未关闭降级时，下发 N-1 图（旧 DLL 快路径，规则 20 仅 special）
        const bool haveN1 = !st.classifyGraphN1Raw.empty() && st.classifyGraphN1Gen > 0;
        if (!(st.testIsolatedMode && st.testNoV1Fallback) && haveN1) {
            outGraphIsa = static_cast<uint16_t>(taishen::kSupportedInterpIsa - 1);
            outGraphGen = st.classifyGraphN1Gen;
            outGraphHash = st.classifyGraphN1Hash;
            outGraphB64 = st.classifyGraphN1B64;
            return;
        }
        // 无 N-1 图（或测试关闭 N-1 降级）：下发高 ISA 版本头，驱动宿主退化为 50ms 同步 IPC classify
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

static std::string EncodeExplicitEditStateB64(const taishen::rt::ExplicitEditStateWire& stWire)
{
    std::vector<uint8_t> bytes;
    if (!taishen::rt::EncodeExplicitEditState(stWire, bytes) || bytes.empty()) {
        return std::string();
    }
    return taishen::Base64Encode(bytes.data(), bytes.size());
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
    taishen::rt::ExplicitEditStateWire wire{};
    wire.bufferUtf8 = rawPinyin;
    const size_t clampedCursor =
        (cursor >= 0) ? (std::min)(static_cast<size_t>(cursor), taishen::kEditStateBufferCap)
                      : (std::min)(rawPinyin.size(), taishen::kEditStateBufferCap);
    wire.cursor = static_cast<uint8_t>(clampedCursor);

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
    wire.modeBits = modeBits;
    wire.special = (inputMode >= 1 && inputMode <= 3)
                       ? static_cast<uint8_t>(inputMode)
                       : taishen::kSpecialModeNone;
    wire.semicolonActive = semicolonActive;
    wire.inCompose = inCompose;
    wire.pageLen = static_cast<uint8_t>((std::min)(pageLen, static_cast<size_t>(10)));
    wire.pageCursor = (page > 0) ? static_cast<uint16_t>((std::min)(page, 65535)) : 0u;
    wire.viewRev = st.stateViewRev.fetch_add(1) + 1;
    wire.lastTsMs = static_cast<uint64_t>(GetTickCount64());
    return EncodeExplicitEditStateB64(wire);
}

std::string BuildInitialEditStateB64(ServerState& st)
{
    taishen::rt::ExplicitEditStateWire wire{};
    uint16_t modeBits = 0;
    if (st.curAsciiPunct.load()) {
        modeBits |= taishen::kModeBitAsciiPunct;
    }
    if (st.curTraditional.load()) {
        modeBits |= taishen::kModeBitTraditional;
    }
    wire.modeBits = modeBits;
    wire.viewRev = st.stateViewRev.load();
    wire.lastTsMs = static_cast<uint64_t>(GetTickCount64());
    return EncodeExplicitEditStateB64(wire);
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

    taishen::rt::ClassifyConfigWire cfgCopy{};
    {
        std::lock_guard<std::mutex> lock(st.classifyMutex);
        cfgCopy = st.classifyCfg;
    }

    std::vector<uint8_t> intentBytes;
    const uint8_t verdict = taishen::rt::ClassifySync(
        cfgCopy,
        stateBytes.data(),
        stateBytes.size(),
        req.code,
        static_cast<uint16_t>(req.mods & 0xFFFFu),
        static_cast<uint8_t>(req.caps & 0xFFu),
        &intentBytes);

    resp.ok = true;
    resp.verdict = verdict;
    if (!intentBytes.empty()) {
        resp.intentB64 = taishen::Base64Encode(intentBytes.data(), intentBytes.size());
    }
    return true;
}

void HandleServerCommit(ServerState& st, const taishen::ipc::CommitRequest& req)
{
    std::lock_guard<std::mutex> lock(st.engineMutex);
    if (req.word.empty()) {
        if (st.activeInputSessionId == req.sessionId) {
            taishen::rt::Reset();
        }
        return;
    }
    if (st.activeInputSessionId == req.sessionId && req.index >= 0) {
        const auto snap = taishen::rt::GetSnapshot();
        if (snap.pinyin == req.pinyin &&
            req.index < snap.CandidateCount() &&
            snap.pageCandidates[static_cast<size_t>(req.index)].DisplayText() == req.word) {
            taishen::rt::SelectCandidate(static_cast<uint8_t>(req.index));
            return;
        }
    }
    taishen::rt::CommitWord(req.pinyin, req.word);
}

void HandleServerHostConsumed(ServerState& st,
                              const taishen::ipc::HostConsumedRequest& req,
                              taishen::ipc::CandidateListResponse& resp)
{
    resp = taishen::ipc::CandidateListResponse{};
    resp.seq = req.seq;
    resp.sessionId = req.sessionId;

    std::vector<uint8_t> intentBytes;
    if (!taishen::Base64Decode(req.intentB64, intentBytes) || intentBytes.empty()) {
        taishen::ForceLog("taishen_server: host_consumed with empty/invalid intentB64 sid=" +
                          std::to_string(req.sessionId));
        PopulateCandidateResponse(st, taishen::rt::GetSnapshot(), resp);
        return;
    }
    std::lock_guard<std::mutex> lock(st.engineMutex);
    if (st.activeInputSessionId != req.sessionId) {
        // 会话已切换：帧必然过期。回当前快照让宿主按正常路径刷新，不置 eaten。
        PopulateCandidateResponse(st, taishen::rt::GetSnapshot(), resp);
        return;
    }
    // S4-2c-2a 零重算：原样转 RuntimeRequest::ReportConsumed（变体 49），
    // 命中/未命中由 runtime 裁决，C++ 侧不重跑 step、不猜测结果。
    // Why: 必须回包——宿主只有拿到 StepReply 才知道命中后上屏了什么，
    // 静默吞掉等于丢键（cf. commit 的 fire-and-forget，后者宿主自带词面）。
    const taishen::rt::StepReply reply = taishen::rt::ReportConsumed(req.baseHash, intentBytes);
    resp.eaten = reply.consumed;
    if (reply.hasCommitted) {
        resp.committed = reply.committedText;
    }
    if (!reply.speculative.empty()) {
        resp.specFramesB64 = taishen::Base64Encode(reply.speculative.data(), reply.speculative.size());
    }
    resp.specEpoch = reply.specEpoch;
    resp.stateHash = reply.stateHash;
    PopulateCandidateResponse(st, reply.snapshot, resp);
    resp.stateB64 = BuildServerEditStateB64Locked(
        st,
        reply.snapshot.IsAscii(),
        resp.pinyin,
        resp.cursor,
        resp.inputMode,
        resp.semicolonActive,
        resp.inCompose,
        resp.candidates.size(),
        resp.page);
}

} // namespace server
} // namespace taishen
