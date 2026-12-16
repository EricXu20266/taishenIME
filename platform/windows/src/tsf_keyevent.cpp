/// TSF 按键纯工具单元 — 键码归一 / 全角转换 / 宽字符编解码 / 键位绑定存取。
///
/// E1：测试模拟壳（HandleKeyDown / ShouldEatKey / TestPunct 状态）已迁出至
/// platform/windows/test/legacy_keyevent_harness.{h,cpp}，仅供测试目标链接。
/// 本文件仅保留生产 DLL 链接的纯工具函数，零吞键 / 零语义路由（C1）。

#include "tsf_keyevent.h"
#include "app_state.h"

namespace taishen {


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
