/// TSF 按键处理逻辑 — 键码 → 引擎 FFI 的映射与决策
///
/// 独立于 COM 层，纯逻辑，便于单元测试。
/// 返回 true 表示吞掉该键（不再透传给应用），false 表示透传。

#pragma once

#include <windows.h>
#include <cstdint>
#include <string>
#include <vector>

#include "render_ipc.h"

namespace taishen {

/// 按键处理结果
struct KeyEventResult {
    /// 是否吞掉按键
    bool eaten = false;
    /// 是否产生了新的拼音/候选状态（供候选窗口刷新）
    bool state_changed = false;
    /// 按键后提交的文本（选词时非空，0.1.7 才真正上屏）
    std::wstring committed;
    /// 光标定位偏移（V0.4.x 配对符号成对上屏）：提交后光标应停在第 N 个
    /// 字符后（N=开符号宽度）。-1 = 不定位（光标留在文本末尾，默认）。
    int caret_offset = -1;
    /// 当前拼音串（调试/候选窗口用）
    std::string pinyin;
    /// 当前候选词数
    int candidate_count = 0;
    /// 多行展开请求（V0.2.14）：true 展开（↓）——仅请求，由平台层应用
    bool multirow_requested = false;
    /// 多行收起请求（V0.3.x）：true 收起（↑）/ 拼音变化自动复位——
    /// 与 multirow_requested 分离，修复"↑ 收不起 + 输入新词仍维持多行"
    bool multirow_collapse = false;
};

#ifndef TAISHEN_THIN_DLL
/// 仅测试目标（链接 Rust `runtime`）使用的按键预测试包装：直接经由
/// `rt::ClassifySync`（`core_engine::classify_ref`）求值，零 C++ 吞键/标点规则。
bool ShouldEatKey(int vk, bool vimPassthrough = false, int rawVk = 0);

/// 仅测试目标使用的标点状态辅助（对应 `EditState.punct` 与 `ClassifyConfig.pair_punct`）
void ResetTestPunctState();
void SetTestPairPunct(bool enabled);
void SetTestAfterDigit(bool afterDigit);
bool GetTestAfterDigit();
#endif

/// 纯 UI 展示视图缓存（S0.5-5）：与语义状态 `EditStateCache` 解耦，仅承载候选渲染、
/// TSF UIElement 协商与行内组合显示字段，绝不参与吞键判定。
struct PresentationViewCache {
    std::string preedit;
    std::string syllableDisplay;
    std::string composePrefix;
    std::vector<ipc::CandidateItem> candidates;
    int32_t page = 0;
    int32_t totalPages = 0;
    int32_t totalCandidates = 0;
    int32_t pageSize = 5;
    int32_t selectedIndex = 0;
    int32_t rawCursor = -1;
    bool isSymbolPrefix = false;

    void Clear()
    {
        preedit.clear();
        syllableDisplay.clear();
        composePrefix.clear();
        candidates.clear();
        page = 0;
        totalPages = 0;
        totalCandidates = 0;
        selectedIndex = 0;
        rawCursor = -1;
        isSymbolPrefix = false;
    }
};

/// V0.2.36 vim_mode 键判定：Esc / Ctrl+C / Ctrl+[（vim 中等价 Esc）。
/// 只读判断（读 GetKeyState），无副作用。
bool IsVimModeKey(int vk);

#ifndef TAISHEN_THIN_DLL
/// 仅测试目标使用的按键处理包装（标点与吞键均委托 Rust `classify_ref` / `runtime`）。
bool HandleKeyDown(int vk, LPARAM lparam, KeyEventResult& out, int rawVk = 0);
#endif

/// 将 UTF-8 字节串转换为宽字符串（候选窗口显示用）
std::wstring Utf8ToWide(const std::string& utf8);

/// 将宽字符串转换为 UTF-8（TSF 文本提交用）
std::string WideToUtf8(const std::wstring& wide);

/// P2-4 小键盘归一（对标 rime KP_0-9 等键绑定）：小键盘键 → 主键盘等价键。
/// KP_0-9 → '0'-'9'、KP_Decimal → '.'、KP_+ - * / → 主键盘运算符。
/// 归一后候选选择/计算器/数字大写/Unicode 模式自动支持小键盘。
int NormalizeKeypad(int vk);

/// 是否小键盘键（VK_NUMPAD0-9 / VK_MULTIPLY / VK_ADD / VK_SUBTRACT /
/// VK_DECIMAL / VK_DIVIDE / VK_SEPARATOR）。
/// 小键盘符号不应参与主键盘的候选选择与翻页语义（+/− 翻页、1-9 选词）。
bool IsKeypadKey(int rawVk);

/// 小键盘键的「Shift 等价」判定：VK_ADD(+) / VK_MULTIPLY(*) 在主键盘上
/// 需要 Shift 才产出同一字符，归一化成 OEM_PLUS / '8' 后必须补回该语义，
/// 否则小键盘 + 会被当成 '='（原 bug）、小键盘 * 会被当成数字 8。
bool KeypadShiftEquivalent(int rawVk);

/// S2-3 透传键经放行后更新宿主 `EditStateCache.afterDigit`（纯修饰/系统键保持原值不变；无全局状态）
void UpdateAfterDigitOnPassthrough(bool& afterDigit,
                                   int effVk,
                                   int rawVk,
                                   bool shiftDown,
                                   bool ctrlDown,
                                   bool altDown);

/// 键位绑定运行时状态（0.1.49）：由 tsf_module 在 ApplyConfig 时从
/// config.ini 注入，tsf_keyevent 只读不改。
struct KeyBindingState {
    bool toggleAsciiCtrlSpace = true;   // Ctrl+空格 切中英
    bool toggleAsciiShift = true;       // 单按 Shift 切中英
    int toggleFullwidth = 1;            // 0=无 1=Shift+空格 切全半角
    int togglePunct = 1;                // 0=无 1=Ctrl+. 切中英标点
    int toggleTraditionalKey = 'F';     // 0=禁用，否则 Ctrl+Shift+<字母>
    bool pageCommaPeriod = false;       // 逗号/句号 翻页
    bool pageMinusEqual = true;         // 主键盘 +/− 翻页（S2.2 默认开启）
    bool pageBrackets = false;          // 左/右方括号 翻页
    bool pageNumpad = false;            // 小键盘 +/− 翻页
};

/// 注入键位绑定（线程内全局，进程内共享）
void SetKeyBindings(const KeyBindingState& st);
const KeyBindingState& GetKeyBindings();

/// 提交文本全角化（全角模式下调用）：ASCII 字母/数字/符号 → 全角。
/// 中文与其他非 ASCII 字符原样保留。
std::wstring ToFullWidth(const std::wstring& text);

} // namespace taishen
