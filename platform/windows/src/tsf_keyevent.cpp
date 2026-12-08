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

/// P1-2 / S2.3 数字小数点状态：最近输入/提交以数字结尾 → 仅 '.' 保半角（其余标点中文）
bool g_lastCommitEndsWithDigit = false;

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

const char* DigitFollowHalfWidthPunct(int vk, bool shift)
{
    // P1-2：收敛为仅小数点 '.'（主键盘 VK_OEM_PERIOD 与小键盘 VK_DECIMAL 一致）在数字后保半角，
    // 逗号/冒号/感叹号/问号等其余标点在数字后一律输出中文全角。
    if (!shift && (vk == VK_OEM_PERIOD || vk == VK_DECIMAL)) {
        return ".";
    }
    return nullptr;
}

bool IsDigitFollowPunctKey(int vk, bool shift)
{
    return g_lastCommitEndsWithDigit &&
           DigitFollowHalfWidthPunct(vk, shift) != nullptr;
}

void UpdateDigitFollowOnPassthrough(int effVk, int rawVk, bool shiftDown,
                                    bool ctrlDown, bool altDown)
{
    if (IsPureModifierVk(rawVk) || IsPureModifierVk(effVk)) {
        return;
    }
    const bool isNumpadDigit = (rawVk >= VK_NUMPAD0 && rawVk <= VK_NUMPAD9);
    const bool isMainDigit = !shiftDown && (effVk >= '0' && effVk <= '9');
    g_lastCommitEndsWithDigit = !ctrlDown && !altDown && (isNumpadDigit || isMainDigit);
}

/// V0.4.x 配对符号表：开符号 → 闭符号（成对上屏 + 光标居中）。
/// 覆盖中文语境常用的全角配对：括号/书名号/方括号/花括号/引号。
/// 半角符号不在此列——成对仅作用于全角（中文模式标点全角化后自然命中）。
static const wchar_t kPairOpenTable[] = {
    L'（', L'《', L'【', L'｛', L'「', L'『', L'〖', L'〈', L'“', L'‘',
};
static const wchar_t kPairCloseTable[] = {
    L'）', L'》', L'】', L'｝', L'」', L'』', L'〗', L'〉', L'”', L'’',
};
static const size_t kPairCount = sizeof(kPairOpenTable) / sizeof(kPairOpenTable[0]);

/// 查询开符号对应的闭符号。非开符号返回 0。
static wchar_t PairCloseFor(wchar_t open)
{
    for (size_t i = 0; i < kPairCount; ++i) {
        if (kPairOpenTable[i] == open) {
            return kPairCloseTable[i];
        }
    }
    return 0;
}

/// 当前开关状态（V0.4.x）：由 tsf_module 从 config.ini 同步。
/// 0=关（单符号上屏） / 1=开（成对+光标居中），默认开。
static int g_pairPunctEnabled = 1;
void SetPairPunctEnabled(bool enabled) { g_pairPunctEnabled = enabled ? 1 : 0; }
bool IsPairPunctEnabled() { return g_pairPunctEnabled != 0; }

// ── 键位绑定（0.1.49）：默认值与微软拼音「按键」页一致 ──
static KeyBindingState g_keyBindings;
void SetKeyBindings(const KeyBindingState& st) { g_keyBindings = st; }
const KeyBindingState& GetKeyBindings() { return g_keyBindings; }

// 全/半角状态：false=半角（默认）。切换键由 key_toggle_fullwidth 决定
static bool g_fullWidth = false;
void SetFullWidthMode(bool on) { g_fullWidth = on; }
bool IsFullWidthMode() { return g_fullWidth; }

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

