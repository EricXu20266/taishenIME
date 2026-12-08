/// TSF 按键处理逻辑实现 — 键码 → 引擎 FFI 映射
///
/// 规则表（对应 SPEC §四）：
///   VK_A..VK_Z → engine_process_key（吞键）
///   VK_BACK    → engine_backspace（吞键）
///   VK_SPACE   → 候选数>0 时选第 0 个（吞键）
///   VK_1..VK_9 → 候选数>索引 时选该候选（吞键）
///   其他       → 透传

#include "tsf_keyevent.h"
#ifndef TAISHEN_THIN_DLL
#include "runtime_bridge.h"
#include "interp_host.h"
#endif
#include "app_state.h"

#include <algorithm>
#include <utility> // std::move

namespace taishen {

static bool IsPureModifierVk(int vk)
{
    return vk == 0 ||
           vk == VK_SHIFT || vk == VK_LSHIFT || vk == VK_RSHIFT ||
           vk == VK_CONTROL || vk == VK_LCONTROL || vk == VK_RCONTROL ||
           vk == VK_MENU || vk == VK_LMENU || vk == VK_RMENU ||
           vk == VK_CAPITAL || vk == VK_NUMLOCK || vk == VK_SCROLL ||
           vk == VK_LWIN || vk == VK_RWIN ||
           vk == VK_PROCESSKEY || vk == VK_PACKET ||
           (vk >= 0x15 && vk <= 0x1F) ||
           vk == VK_NONAME || vk == 0xFF;
}

void UpdateAfterDigitOnPassthrough(bool& afterDigit,
                                   int effVk,
                                   int rawVk,
                                   bool shiftDown,
                                   bool ctrlDown,
                                   bool altDown)
{
    if (IsPureModifierVk(rawVk) || IsPureModifierVk(effVk)) {
        return;
    }
    const bool isNumpadDigit = (rawVk >= VK_NUMPAD0 && rawVk <= VK_NUMPAD9);
    const bool isMainDigit = !shiftDown && (effVk >= '0' && effVk <= '9');
    afterDigit = !ctrlDown && !altDown && (isNumpadDigit || isMainDigit);
}

// ── 键位绑定（0.1.49）：默认值与微软拼音「按键」页一致 ──
static KeyBindingState g_keyBindings;
void SetKeyBindings(const KeyBindingState& st) { g_keyBindings = st; }
const KeyBindingState& GetKeyBindings() { return g_keyBindings; }

/// ASCII → 全角：空格 U+3000、可见字符 +0xFEE0。中文原样。
std::wstring ToFullWidth(const std::wstring& text)
{
    std::wstring out;
    out.reserve(text.size());
    for (const wchar_t c : text) {
        if (c == L' ') {
            out.push_back(L'\u3000');
        } else if (c >= 0x21 && c <= 0x7E) {
            out.push_back(static_cast<wchar_t>(c + 0xFEE0));
        } else {
            out.push_back(c);
        }
    }
    return out;
}

/// P2-4 小键盘归一（对标 rime KP_0-9 等键绑定）：小键盘键 → 主键盘等价键。
int NormalizeKeypad(int vk)
{
    if (vk >= VK_NUMPAD0 && vk <= VK_NUMPAD9) {
        return vk - VK_NUMPAD0 + '0';
    }
    if (vk == VK_DECIMAL) {
        return VK_OEM_PERIOD;
    }
    if (vk == VK_ADD) {
        return VK_OEM_PLUS;
    }
    if (vk == VK_SUBTRACT) {
        return VK_OEM_MINUS;
    }
    if (vk == VK_MULTIPLY) {
        return '8'; // 近似主键盘 *（Shift+8）
    }
    if (vk == VK_DIVIDE) {
        return VK_OEM_2;
    }
    if (vk == VK_SEPARATOR) {
        return VK_OEM_COMMA;
    }
    return vk;
}

/// 是否小键盘键（原始键码判定，不归一）。
bool IsKeypadKey(int rawVk)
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

/// 小键盘键的 Shift 等价判定：+ (VK_ADD) 与 * (VK_MULTIPLY) 在主键盘上
/// 分别需要 Shift+= 与 Shift+8 才产出同一字符。
bool KeypadShiftEquivalent(int rawVk)
{
    return rawVk == VK_ADD || rawVk == VK_MULTIPLY;
}

/// V0.2.36 vim_mode 键判定：Esc / Ctrl+C / Ctrl+[（vim 中等价 Esc）。
/// 只读判断（读 GetKeyState），无副作用。
bool IsVimModeKey(int vk)
{
    if (vk == VK_ESCAPE) {
        return true;
    }
    const bool ctrl = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    // VK_OEM_4 = '['（美式键盘）
    return ctrl && (vk == 'C' || vk == VK_OEM_4);
}

#ifndef TAISHEN_THIN_DLL
namespace {
struct TestPunctSession {
    bool pairPunct = true;
    bool doubleQuoteOpen = false;
    bool singleQuoteOpen = false;
    bool afterDigit = false;
};
TestPunctSession g_testPunct;

rt::ClassifyConfigWire BuildTestClassifyConfig()
{
    rt::ClassifyConfigWire cfg{};
    cfg.keyToggleAsciiCtrlSpace = g_keyBindings.toggleAsciiCtrlSpace;
    cfg.keyToggleAsciiShift = g_keyBindings.toggleAsciiShift ? 1u : 0u;
    cfg.keyToggleFullwidth = static_cast<uint8_t>(g_keyBindings.toggleFullwidth & 0xFF);
    cfg.keyTogglePunct = static_cast<uint8_t>(g_keyBindings.togglePunct & 0xFF);
    cfg.keyToggleTraditional = static_cast<uint8_t>(g_keyBindings.toggleTraditionalKey & 0xFF);
    cfg.pageCommaPeriod = g_keyBindings.pageCommaPeriod;
    cfg.pageMinusEqual = g_keyBindings.pageMinusEqual;
    cfg.pageBrackets = g_keyBindings.pageBrackets;
    cfg.pageNumpad = g_keyBindings.pageNumpad;
    cfg.pairPunct = g_testPunct.pairPunct;
    return cfg;
}
} // namespace

void ResetTestPunctState()
{
    g_testPunct = TestPunctSession{};
}

void SetTestPairPunct(bool enabled)
{
    g_testPunct.pairPunct = enabled;
}

void SetTestAfterDigit(bool afterDigit)
{
    g_testPunct.afterDigit = afterDigit;
}

bool GetTestAfterDigit()
{
    return g_testPunct.afterDigit;
}

/// 仅非薄 DLL 测试目标使用的按键预测试包装：直接委托 Rust `core_engine::classify_ref`
/// （通过 `taishen_step` / `ClassifySync`），C++ 侧零吞键/标点规则（S0.5-5 / S2-3 / C1）。
bool ShouldEatKey(int vk, bool vimPassthrough, int rawVk) {
    const uint32_t code = static_cast<uint32_t>(rawVk != 0 ? rawVk : vk);
    const bool shiftDown = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
    const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
    const bool superDown = ((GetKeyState(VK_LWIN) & 0x8000) != 0) ||
                           ((GetKeyState(VK_RWIN) & 0x8000) != 0);
    const bool keypad = IsKeypadKey(static_cast<int>(code));
    const bool capsLock = (GetKeyState(VK_CAPITAL) & 0x0001) != 0;

    uint32_t mods = 0;
    uint32_t caps = kInterpCapsLower;
    BuildInterpModsAndCaps(shiftDown, ctrlDown, altDown, superDown,
                           keypad, capsLock, mods, caps);

    const auto snap = rt::GetSnapshot();
    EditStateCache st;
    st.bufferUtf8 = snap.pinyin;
    st.cursor = static_cast<uint8_t>(
        (std::min)(static_cast<size_t>(snap.cursor), kEditStateBufferCap));
    st.SetAscii(snap.IsAscii());
    st.SetAsciiPunct(snap.IsAsciiPunct());
    st.SetFullWidth(snap.IsFullWidth());
    st.SetTraditional(snap.IsTraditional());
    st.SetVimApp(vimPassthrough);
    st.special = (snap.inputMode >= 1 && snap.inputMode <= 3)
                     ? snap.inputMode
                     : kSpecialModeNone;
    st.semicolonActive = snap.semicolonActive;
    st.inCompose = snap.inCompose;
    st.pageLen = static_cast<uint8_t>((std::min)(snap.CandidateCount(), 10));
    st.doubleQuoteOpen = g_testPunct.doubleQuoteOpen;
    st.singleQuoteOpen = g_testPunct.singleQuoteOpen;
    st.afterDigit = g_testPunct.afterDigit;

    uint8_t stateBuf[kEditStateMaxBytes];
    const size_t stateLen = EncodeEditStatePostcard(st, stateBuf, sizeof(stateBuf));
    if (stateLen == 0) {
        return false;
    }

    const auto cfg = BuildTestClassifyConfig();
    const uint8_t verdict = rt::ClassifySync(
        cfg, stateBuf, stateLen, code,
        static_cast<uint16_t>(mods & 0xFFFFu),
        static_cast<uint8_t>(caps & 0xFFu));
    return verdict != kKeyVerdictPass;
}
#endif // !TAISHEN_THIN_DLL

#ifndef TAISHEN_THIN_DLL
bool HandleKeyDown(int vk, LPARAM /*lparam*/, KeyEventResult& out, int rawVk) {
    const uint32_t code = static_cast<uint32_t>(rawVk != 0 ? rawVk : vk);
    const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
    const bool superDown = ((GetKeyState(VK_LWIN) & 0x8000) != 0) ||
                           ((GetKeyState(VK_RWIN) & 0x8000) != 0);
    const bool keypad = IsKeypadKey(static_cast<int>(code));
    const bool shiftRaw = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
    const bool shiftDown = shiftRaw || KeypadShiftEquivalent(static_cast<int>(code));
    const bool capsLock = (GetKeyState(VK_CAPITAL) & 0x0001) != 0;

    const auto snap = rt::GetSnapshot();
    const auto settings = rt::GetSettings();

    // Ctrl+Space：切换中英文模式
    if (vk == VK_SPACE && ctrlDown && g_keyBindings.toggleAsciiCtrlSpace) {
        taishen::AppStateSetAscii(!snap.IsAscii());
        out.eaten = true;
        out.state_changed = true;
        return true;
    }

    // Shift+Space：全/半角切换
    if (vk == VK_SPACE && shiftDown && !ctrlDown &&
        g_keyBindings.toggleFullwidth == 1) {
        rt::SetOption(rt::kOptFullWidth, snap.IsFullWidth() ? 0u : 1u);
        out.eaten = true;
        return true;
    }

    // Ctrl+.：中英标点切换
    if (vk == VK_OEM_PERIOD && ctrlDown && !shiftDown &&
        g_keyBindings.togglePunct == 1) {
        rt::SetOption(rt::kOptAsciiPunct, snap.IsAsciiPunct() ? 0u : 1u);
        out.eaten = true;
        out.state_changed = true;
        return true;
    }

    // Ctrl+Shift+<字母>：简繁切换
    if (g_keyBindings.toggleTraditionalKey != 0 &&
        vk == g_keyBindings.toggleTraditionalKey && ctrlDown && shiftDown) {
        rt::SetOption(rt::kOptTraditional, snap.IsTraditional() ? 0u : 1u);
        out.eaten = true;
        out.state_changed = true;
        return true;
    }

    // P1-4 特殊输入模式（计算器 c / 数字大写 R / Unicode U）
    {
        const int mode = static_cast<int>(snap.inputMode);
        if (mode == 1 || mode == 2 || mode == 3) {
            const bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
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
                    const auto reply = rt::ProcessKey(static_cast<uint32_t>(kp));
                    out.eaten = true;
                    out.state_changed = true;
                    out.candidate_count = reply.snapshot.CandidateCount();
                    return true;
                }
            }
            if (vk >= '0' && vk <= '9') {
                char ch = static_cast<char>(vk);
                if (shift && vk == '8') { ch = '*'; }
                else if (shift && vk == '9') { ch = '('; }
                else if (shift && vk == '0') { ch = ')'; }
                else if (shift) { return false; }
                const auto reply = rt::ProcessKey(static_cast<uint32_t>(ch));
                out.eaten = true;
                out.state_changed = true;
                out.candidate_count = reply.snapshot.CandidateCount();
                return true;
            }
            if (mode == 1 || mode == 2) {
                char ch = 0;
                if (vk == VK_OEM_PERIOD && !shift) { ch = '.'; }
                else if (vk == VK_OEM_PLUS && !shift) { ch = '+'; }
                else if (vk == VK_OEM_MINUS && !shift) { ch = '-'; }
                else if (vk == VK_OEM_2 && !shift) { ch = '/'; }
                else if (vk == VK_OEM_5 && !shift) { ch = '%'; }
                else if (vk == '6' && shift) { ch = '^'; }
                if (ch != 0) {
                    const auto reply = rt::ProcessKey(static_cast<uint32_t>(ch));
                    out.eaten = true;
                    out.state_changed = true;
                    out.candidate_count = reply.snapshot.CandidateCount();
                    return true;
                }
            }
        }
    }

    // 翻页键
    {
        const bool plusMinus =
            (vk == VK_OEM_PLUS || vk == VK_OEM_MINUS) &&
            (keypad ? g_keyBindings.pageNumpad : g_keyBindings.pageMinusEqual);
        const bool commaPeriod =
            (vk == VK_OEM_COMMA || vk == VK_OEM_PERIOD) && !keypad &&
            !shiftDown && g_keyBindings.pageCommaPeriod;
        if ((vk == VK_PRIOR || vk == VK_NEXT || plusMinus || commaPeriod) &&
            snap.CandidateCount() > 0) {
            const bool forward =
                (vk == VK_NEXT || vk == VK_OEM_PLUS || vk == VK_OEM_PERIOD);
            const auto reply = rt::Page(forward ? 1 : -1);
            if (reply.snapshot.CandidateCount() > 0) {
                out.eaten = true;
                out.state_changed = true;
                out.candidate_count = reply.snapshot.CandidateCount();
                return true;
            }
        }
    }

    // 以词定字（0.2.24）：[ 取首字，] 取末字
    if ((vk == VK_OEM_4 || vk == VK_OEM_6) && !shiftDown &&
        g_keyBindings.pageBrackets && snap.CandidateCount() > 0) {
        const auto reply = rt::TakeChar(vk == VK_OEM_4);
        if (reply.hasCommitted && !reply.committedText.empty()) {
            out.committed = Utf8ToWide(reply.committedText);
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
    }

    // 双拼分号编码键
    if (vk == VK_OEM_1 && (GetKeyState(VK_SHIFT) & 0x8000) == 0 && snap.semicolonActive) {
        const auto reply = rt::ProcessKey(static_cast<uint32_t>(';'));
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = reply.snapshot.CandidateCount();
        return true;
    }
    // 全拼显式隔音符 '
    if (vk == VK_OEM_7 && !shiftDown &&
        (GetKeyState(VK_CONTROL) & 0x8000) == 0 &&
        (GetKeyState(VK_MENU) & 0x8000) == 0 &&
        !snap.IsAscii() && !settings.shuangpin &&
        !snap.inCompose && snap.inputMode == 0 && !snap.pinyin.empty()) {
        const auto reply = rt::ProcessKey(static_cast<uint32_t>('\''));
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = reply.snapshot.CandidateCount();
        return true;
    }

    // 中文模式：标点键统一走 Rust `classify_ref` / `punct_fst.toml`（零 C++ 标点表）
    if (!snap.IsAscii() && !snap.IsAsciiPunct() && !ctrlDown && !altDown &&
        !(vk >= 'A' && vk <= 'Z')) {
        uint32_t mods = 0;
        uint32_t caps = kInterpCapsLower;
        BuildInterpModsAndCaps(shiftRaw, ctrlDown, altDown, superDown,
                               keypad, capsLock, mods, caps);

        const auto cfg = BuildTestClassifyConfig();
        auto evalPunct = [&](bool afterDigitFlag, DecodedKeyIntent& decoded) -> bool {
            EditStateCache probe;
            probe.SetAscii(false);
            probe.SetAsciiPunct(false);
            probe.SetFullWidth(snap.IsFullWidth());
            probe.SetTraditional(snap.IsTraditional());
            probe.doubleQuoteOpen = g_testPunct.doubleQuoteOpen;
            probe.singleQuoteOpen = g_testPunct.singleQuoteOpen;
            probe.afterDigit = afterDigitFlag;
            uint8_t stateBuf[kEditStateMaxBytes];
            const size_t stateLen = EncodeEditStatePostcard(probe, stateBuf, sizeof(stateBuf));
            if (stateLen == 0) {
                return false;
            }
            std::vector<uint8_t> intentBytes;
            const uint8_t verdict = rt::ClassifySync(
                cfg, stateBuf, stateLen, code,
                static_cast<uint16_t>(mods & 0xFFFFu),
                static_cast<uint8_t>(caps & 0xFFu),
                &intentBytes);
            return verdict == kKeyVerdictEatAndStep &&
                   DecodeKeyIntentPostcard(intentBytes.data(), intentBytes.size(), decoded) &&
                   decoded.IsTextOutput();
        };

        const bool hadDigitBefore = g_testPunct.afterDigit;
        const bool hasActiveInput = snap.inCompose ||
                                    (snap.CandidateCount() > 0) ||
                                    !snap.pinyin.empty();
        DecodedKeyIntent probeIntent;
        if (evalPunct(hadDigitBefore, probeIntent)) {
            std::wstring commit;
            if (hasActiveInput) {
                if (snap.inCompose) {
                    commit += Utf8ToWide(snap.composePrefix);
                    rt::Reset();
                } else if (snap.CandidateCount() > 0) {
                    const auto sel = rt::SelectCandidate(0);
                    if (sel.hasCommitted && !sel.committedText.empty()) {
                        commit += Utf8ToWide(sel.committedText);
                    }
                } else if (!snap.pinyin.empty()) {
                    rt::Reset();
                }
            }
            const bool evalAfterDigit =
                hasActiveInput
                    ? (!commit.empty() && commit.back() >= L'0' && commit.back() <= L'9')
                    : hadDigitBefore;
            DecodedKeyIntent finalIntent = probeIntent;
            if (evalAfterDigit != hadDigitBefore) {
                evalPunct(evalAfterDigit, finalIntent);
            }
            EditStateCache punctSync;
            punctSync.doubleQuoteOpen = g_testPunct.doubleQuoteOpen;
            punctSync.singleQuoteOpen = g_testPunct.singleQuoteOpen;
            punctSync.afterDigit = g_testPunct.afterDigit;
            UpdatePunctStateFromDecodedIntent(punctSync, finalIntent);
            g_testPunct.doubleQuoteOpen = punctSync.doubleQuoteOpen;
            g_testPunct.singleQuoteOpen = punctSync.singleQuoteOpen;
            g_testPunct.afterDigit = false;

            commit += Utf8ToWide(finalIntent.TextUtf8());
            out.committed = commit;
            out.caret_offset = finalIntent.CaretOffset();
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
    }

    // 英文字母 A-Z
    if (vk >= 'A' && vk <= 'Z') {
        const bool ctrlNow = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
        const bool altNow = (GetKeyState(VK_MENU) & 0x8000) != 0;
        const bool shiftNow = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
        if (ctrlNow || altNow) {
            return false;
        }
        if (snap.IsAscii()) {
            return false;
        }
        if (capsLock) {
            std::wstring commit;
            if (snap.inCompose) {
                commit += Utf8ToWide(snap.composePrefix);
                rt::Reset();
            } else if (snap.CandidateCount() > 0) {
                const auto sel = rt::SelectCandidate(0);
                if (sel.hasCommitted && !sel.committedText.empty()) {
                    commit += Utf8ToWide(sel.committedText);
                }
            } else if (!snap.pinyin.empty()) {
                rt::Reset();
            }
            commit += static_cast<wchar_t>(shiftNow ? (vk + ('a' - 'A')) : vk);
            g_testPunct.afterDigit = false;
            out.committed = commit;
            out.eaten = true;
            out.state_changed = true;
            out.multirow_collapse = true;
            return true;
        }
        if (shiftNow) {
            std::wstring commit;
            if (snap.inCompose) {
                commit += Utf8ToWide(snap.composePrefix);
                rt::Reset();
            } else if (snap.CandidateCount() > 0) {
                const auto sel = rt::SelectCandidate(0);
                if (sel.hasCommitted && !sel.committedText.empty()) {
                    commit += Utf8ToWide(sel.committedText);
                }
            } else if (!snap.pinyin.empty()) {
                rt::Reset();
            }
            commit += static_cast<wchar_t>(vk);
            g_testPunct.afterDigit = false;
            out.committed = commit;
            out.eaten = true;
            out.state_changed = true;
            out.multirow_collapse = true;
            return true;
        }
        g_testPunct.afterDigit = false;
        const uint32_t ch = static_cast<uint32_t>(vk + ('a' - 'A'));
        const auto reply = rt::ProcessKey(ch);
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = reply.snapshot.CandidateCount();
        out.multirow_collapse = true;
        return true;
    }

    // Ctrl+BackSpace：按音节退格
    if (vk == VK_BACK && (GetKeyState(VK_CONTROL) & 0x8000)) {
        if (!snap.pinyin.empty()) {
            const auto reply = rt::BackspaceSyllable();
            out.eaten = true;
            out.state_changed = true;
            out.candidate_count = reply.snapshot.CandidateCount();
            out.multirow_collapse = true;
            return true;
        }
        return false;
    }

    // Tab/Shift+Tab：按音节移动光标
    if (vk == VK_TAB) {
        if (!snap.pinyin.empty()) {
            const bool shiftNow = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
            rt::MoveCursor(shiftNow ? -1 : 1);
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
        return false;
    }

    // ←/→/Home/End：移动光标
    if (vk == VK_LEFT || vk == VK_RIGHT || vk == VK_HOME || vk == VK_END) {
        if (!(GetKeyState(VK_MENU) & 0x8000) && !snap.pinyin.empty()) {
            rt::MoveCursor(ipc::CursorDeltaForNavKey(static_cast<uint32_t>(vk), ctrlDown));
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
        return false;
    }

    // Ctrl+Delete：删除当前页首候选
    if (vk == VK_DELETE && (GetKeyState(VK_CONTROL) & 0x8000)) {
        if (snap.CandidateCount() > 0) {
            rt::SessionSnapshot updated;
            rt::CandidateMemoryOp(rt::kMemOpDeleteCandidate, nullptr, "", 0, &updated);
            out.eaten = true;
            out.state_changed = true;
            out.candidate_count = updated.CandidateCount();
            out.multirow_collapse = true;
            return true;
        }
        return false;
    }

    // Backspace
    if (vk == VK_BACK) {
        if (snap.pinyin.empty()) {
            return false;
        }
        const auto reply = rt::Backspace();
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = reply.snapshot.CandidateCount();
        out.multirow_collapse = true;
        return true;
    }

    // Space：选第 0 个候选
    if (vk == VK_SPACE) {
        if (snap.CandidateCount() > 0) {
            const auto reply = rt::SelectCandidate(0);
            if ((reply.hasCommitted && !reply.committedText.empty()) || reply.snapshot.inCompose) {
                if (reply.hasCommitted) {
                    out.committed = Utf8ToWide(reply.committedText);
                } else if (reply.snapshot.inCompose && !snap.pageCandidates.empty()) {
                    out.committed = Utf8ToWide(snap.pageCandidates[0].DisplayText());
                }
                out.eaten = true;
                out.state_changed = true;
                return true;
            }
        }
        return false;
    }

    // v 前缀数字分类别名
    if (!keypad && vk >= '1' && vk <= '9' && snap.isSymbolPrefix) {
        const auto reply = rt::ProcessKey(static_cast<uint32_t>(vk));
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = reply.snapshot.CandidateCount();
        return true;
    }

    // 数字键 1-9：选词
    if (!keypad && vk >= '1' && vk <= '9') {
        const int index = vk - '1';
        if (snap.CandidateCount() > index) {
            const auto reply = rt::SelectCandidate(static_cast<uint8_t>(index));
            if ((reply.hasCommitted && !reply.committedText.empty()) || reply.snapshot.inCompose) {
                if (reply.hasCommitted) {
                    out.committed = Utf8ToWide(reply.committedText);
                } else if (reply.snapshot.inCompose &&
                           static_cast<size_t>(index) < snap.pageCandidates.size()) {
                    out.committed = Utf8ToWide(
                        snap.pageCandidates[static_cast<size_t>(index)].DisplayText());
                }
                out.eaten = true;
                out.state_changed = true;
                return true;
            }
        }
        if (snap.inCompose || !snap.pinyin.empty()) {
            out.eaten = true;
            return true;
        }
        return false;
    }

    // 输入进行中按 0 或小键盘数字
    if (vk >= '0' && vk <= '9' && (snap.inCompose || !snap.pinyin.empty())) {
        out.eaten = true;
        return true;
    }

    // 多行展开/收起
    if (vk == VK_DOWN || vk == VK_UP) {
        if (snap.CandidateCount() > 0) {
            out.eaten = true;
            out.state_changed = true;
            out.multirow_requested = (vk == VK_DOWN);
            out.multirow_collapse = (vk == VK_UP);
            return true;
        }
        return false;
    }

    // 回车
    if (vk == VK_RETURN) {
        if (snap.inCompose && !snap.composePrefix.empty()) {
            rt::Reset();
            out.state_changed = true;
            out.eaten = true;
            out.committed = Utf8ToWide(snap.composePrefix);
            return true;
        }
        if (!snap.pinyin.empty()) {
            rt::Reset();
            out.state_changed = true;
            out.eaten = true;
            out.committed = Utf8ToWide(snap.pinyin);
            return true;
        }
        return false;
    }

    return false;
}
#endif // !TAISHEN_THIN_DLL

std::wstring Utf8ToWide(const std::string& utf8) {
    if (utf8.empty()) {
        return std::wstring();
    }
    const int len = MultiByteToWideChar(CP_UTF8, 0, utf8.c_str(),
                                        static_cast<int>(utf8.size()), nullptr, 0);
    if (len <= 0) {
        return std::wstring();
    }
    std::wstring result(static_cast<size_t>(len), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, utf8.c_str(), static_cast<int>(utf8.size()),
                        &result[0], len);
    return result;
}

std::string WideToUtf8(const std::wstring& wide) {
    if (wide.empty()) {
        return std::string();
    }
    const int len = WideCharToMultiByte(CP_UTF8, 0, wide.c_str(),
                                        static_cast<int>(wide.size()),
                                        nullptr, 0, nullptr, nullptr);
    if (len <= 0) {
        return std::string();
    }
    std::string result(static_cast<size_t>(len), '\0');
    WideCharToMultiByte(CP_UTF8, 0, wide.c_str(),
                        static_cast<int>(wide.size()), &result[0], len,
                        nullptr, nullptr);
    return result;
}

} // namespace taishen
