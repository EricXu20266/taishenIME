#pragma once

/// 0.1.68：把配置应用到当前进程的引擎单例 + 配置变更通知。
/// TSF 的 CTextService::ApplyConfig 与设置页保存后共用——
/// 设置页保存不再只写文件等 2s 热加载，而是立即生效、工具栏随即同步。
///
/// 变更通知走函数指针回调而不是直接调 CBannerWindow：test_settings_dialog
/// 这个测试目标不链接 banner_window.cpp，直接引用会链接失败。

#include "config_reader.h"
#include "runtime_bridge.h"

namespace taishen {

using ConfigChangedHook = void (*)();

/// 回调槽（函数内静态，C++11 起跨 TU 唯一，不依赖 C++17 inline 变量）
inline ConfigChangedHook& ConfigChangedHookRef()
{
    static ConfigChangedHook hook = nullptr;
    return hook;
}

/// 由 TSF 模块注册为「刷新工具栏」；未注册时为空操作（如独立设置测试程序）
inline void SetConfigChangedHook(ConfigChangedHook hook)
{
    ConfigChangedHookRef() = hook;
}

inline void NotifyConfigChanged()
{
    const ConfigChangedHook hook = ConfigChangedHookRef();
    if (hook != nullptr) {
        hook();
    }
}

/// 只含引擎级开关（不含键位绑定 / 候选窗主题 / app_options）。
/// 这些引擎 setter 都是幂等的，重复调用无害。
inline void ApplyConfigToEngine(const ImeConfig& cfg)
{
    rt::SetOption(rt::kOptPageSize, static_cast<uint32_t>(cfg.candidate_count));
    rt::SetOption(rt::kOptSortMode, static_cast<uint32_t>(cfg.sort_mode));
    rt::SetOption(rt::kOptContextAssoc, cfg.context_assoc ? 1u : 0u);
    rt::SetOption(rt::kOptCompletion, cfg.completion_enabled ? 1u : 0u);
    rt::SetOption(rt::kOptFuzzyFlags, cfg.fuzzy_enabled ? cfg.FuzzyMask() : 0u);
    rt::SetOption(rt::kOptShuangpin, cfg.shuangpin_mode ? 1u : 0u);
    rt::SetShuangpinScheme(cfg.shuangpin_scheme.c_str());
    rt::SetOption(rt::kOptShuangpinFullPreedit, cfg.shuangpin_full_preedit ? 1u : 0u);
    rt::SetOption(rt::kOptCorrection, cfg.correction_enabled ? 1u : 0u);
    rt::SetOption(rt::kOptMixMode, cfg.mix_mode_enabled ? 1u : 0u);
    rt::SetOption(rt::kOptTraditional, cfg.traditional_enabled ? 1u : 0u);
    rt::SetOption(rt::kOptAsciiPunct, cfg.ascii_punct ? 1u : 0u);
    rt::SetOption(rt::kOptEmoji, cfg.emoji_enabled ? 1u : 0u);
}

} // namespace taishen
