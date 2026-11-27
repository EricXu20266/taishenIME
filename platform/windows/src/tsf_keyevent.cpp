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
#include "engine_bridge.h"
#include "engine_text.h"
#endif
#include "app_state.h"

#include <utility> // std::move

namespace taishen {

/// P1-2 / S2.3 数字分隔符状态：最近输入/提交以数字结尾 → , . : 直通半角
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
    if (!shift && vk == VK_OEM_PERIOD) {
        return ".";
    }
    if (!shift && vk == VK_OEM_COMMA) {
        return ",";
    }
    // S2.3：支持数字后半角冒号（如 14:30）
    if (shift && vk == VK_OEM_1) {
        return ":";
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

/// 无副作用的按键预测试前段（纯本地快捷键/Shift/vim，不依赖引擎态）：
/// 返回 1=吞键, 0=透传, -1=需继续结合引擎态判定。
static int EvalPreEngineEat(int vk, bool vimPassthrough)
{
    if (vimPassthrough && IsVimModeKey(vk)) {
        return 0;
    }
    if (vk == VK_SHIFT || vk == VK_LSHIFT || vk == VK_RSHIFT) {
        return 1;
    }
    if (vk == VK_SPACE && (GetKeyState(VK_CONTROL) & 0x8000) &&
        g_keyBindings.toggleAsciiCtrlSpace) {
        return 1;
    }
    if (vk == VK_SPACE && (GetKeyState(VK_SHIFT) & 0x8000) &&
        g_keyBindings.toggleFullwidth == 1) {
        return 1;
    }
    if (vk == VK_OEM_PERIOD && (GetKeyState(VK_CONTROL) & 0x8000) &&
        g_keyBindings.togglePunct == 1) {
        return 1;
    }
    if (g_keyBindings.toggleTraditionalKey != 0 &&
        vk == g_keyBindings.toggleTraditionalKey &&
        (GetKeyState(VK_CONTROL) & 0x8000) &&
        (GetKeyState(VK_SHIFT) & 0x8000)) {
        return 1;
    }
    if (vk >= '1' && vk <= '9' && (GetKeyState(VK_CONTROL) & 0x8000) &&
        (GetKeyState(VK_SHIFT) & 0x8000)) {
        return 1;
    }
    return -1;
}

/// 按键吞吐决策的引擎态只读快照（本地 FFI 与远程镜像共用同一套判定规则）。
struct KeyEvalSnapshot {
    int inputMode = 0;
    bool semicolonActive = false;
    bool asciiMode = false;
    bool asciiPunct = false;
    bool hasPinyin = false;
    bool inCompose = false;
    int candidateCount = 0;
};

static bool EvalEngineKeyEat(int vk, int rawVk, const KeyEvalSnapshot& s)
{
    const bool keypad = IsKeypadKey(rawVk);
    const bool keypadShift = KeypadShiftEquivalent(rawVk);
    const bool shiftDown = ((GetKeyState(VK_SHIFT) & 0x8000) != 0);

    // P1-4 特殊模式吞键：计算器/数字大写/Unicode 模式激活时
    if (s.inputMode == 1 || s.inputMode == 2 || s.inputMode == 3) {
        if (vk >= '0' && vk <= '9') {
            return true;
        }
        if (s.inputMode == 2 && vk == VK_OEM_PERIOD && !shiftDown) {
            return true;
        }
        if (s.inputMode == 1) {
            if (vk == VK_OEM_PLUS || vk == VK_OEM_MINUS ||
                vk == VK_OEM_2 || vk == VK_OEM_PERIOD ||
                vk == VK_OEM_7 || vk == VK_OEM_8 || vk == VK_OEM_5 ||
                (vk == '6' && shiftDown) || (vk == '8' && shiftDown) ||
                vk == VK_NUMPAD0 || vk == VK_NUMPAD1 || vk == VK_NUMPAD2 ||
                vk == VK_NUMPAD3 || vk == VK_NUMPAD4 || vk == VK_NUMPAD5 ||
                vk == VK_NUMPAD6 || vk == VK_NUMPAD7 || vk == VK_NUMPAD8 ||
                vk == VK_NUMPAD9 || vk == VK_DECIMAL || vk == VK_ADD ||
                vk == VK_SUBTRACT || vk == VK_MULTIPLY || vk == VK_DIVIDE) {
                return true;
            }
        }
    }

    // 逗号/句号翻页
    if ((vk == VK_OEM_COMMA || vk == VK_OEM_PERIOD) && !keypad &&
        !shiftDown && g_keyBindings.pageCommaPeriod && s.candidateCount > 0) {
        return true;
    }

    // 双拼分号编码键
    if (vk == VK_OEM_1 && !keypadShift && !shiftDown && s.semicolonActive) {
        return true;
    }

    // 全拼显式隔音符 '（xi'an / fan'gan）：中文全拼输入非空时吞键（中/英文标点态均支持）
    if (vk == VK_OEM_7 && !keypadShift && !shiftDown && !s.asciiMode &&
        !s.inCompose && s.inputMode == 0 && s.hasPinyin) {
        const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
        const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
        if (!ctrlDown && !altDown) {
            return true;
        }
    }

    // 中文模式标点全角化（含数字后 , . : 半角直通——在 KeyDown 提交阶段原子消费尾随数字状态）
    if (!s.asciiMode && !s.asciiPunct) {
        const bool shift = shiftDown || keypadShift;
        if (MapFullWidthPunct(vk, shift) != nullptr || vk == VK_OEM_7) {
            return true;
        }
    }

    // 英文模式：字母透传
    if (s.asciiMode) {
        if (vk >= 'A' && vk <= 'Z') {
            return false;
        }
    }

    // 字母键：Ctrl/Alt 放行，其余吞键
    if (vk >= 'A' && vk <= 'Z') {
        const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
        const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
        if (ctrlDown || altDown) {
            return false;
        }
        return true;
    }

    if (vk == VK_BACK) {
        return s.hasPinyin;
    }
    if (vk == VK_RETURN) {
        return s.hasPinyin;
    }
    if (vk == VK_TAB && s.hasPinyin) {
        return true;
    }
    // S2.1：有拼音且非 Alt 时，接管 ←/→（逐字）与 Home/End（首尾）移动光标
    if ((vk == VK_LEFT || vk == VK_RIGHT || vk == VK_HOME || vk == VK_END) &&
        s.hasPinyin && !(GetKeyState(VK_MENU) & 0x8000)) {
        return true;
    }
    if (vk == VK_DELETE && (GetKeyState(VK_CONTROL) & 0x8000) && s.candidateCount > 0) {
        return true;
    }
    if (vk == VK_SPACE) {
        return s.candidateCount > 0;
    }
    if (vk >= '0' && vk <= '9' && (s.inCompose || s.hasPinyin)) {
        return true;
    }
    if (!keypad && vk >= '1' && vk <= '9') {
        return s.candidateCount > (vk - '1');
    }
    if (vk == VK_PRIOR || vk == VK_NEXT) {
        return s.candidateCount > 0;
    }
    if (vk == VK_DOWN || vk == VK_UP) {
        return s.candidateCount > 0;
    }
    if (vk == VK_ESCAPE) {
        return false;
    }
    if ((vk == VK_OEM_PLUS || vk == VK_OEM_MINUS) &&
        (keypad ? g_keyBindings.pageNumpad : g_keyBindings.pageMinusEqual)) {
        return s.candidateCount > 0;
    }
    if ((vk == VK_OEM_4 || vk == VK_OEM_6) && g_keyBindings.pageBrackets) {
        return s.candidateCount > 0;
    }
    return false;
}

#ifndef TAISHEN_THIN_DLL
/// 无副作用的按键预测试——只判断键位是否由输入法处理。
/// 注意：绝不调用引擎的修改性 FFI（process_key/backspace/select_candidate）。
/// TSF 中 OnTestKeyDown 会先于 OnKeyDown 调用，有副作用的处理只允许在 OnKeyDown。
bool ShouldEatKey(int vk, bool vimPassthrough, int rawVk) {
    const int pre = EvalPreEngineEat(vk, vimPassthrough);
    if (pre >= 0) {
        return pre != 0;
    }
    KeyEvalSnapshot snap;
    snap.inputMode = engine_input_mode();
    snap.semicolonActive = (engine_semicolon_key_active() == 1);
    snap.asciiMode = (engine_get_ascii_mode() == 1);
    snap.asciiPunct = (engine_get_ascii_punct() == 1);
    snap.hasPinyin = (engine_get_pinyin_str(nullptr, 0) > 1);
    snap.inCompose = (engine_in_compose() == 1);
    snap.candidateCount = engine_get_candidate_count();
    return EvalEngineKeyEat(vk, rawVk, snap);
}
#endif // !TAISHEN_THIN_DLL

bool ShouldEatKeyRemote(int vk, bool vimPassthrough, int rawVk,
                        const RemoteEngineMirror& mirror,
                        bool serverHardBackoff,
                        bool protocolIncompatible)
{
    // 协议版本不兼容：即使本地镜像有残留拼音或处于组词态，也一律不吞键
    if (protocolIncompatible) {
        return false;
    }
    const int pre = EvalPreEngineEat(vk, vimPassthrough);
    if (pre >= 0) {
        return pre != 0;
    }
    // server 熔断/超时退避期间且无未完成拼音：直接放行全部输入键，绝不卡住或吞键
    if (serverHardBackoff && mirror.rawPinyin.empty() && !mirror.inCompose) {
        return false;
    }
    KeyEvalSnapshot snap;
    snap.inputMode = mirror.inputMode;
    snap.semicolonActive = mirror.semicolonKeyActive;
    snap.asciiMode = mirror.asciiMode;
    snap.asciiPunct = mirror.asciiPunct;
    snap.hasPinyin = !mirror.rawPinyin.empty();
    snap.inCompose = mirror.inCompose;
    snap.candidateCount = static_cast<int>(mirror.candidates.size());
    return EvalEngineKeyEat(vk, rawVk, snap);
}

#ifndef TAISHEN_THIN_DLL
bool HandleKeyDown(int vk, LPARAM /*lparam*/, KeyEventResult& out, int rawVk) {
    const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    // 小键盘语义（0.1.52 修复）：+ / * 在主键盘上需要 Shift 才产出同一字符，
    // 归一化成 OEM_PLUS / '8' 后必须补回该语义——否则小键盘 + 输出 '='。
    // 小键盘符号键另外不参与候选选择与 +/- 翻页（见下方 !keypad 判定）。
    const bool keypad = IsKeypadKey(rawVk);
    const bool shiftDown =
        ((GetKeyState(VK_SHIFT) & 0x8000) != 0) || KeypadShiftEquivalent(rawVk);

    // Ctrl+Space：切换中英文模式（0.1.49：可在设置页「按键」关闭）
    if (vk == VK_SPACE && ctrlDown && g_keyBindings.toggleAsciiCtrlSpace) {
        const int cur = engine_get_ascii_mode();
        taishen::AppStateSetAscii(cur ? false : true);
        out.eaten = true;
        out.state_changed = true; // 触发候选窗口刷新（模式变化）
        return true;
    }

    // Shift+Space：全/半角切换（0.1.49）
    if (vk == VK_SPACE && shiftDown && !ctrlDown &&
        g_keyBindings.toggleFullwidth == 1) {
        SetFullWidthMode(!IsFullWidthMode());
        out.eaten = true;
        return true;
    }

    // Ctrl+.：中英标点切换（0.1.49，替代旧 Ctrl+Shift+3）
    if (vk == VK_OEM_PERIOD && ctrlDown && !shiftDown &&
        g_keyBindings.togglePunct == 1) {
        const int cur = engine_get_ascii_punct();
        engine_set_ascii_punct(cur ? 0 : 1);
        out.eaten = true;
        out.state_changed = true;
        return true;
    }

    // Ctrl+Shift+<字母>：简繁切换（0.1.49，字母可配）
    if (g_keyBindings.toggleTraditionalKey != 0 &&
        vk == g_keyBindings.toggleTraditionalKey && ctrlDown && shiftDown) {
        const int cur = engine_get_traditional();
        engine_set_traditional(cur ? 0 : 1);
        out.eaten = true;
        out.state_changed = true;
        return true;
    }

    // P1-4 特殊输入模式（计算器 c / 数字大写 R / Unicode U）：
    // 数字与运算符进引擎累积（平台层透传会截断模式输入，计算器此前从未接通）
    {
        const int mode = engine_input_mode();
        if (mode == 1 || mode == 2 || mode == 3) {
            const bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
            // 小键盘符号优先（0.1.52）：按原始键码直取字符。归一化把
            // VK_MULTIPLY 变成 '8'，若落到数字分支计算器会得到 "8" 而不是 "*"。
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
                    const int count = engine_process_key(kp);
                    out.eaten = true;
                    out.state_changed = true;
                    out.candidate_count = count;
                    return true;
                }
            }
            // 数字 0-9（calc 模式 Shift 出 * ( )）
            if (vk >= '0' && vk <= '9') {
                char ch = static_cast<char>(vk);
                if (shift && vk == '8') { ch = '*'; }
                else if (shift && vk == '9') { ch = '('; }
                else if (shift && vk == '0') { ch = ')'; }
                else if (shift) { return false; } // !@# 等不进引擎
                const int count = engine_process_key(ch);
                out.eaten = true;
                out.state_changed = true;
                out.candidate_count = count;
                return true;
            }
            // 运算符与小数点（calc/number 模式）
            if (mode == 1 || mode == 2) {
                char ch = 0;
                if (vk == VK_OEM_PERIOD && !shift) { ch = '.'; }
                else if (vk == VK_OEM_PLUS && !shift) { ch = '+'; }
                else if (vk == VK_OEM_MINUS && !shift) { ch = '-'; }
                else if (vk == VK_OEM_2 && !shift) { ch = '/'; }
                else if (vk == VK_OEM_5 && !shift) { ch = '%'; }
                else if (vk == '6' && shift) { ch = '^'; }
                if (ch != 0) {
                    const int count = engine_process_key(ch);
                    out.eaten = true;
                    out.state_changed = true;
                    out.candidate_count = count;
                    return true;
                }
            }
        }
    }

