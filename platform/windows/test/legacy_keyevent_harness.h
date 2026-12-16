/// E1：遗留键事件测试模拟壳 — 仅供 test_ascii_mode / test_punctuation 等测试目标链接，
/// 不进生产 DLL / server。HandleKeyDown / ShouldEatKey 直接委托 Rust runtime
/// （taishen_step / ClassifySync），C++ 侧零吞键 / 标点规则。
///
/// C1 结构规则（tools/check_structure.py）禁止本文件落入 platform/windows/src/；
/// 生产 DLL 仅链接 tsf_keyevent.cpp 的纯工具函数。

#pragma once

#include <windows.h>

#include "tsf_keyevent.h"

namespace taishen {

/// 仅测试目标的按键预测试包装：直接经由 `rt::ClassifySync` 求值。
bool ShouldEatKey(int vk, bool vimPassthrough = false, int rawVk = 0);

/// 仅测试目标的标点状态辅助（对应 `EditState.punct` 与 `ClassifyConfig.pair_punct`）
void ResetTestPunctState();
void SetTestPairPunct(bool enabled);
void SetTestAfterDigit(bool afterDigit);
bool GetTestAfterDigit();

/// 仅测试目标的按键处理包装（标点与吞键均委托 Rust `classify_ref` / `runtime`）。
bool HandleKeyDown(int vk, LPARAM lparam, KeyEventResult& out, int rawVk = 0);

/// 透传键经放行后更新宿主 `EditStateCache.afterDigit`（纯修饰/系统键保持原值不变）。
void UpdateAfterDigitOnPassthrough(bool& afterDigit,
                                   int effVk,
                                   int rawVk,
                                   bool shiftDown,
                                   bool ctrlDown,
                                   bool altDown);

} // namespace taishen