/// V0.4.x 配对符号扩展（复选标点/引号共用）：
/// sel 为开符号且开关开启 → committed = 开+闭，caretOffset = 开符号宽；
/// 否则 committed = sel，caretOffset = -1。
void ExpandPairPunct(const std::wstring& sel, std::wstring& committed,
                     int& caretOffset)
{
    committed = sel;
    caretOffset = -1;
    if (!IsPairPunctEnabled() || sel.empty()) {
        return;
    }
    const wchar_t close = PairCloseFor(sel[0]);
    if (close != 0) {
        committed += close;
        caretOffset = 1; // 开符号后（sel[0] 占 1 个 wchar）
    }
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
/// 分别需要 Shift+= 与 Shift+8 才产出同一字符。归一化丢掉了这个信息，
/// 若不补回，小键盘 + 会被 MapFullWidthPunct 当成 '='，小键盘 * 会被当成 '8'。
bool KeypadShiftEquivalent(int rawVk)
{
    return rawVk == VK_ADD || rawVk == VK_MULTIPLY;
}

/// 中文模式标点映射表（0.2.27 对齐 rime-ice half_shape；V0.4.x 移除复选，
/// Shift+< > { } 直接上屏书名号/大括号，与引号/括号同一逻辑）。
/// 返回非空 = 该键在当前 Shift 状态下应上屏（吞键）。
/// 对齐 half_shape：`@#%&*+-=/|~` 保留半角，`_`→破折号，`\`→顿号，`$`→¥。
/// 数字键仅在 Shift 时映射，无 Shift 数字透传（候选选择不受影响）。
static const wchar_t* MapFullWidthPunct(int vk, bool shift) {
    switch (vk) {
    case VK_OEM_COMMA:  return shift ? L"《" : L"，";  // , <（< → 书名号开）
    case VK_OEM_PERIOD: return shift ? L"》" : L"。";  // . >（> → 书名号闭）
    case VK_OEM_2:      return shift ? L"？" : L"/";    // '/' '?'（半角 /）
    case VK_OEM_1:      return shift ? L"：" : L"；";   // ';' ':'
    case VK_OEM_4:      return shift ? L"｛" : L"【";   // [ {（{ → 大括号开）
    case VK_OEM_6:      return shift ? L"｝" : L"】";   // ] }（} → 大括号闭）
    case VK_OEM_5:      return shift ? L"|" : L"、";    // '\' '|'（| 半角）
    case VK_OEM_3:      return shift ? L"~" : L"·";    // '`' '~'（· U+00B7）
    case VK_OEM_MINUS:  return shift ? L"——" : L"-";   // '-' '_'（- 半角，_ 破折号）
    case VK_OEM_PLUS:   return shift ? L"+" : L"=";     // '=' '+'（半角）
    case '1': return shift ? L"！" : nullptr;
    case '2': return shift ? L"@" : nullptr;   // @ 半角
    case '3': return shift ? L"#" : nullptr;   // # 半角
    case '4': return shift ? L"¥" : nullptr;   // ¥ U+00A5（half_shape '$':'¥'）
    case '5': return shift ? L"%" : nullptr;   // % 半角
    case '6': return shift ? L"……" : nullptr;  // '^' → 省略号
    case '7': return shift ? L"&" : nullptr;   // & 半角
    case '8': return shift ? L"*" : nullptr;   // * 半角
    case '9': return shift ? L"（" : nullptr;
    case '0': return shift ? L"）" : nullptr;
    default:   return nullptr;
    }
}

const wchar_t* MapFullWidthPunctForKey(int vk, bool shift)
{
    return MapFullWidthPunct(vk, shift);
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
/// 仅非薄 DLL 测试目标使用的按键预测试包装：直接委托 Rust `core_engine::classify_ref`
/// （通过 `taishen_step` / `ClassifySync`），C++ 侧零吞键规则（S0.5-5 / C1）。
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
    st.SetFullWidth(IsFullWidthMode());
    st.SetTraditional(snap.IsTraditional());
    st.SetVimApp(vimPassthrough);
    st.special = (snap.inputMode >= 1 && snap.inputMode <= 3)
                     ? snap.inputMode
                     : kSpecialModeNone;
    st.semicolonActive = snap.semicolonActive;
    st.inCompose = snap.inCompose;
    st.pageLen = static_cast<uint8_t>((std::min)(snap.CandidateCount(), 10));
    st.afterDigit = g_lastCommitEndsWithDigit;

    uint8_t stateBuf[kEditStateMaxBytes];
    const size_t stateLen = EncodeEditStatePostcard(st, stateBuf, sizeof(stateBuf));
    if (stateLen == 0) {
        return false;
    }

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
    cfg.pairPunct = IsPairPunctEnabled();

    const uint8_t verdict = rt::ClassifySync(
        cfg, stateBuf, stateLen, code,
        static_cast<uint16_t>(mods & 0xFFFFu),
        static_cast<uint8_t>(caps & 0xFFu));
    return verdict != kKeyVerdictPass;
}
#endif // !TAISHEN_THIN_DLL

#ifndef TAISHEN_THIN_DLL
bool HandleKeyDown(int vk, LPARAM /*lparam*/, KeyEventResult& out, int rawVk) {
    const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool keypad = IsKeypadKey(rawVk);
    const bool shiftDown =
        ((GetKeyState(VK_SHIFT) & 0x8000) != 0) || KeypadShiftEquivalent(rawVk);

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
        SetFullWidthMode(!IsFullWidthMode());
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

    // 中文模式：标点键全角化
    if (!snap.IsAscii() && !snap.IsAsciiPunct()) {
        const bool shift = shiftDown;
        const bool hadDigitBefore = g_lastCommitEndsWithDigit;
        const bool hasActiveInput = snap.inCompose ||
                                    (snap.CandidateCount() > 0) ||
                                    !snap.pinyin.empty();
        if (vk == VK_OEM_7) {
            g_lastCommitEndsWithDigit = false;
            if (snap.inCompose) {
                if (!snap.composePrefix.empty()) {
                    out.committed = Utf8ToWide(snap.composePrefix);
                }
                rt::Reset();
            } else if (snap.CandidateCount() > 0) {
                const auto sel = rt::SelectCandidate(0);
                if (sel.hasCommitted && !sel.committedText.empty()) {
                    out.committed = Utf8ToWide(sel.committedText);
                }
            } else if (!snap.pinyin.empty()) {
                rt::Reset();
            }
            out.punct_quote = shift ? 2 : 1;
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
        const wchar_t* punct = MapFullWidthPunct(vk, shift);
        if (punct != nullptr) {
            const char* digitHalfPunct = DigitFollowHalfWidthPunct(vk, shift);
            if (!hasActiveInput && hadDigitBefore && digitHalfPunct != nullptr) {
                g_lastCommitEndsWithDigit = false;
                out.committed = Utf8ToWide(digitHalfPunct);
                out.eaten = true;
                out.state_changed = true;
                return true;
            }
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
            if (digitHalfPunct != nullptr && !commit.empty() &&
                commit.back() >= L'0' && commit.back() <= L'9') {
                commit += Utf8ToWide(digitHalfPunct);
                g_lastCommitEndsWithDigit = false;
                out.committed = commit;
                out.eaten = true;
                out.state_changed = true;
                return true;
            }
            g_lastCommitEndsWithDigit = false;
            if (IsPairPunctEnabled()) {
                const wchar_t close = PairCloseFor(punct[0]);
                if (close != 0) {
                    commit += punct;
                    commit += close;
                    out.caret_offset = 1;
                } else {
                    commit += punct;
                }
            } else {
                commit += punct;
            }
            out.committed = commit;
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
        const bool capsLock = (GetKeyState(VK_CAPITAL) & 0x0001) != 0;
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
            g_lastCommitEndsWithDigit = false;
            out.committed = commit;
            out.eaten = true;
            out.state_changed = true;
            out.multirow_collapse = true;
            return true;
        }
        g_lastCommitEndsWithDigit = false;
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