    // 翻页键（0.1.13 / 0.1.52 可配置）：PgUp/PgDn 固定生效；主键盘 +/−、小键盘 +/−、
    // 逗号/句号由设置页勾选。必须放在中文标点映射之前——否则先被当成标点上屏。
    {
        const bool plusMinus =
            (vk == VK_OEM_PLUS || vk == VK_OEM_MINUS) &&
            (keypad ? g_keyBindings.pageNumpad : g_keyBindings.pageMinusEqual);
        const bool commaPeriod =
            (vk == VK_OEM_COMMA || vk == VK_OEM_PERIOD) && !keypad &&
            !shiftDown && g_keyBindings.pageCommaPeriod;
        if ((vk == VK_PRIOR || vk == VK_NEXT || plusMinus || commaPeriod) &&
            engine_get_candidate_count() > 0) {
            const bool forward =
                (vk == VK_NEXT || vk == VK_OEM_PLUS || vk == VK_OEM_PERIOD);
            const int count = engine_page(forward ? 1 : -1);
            if (count > 0) {
                out.eaten = true;
                out.state_changed = true;
                out.candidate_count = count;
                return true;
            }
            // 无更多页：继续往下（主键盘 +/− / , . 出标点，小键盘透传）
        }
    }

    // 以词定字（0.2.24）：[ 取当前候选首字，] 取末字。
    // 必须放在中文标点映射之前——否则默认中文标点模式下会被 MapFullWidthPunct 提前截胡为【/】。
    if ((vk == VK_OEM_4 || vk == VK_OEM_6) && !shiftDown &&
        g_keyBindings.pageBrackets && engine_get_candidate_count() > 0) {
        const bool first = (vk == VK_OEM_4); // [ = 首字
        std::string selected;
        if (ReadEngineTakenChar(first, selected)) {
            out.committed = Utf8ToWide(selected);
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
    }

    // 双拼 ing 键（微软/搜狗把 ing 放在分号上）：判据与 ShouldEatKey 同源，
    // 由引擎的 semicolon_key_active 统一给出，避免「吞了但引擎不收 → 按键丢失」。
    if (vk == VK_OEM_1 && (GetKeyState(VK_SHIFT) & 0x8000) == 0 &&
        engine_semicolon_key_active() == 1) {
        const int count = engine_process_key(';');
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = count;
        return true;
    }
    // 全拼显式隔音符 '（xi'an / fan'gan）：普通中文全拼输入非空时直入引擎
    if (vk == VK_OEM_7 && !shiftDown &&
        (GetKeyState(VK_CONTROL) & 0x8000) == 0 &&
        (GetKeyState(VK_MENU) & 0x8000) == 0 &&
        engine_get_ascii_mode() == 0 && engine_get_shuangpin() == 0 &&
        engine_in_compose() == 0 && engine_input_mode() == 0 &&
        engine_get_pinyin_str(nullptr, 0) > 1) {
        const int count = engine_process_key('\'');
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = count;
        return true;
    }
    // 中文模式：标点键全角化（V0.3.x：无论有无候选都处理。
    // 有候选时先上屏默认候选再打标点——微软拼音行为，如 zhong + ，→ "中，"）
    // 放置于引擎逻辑之前——有候选时（翻页/选词/以词定字）不进入此分支
    // P0-2：ascii_punct=1 时标点透传英文（中英标点独立开关）
    if (engine_get_ascii_mode() == 0 && engine_get_ascii_punct() == 0) {
        // 复用顶部 shiftDown（已含小键盘 +/* 的 Shift 等价语义）
        const bool shift = shiftDown;
        const bool hadDigitBefore = g_lastCommitEndsWithDigit;
        const bool hasActiveInput = (engine_in_compose() == 1) ||
                                    (engine_get_candidate_count() > 0) ||
                                    (engine_get_pinyin_str(nullptr, 0) > 1);
        // 配对引号（0.2.28）：' 单引号（‘’）/" 双引号（“”），开闭交替
        if (vk == VK_OEM_7) {
            g_lastCommitEndsWithDigit = false;
            // 组词态（B-22 修复）：不消费候选——按引号是想结束当前词，
            // 不是要选掉第 0 个候选。提交已选前缀后结束组词，剩余拼音丢弃。
            if (engine_in_compose() == 1) {
                std::string prefix;
                ReadEngineComposePrefix(prefix);
                if (!prefix.empty()) {
                    out.committed = Utf8ToWide(prefix);
                }
                engine_reset();
            } else if (engine_get_candidate_count() > 0) {
                std::string selected;
                if (ReadEngineSelectedCandidate(0, selected)) {
                    out.committed = Utf8ToWide(selected);
                }
            } else if (engine_get_pinyin_str(nullptr, 0) > 1) {
                engine_reset();
            }
            out.punct_quote = shift ? 2 : 1;
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
        // 单值标点：有候选 → 先上屏默认候选，再接标点；数字紧跟后接半角 , . :
        const wchar_t* punct = MapFullWidthPunct(vk, shift);
        if (punct != nullptr) {
            const char* digitHalfPunct = DigitFollowHalfWidthPunct(vk, shift);
            if (!hasActiveInput && hadDigitBefore && digitHalfPunct != nullptr) {
                // 只跟随一个标点：原子提交半角符号并清除状态，随后连续标点恢复全角
                g_lastCommitEndsWithDigit = false;
                out.committed = Utf8ToWide(digitHalfPunct);
                out.eaten = true;
                out.state_changed = true;
                return true;
            }
            std::wstring commit;
            // 组词态（B-22 修复）：不消费候选，提交已选前缀 + 本标点并结束组词。
            // 原实现会先选掉第 0 个候选，平台层再按「组词中间态」吞掉标点，
            // 结果用户按逗号时标点消失、候选被莫名选中。
            if (engine_in_compose() == 1) {
                std::string prefix;
                ReadEngineComposePrefix(prefix);
                commit += Utf8ToWide(prefix);
                engine_reset();
            } else if (engine_get_candidate_count() > 0) {
                std::string selected;
                if (ReadEngineSelectedCandidate(0, selected)) {
                    commit += Utf8ToWide(selected);
                }
            } else if (engine_get_pinyin_str(nullptr, 0) > 1) {
                engine_reset(); // 丢弃未完成拼音（与 Enter 行为一致）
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
            // V0.4.x 配对符号成对上屏：开符号补闭符号 + 光标居中偏移。
            // caret_offset 是从提交末尾向左移动的 UTF-16 单元数，不能传入
            // 候选文本开头到光标的绝对偏移。
            if (IsPairPunctEnabled()) {
                const wchar_t close = PairCloseFor(punct[0]);
                if (close != 0) {
                    commit += punct;
                    commit += close;
                    // caret_offset is the number of UTF-16 characters to move
                    // left from the end of the committed pair, not an absolute
                    // offset from the beginning of the committed text.
                    out.caret_offset = 1; // all configured pair symbols are one UTF-16 code unit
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

    // 英文字母：A-Z（0x41-0x5A）
    if (vk >= 'A' && vk <= 'Z') {
        const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
        const bool altDown = (GetKeyState(VK_MENU) & 0x8000) != 0;
        const bool shiftDown = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
        // Ctrl/Alt 组合键：透传应用（Ctrl+C 复制 / Ctrl+V 粘贴 / Ctrl+R 刷新，问题 2）
        if (ctrlDown || altDown) {
            return false;
        }
        // 英文模式：字母透传给应用（0.1.15）
        // 修复：之前走 committed 提交，但无组合时 CommitComposition 不写文本
        // → 字母被吞但不上屏。透传是输入法英文模式的业界标准做法。
        if (engine_get_ascii_mode() == 1) {
            return false;
        }
        // V0.5.10 CapsLock（Eric）：中文模式下 CapsLock 开启 → 字母直接上屏
        // （微软拼音行为：CapsLock 时输入法退让，不累积拼音）。
        // 有候选 → 先上屏默认候选（xin + CapsLock+A → "心A"）；有拼音无候选 → 丢弃。
        // CapsLock 开 + Shift 按下 = 输出小写（Windows 标准反相）。
        const bool capsLock = (GetKeyState(VK_CAPITAL) & 0x0001) != 0;
        if (capsLock) {
            std::wstring commit;
            // 组词态（B-22 修复）：提交已选前缀 + 大写字母并结束组词，不消费候选。
            if (engine_in_compose() == 1) {
                std::string prefix;
                ReadEngineComposePrefix(prefix);
                commit += Utf8ToWide(prefix);
                engine_reset();
            } else {
                const int count = engine_get_candidate_count();
                if (count > 0) {
                    std::string selected;
                    if (ReadEngineSelectedCandidate(0, selected)) {
                        commit += Utf8ToWide(selected);
                    }
                } else if (engine_get_pinyin_str(nullptr, 0) > 1) {
                    engine_reset(); // 丢弃未完成拼音
                }
            }
            commit += static_cast<wchar_t>(shiftDown ? (vk + ('a' - 'A')) : vk);
            out.committed = commit;
            out.eaten = true;
            out.state_changed = true;
            out.multirow_collapse = true; // 提交大写 → 复位多行
            return true;
        }
        // 中文模式 + Shift：输出大写字母（问题 10，微软拼音行为）。
        // 有候选 → 先上屏默认候选（zhong + Shift+Z → "中Z"）；无候选但有拼音 → 丢弃。
        if (shiftDown) {
            std::wstring commit;
            // 组词态（B-22 修复）：提交已选前缀 + 大写字母并结束组词，不消费候选。
            if (engine_in_compose() == 1) {
                std::string prefix;
                ReadEngineComposePrefix(prefix);
                commit += Utf8ToWide(prefix);
                engine_reset();
            } else {
                const int count = engine_get_candidate_count();
                if (count > 0) {
                    std::string selected;
                    if (ReadEngineSelectedCandidate(0, selected)) {
                        commit += Utf8ToWide(selected);
                    }
                } else if (engine_get_pinyin_str(nullptr, 0) > 1) {
                    engine_reset(); // 丢弃未完成拼音
                }
            }
            commit += static_cast<wchar_t>(vk); // 大写字母（vk 即大写）
            g_lastCommitEndsWithDigit = false;
            out.committed = commit;
            out.eaten = true;
            out.state_changed = true;
            out.multirow_collapse = true; // 提交大写 → 复位多行
            return true;
        }
        // 中文模式：累积拼音
        g_lastCommitEndsWithDigit = false;
        const char ch = static_cast<char>(vk + ('a' - 'A')); // 转小写
        const int count = engine_process_key(static_cast<int>(ch));
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = count;
        out.multirow_collapse = true; // 新拼音 → 复位多行（问题：输入新词仍维持多列）
        return true;
    }

    // P2-1 Ctrl+BackSpace：删除一个音节（对标 rime back_syllable）
    if (vk == VK_BACK && (GetKeyState(VK_CONTROL) & 0x8000)) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            const int count = engine_backspace_syllable();
            out.eaten = true;
            out.state_changed = true;
            out.candidate_count = count;
            out.multirow_collapse = true; // 拼音变化 → 复位多行
            return true;
        }
        return false;
    }

    // P2-1 Tab/Shift+Tab：移动光标到相邻音节边界（对标 rime Tab/Shift+Tab）
    if (vk == VK_TAB) {
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            const bool shiftDown = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
            engine_move_cursor(shiftDown ? -1 : 1);
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
        return false;
    }

    // S2.1 ←/→/Home/End：移动拼音光标（字符级 ±2 / Ctrl 音节级 ±1 / 首尾 ∓3）
    if (vk == VK_LEFT || vk == VK_RIGHT || vk == VK_HOME || vk == VK_END) {
        if (!(GetKeyState(VK_MENU) & 0x8000) && engine_get_pinyin_str(nullptr, 0) > 1) {
            engine_move_cursor(ipc::CursorDeltaForNavKey(static_cast<uint32_t>(vk), ctrlDown));
            out.eaten = true;
            out.state_changed = true;
            return true;
        }
        return false;
    }

    // P2-1 Ctrl+Delete：删除当前页首个候选（从用户词库移除，对标 rime delete_candidate）
    if (vk == VK_DELETE && (GetKeyState(VK_CONTROL) & 0x8000)) {
        if (engine_get_candidate_count() > 0) {
            const int count = engine_delete_candidate(0);
            out.eaten = true;
            out.state_changed = true;
            out.candidate_count = count;
            out.multirow_collapse = true; // 候选列表变化 → 复位多行
            return true;
        }
        return false;
    }

    // 退格：删除拼音串最后一个字符（无拼音时透传，让应用正常删除文字）
    if (vk == VK_BACK) {
        // 无拼音时不吞键——交给应用处理删除
        // 注意：engine_get_pinyin_str 返回 len+1（空串=1），无拼音是 <=1
        if (engine_get_pinyin_str(nullptr, 0) <= 1) {
            return false;
        }
        const int count = engine_backspace();
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = count;
        out.multirow_collapse = true; // 拼音变化 → 复位多行
        return true;
    }

    // 空格：选第 0 个候选（默认候选）
    if (vk == VK_SPACE) {
        const int count = engine_get_candidate_count();
        if (count > 0) {
            std::string selected;
            const bool selectedOk = ReadEngineSelectedCandidate(0, selected);
            // V0.5 组词模式：中间音节选字无文本提交（selectedOk=false），但必须吞键并
            // 刷新候选（候选切到下一音节单字）——否则空格透传给应用、
            // 候选窗永远停留在第一个音节的候选（对齐数字键处理）。
            if (selectedOk || engine_in_compose() == 1) {
                out.committed = Utf8ToWide(selected);
                out.eaten = true;
                out.state_changed = true;
                return true;
            }
        }
        // 无候选时透传空格给应用
        return false;
    }

    // v 前缀数字别名（0.2.32，对标 QQ v1-v9）：v 前缀（拼音串恰为 v）时数字键
    // 送进引擎 → v1/v2... 触发数字分类符号查询，而非选择热门符号候选。
    // 符号分类候选出现后（v1/vbd 模式）数字键恢复正常选词。
    if (!keypad && vk >= '1' && vk <= '9' && engine_is_symbol_prefix() == 1) {
        const int count = engine_process_key(vk);
        out.eaten = true;
        out.state_changed = true;
        out.candidate_count = count;
        return true;
    }

    // 数字键 1-9：选择对应候选（索引 0-8）；小键盘数字不选词（应用直接输出数字）
    if (!keypad && vk >= '1' && vk <= '9') {
        const int index = vk - '1';
        const int count = engine_get_candidate_count();
        if (count > index) {
            std::string selected;
            const bool selectedOk = ReadEngineSelectedCandidate(index, selected);
            // V0.5 组词模式：中间音节选字无文本提交（selectedOk=false），但必须吞键并
            // 刷新候选（候选切到下一音节单字）——否则数字键透传给应用。
            if (selectedOk || engine_in_compose() == 1) {
                out.committed = Utf8ToWide(selected);
                out.eaten = true;
                out.state_changed = true;
                return true;
            }
        }
        // 输入进行中（拼音/组词）但该序号没有候选：必须吞键，不能透传。
        // 透传后宿主把数字直接写进组合串，且与 ShouldEatKey 的吞键判定保持同源。
        if (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1) {
            out.eaten = true;
            return true;
        }
        return false;
    }

    // 输入进行中按 0 或小键盘数字：不参与选词（产品设计），但必须吞键——
    // 透传就会落进宿主正文。小键盘数字经 NormalizeKeypad 归一为 '0'-'9'，
    // 上面的选词分支带 !keypad 会跳过，这里兜住（审计 a75b2c7 发现）。
    if (vk >= '0' && vk <= '9' &&
        (engine_in_compose() == 1 || engine_get_pinyin_str(nullptr, 0) > 1)) {
        out.eaten = true;
        return true;
    }

    // 翻页键已在上方（标点映射之前）统一处理，见「翻页键（0.1.13 / 0.1.52）」块

    // 多行展开/收起（0.2.14）：↓ 展开 / ↑ 收起（候选存在时）
    if (vk == VK_DOWN || vk == VK_UP) {
        if (engine_get_candidate_count() > 0) {
            out.eaten = true;
            out.state_changed = true;
            // ↓ 展开多行，↑ 收起（请求由平台层应用）
            out.multirow_requested = (vk == VK_DOWN);
            out.multirow_collapse = (vk == VK_UP);
            return true;
        }
        return false;
    }

    // 以词定字（[ / ]）已在上方中文标点映射之前统一处理

    // 回车（V0.4.3 修正语义）：
    // 中文模式下有拼音串 → 不选词，拼音串作为英文提交上屏，关闭候选窗。
    // 无拼音 → 透传回车给应用。吞回车（不额外发送/换行）。
    if (vk == VK_RETURN) {
        // 组词态（B-22 修复，IMM32 通道依赖这里）：提交已选前缀、丢弃剩余拼音。
        // TSF 在 OnKeyDown 有同语义的前置分支；IMM32 直接走 HandleKeyDown，
        // 原实现会把 pinyin_buf 全量当英文输出（选完「你」回车 → nihao）。
        if (engine_in_compose() == 1) {
            std::string prefix;
            ReadEngineComposePrefix(prefix);
            if (!prefix.empty()) {
                engine_reset();
                out.state_changed = true;
                out.eaten = true;
                out.committed = Utf8ToWide(prefix);
                return true;
            }
        }
        if (engine_get_pinyin_str(nullptr, 0) > 1) {
            std::string pinyin;
            ReadEnginePinyin(pinyin);
            engine_reset();
            out.state_changed = true;
            out.eaten = true;  // 吞回车
            if (!pinyin.empty()) {
                out.committed = Utf8ToWide(pinyin);
            }
            return true;
        }
        return false;  // 无拼音：透传回车给应用
    }

    // 其他键：透传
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
