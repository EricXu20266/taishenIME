#pragma once

/// 泰深输入法 — 候选标签 / 注释拆分 helper。
/// F3：从 candidate_window.cpp 抽出（该文件受 1200 行红线约束），仅 candidate_window.cpp
/// 使用；header-only inline 避免新增编译单元改动 6 处 CMake 目标。

#include <cstddef>
#include <string>

namespace taishen {

/// P0-1：按 label_format 生成候选标签文本（%d / %s 替换为序号数字）。
/// 如 "%d." → "1."；无占位符时若为连续序号字符（如 ①②③…）按索引取第 index 个。
inline std::wstring FormatLabel(const std::wstring& fmt, int index)
{
    if (fmt.find(L"%d") != std::wstring::npos ||
        fmt.find(L"%s") != std::wstring::npos) {
        // S4-1b：第 10 槽位输出 "0"（数字键 0），与 core / macOS 统一；0..8 → "1".."9"
        const std::wstring num = index == 9 ? L"0" : std::to_wstring(index + 1);
        const wchar_t token = fmt.find(L"%d") != std::wstring::npos ? L'd' : L's';
        std::wstring out = fmt;
        const std::wstring pat = std::wstring(L"%") + token;
        size_t pos = 0;
        while ((pos = out.find(pat, pos)) != std::wstring::npos) {
            out.replace(pos, 2, num);
            pos += num.size();
        }
        return out;
    }
    // 无占位符：若为连续序号字符（如 ①②③…）则按索引取第 index 个
    if (static_cast<size_t>(index) < fmt.size()) {
        return fmt.substr(index, 1);
    }
    return fmt;
}

/// P2-5：拆分候选正文与注释（支持 `\t` 分隔，如 "参差\tcenci"）
inline void SplitCandidateComment(const std::wstring& raw,
                                  std::wstring& word,
                                  std::wstring& comment)
{
    const size_t tab = raw.find(L'\t');
    if (tab != std::wstring::npos) {
        word = raw.substr(0, tab);
        comment = raw.substr(tab + 1);
    } else {
        word = raw;
        comment.clear();
    }
}

} // namespace taishen