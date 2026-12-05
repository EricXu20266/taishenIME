/// 现代化设置窗体 — 配置读写（配置 → 控件 / 控件 → 配置 / 保存并关闭）
///
/// 从 settings_window.cpp 拆出，保持主文件不超过架构行数棘轮上限。

#include "settings_window.h"
#include "config_apply.h"
#include "debug_log.h"
#include "settings_ui_helpers.h"
#include "theme.h"
#include "ui_button.h"
#include "ui_combobox.h"
#include "ui_label.h"
#include "ui_render.h"
#include "voice_manager.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cwctype>
#include <vector>
#include <windows.h>

namespace taishen {

namespace {

// 双拼方案键（与 config_reader shuangpin_scheme 对应，仅配置读写在用）
const char* const kSchemeKeys[] = { "mspy", "flypy", "sogou", "zrm",
                                    "ziguang", "jiajia" };

/// 浮点显示：固定小数位（VAD 参数用，避免 1.8 显示成 18）
std::wstring FormatFloat(float value, int digits)
{
    wchar_t buf[32] = {};
    swprintf_s(buf, L"%.*f", digits, static_cast<double>(value));
    return std::wstring(buf);
}

/// 浮点解析：非法输入回落到 fallback（用户可能清空或键错）
float ParseFloat(const std::wstring& text, float fallback)
{
    const wchar_t* s = text.c_str();
    wchar_t* end = nullptr;
    const double v = wcstod(s, &end);
    if (end == s || !std::isfinite(v)) {
        return fallback;
    }
    return static_cast<float>(v);
}

} // namespace

// ===========================================================================
// 配置读写
// ===========================================================================
void CSettingsWindow::ApplyToUI()
{
    // 基础
    m_editCandidate->SetText(std::to_wstring(m_cfg.candidate_count));
    m_editFontFace->SetText(m_cfg.font_face);
    m_editFontSize->SetText(std::to_wstring(static_cast<int>(m_cfg.font_size)));
    m_chkVerticalCandidates->SetChecked(m_cfg.vertical_candidates);
    m_chkInline->SetChecked(m_cfg.inline_preedit);
    m_editLabelFormat->SetText(m_cfg.label_format);

    // 输入
    ApplyFuzzyGroupsToUI();
    m_chkCorrection->SetChecked(m_cfg.correction_enabled);
    m_chkMix->SetChecked(m_cfg.mix_mode_enabled);
    m_chkTraditional->SetChecked(m_cfg.traditional_enabled);
    m_chkShuangpin->SetChecked(m_cfg.shuangpin_mode);
    m_chkSpFullPreedit->SetChecked(m_cfg.shuangpin_full_preedit);
    int schemeIdx = 0;
    for (int i = 0; i < 6; ++i) {
        if (m_cfg.shuangpin_scheme == kSchemeKeys[i]) {
            schemeIdx = i;
            break;
        }
    }
    m_comboScheme->SetSelectedIndex(schemeIdx);
    m_chkPhrase->SetChecked(m_cfg.phrase_enabled);
    m_chkAsciiPunct->SetChecked(m_cfg.ascii_punct);
    m_chkPairPunct->SetChecked(m_cfg.pair_punct);
    m_chkEmoji->SetChecked(m_cfg.emoji_enabled);
    m_chkDebugLog->SetChecked(m_cfg.debug_log);
    // P0-2：候选排序模式
    m_comboSortMode->SetSelectedIndex(m_cfg.sort_mode >= 0 && m_cfg.sort_mode <= 2
                                           ? m_cfg.sort_mode
                                           : 0);
    // P1-1：上下文联想
    m_chkContextAssoc->SetChecked(m_cfg.context_assoc);
    // V0.6.x：前缀补全
    m_chkCompletion->SetChecked(m_cfg.completion_enabled);

    // 外观
    // 0.2.34：直接用持久化的 theme_mode（0=跟随系统 1=深色 2=浅色），
    // 不再按背景明暗推断（跟随系统保存后背景仍是旧颜色 → 误判）
    m_comboThemeMode->SetSelectedIndex(m_cfg.theme_mode);
    m_swatches[0]->SetColor(m_cfg.theme.bg);
    m_swatches[1]->SetColor(m_cfg.theme.text);
    m_swatches[2]->SetColor(m_cfg.theme.label);
    m_swatches[3]->SetColor(m_cfg.theme.comment);
    m_swatches[4]->SetColor(m_cfg.theme.border);
    m_swatches[5]->SetColor(m_cfg.theme.highlight_bg);
    m_swatches[6]->SetColor(m_cfg.theme.highlight_text);
    m_swatches[7]->SetColor(m_cfg.theme.highlight_label);
    m_swatches[8]->SetColor(m_cfg.theme.dim);
    m_swatches[9]->SetColor(m_cfg.theme.mark);
    m_editCorner->SetText(std::to_wstring(static_cast<int>(m_cfg.corner_radius)));
    m_editHilite->SetText(std::to_wstring(static_cast<int>(m_cfg.hilite_corner_radius)));
    m_editPadding->SetText(std::to_wstring(m_cfg.padding));
    m_editSpacing->SetText(std::to_wstring(m_cfg.candidate_spacing));

    // 高级：4 列表 → 行模型（并集，mode 冲突时 ascii 优先）
    m_appData.clear();
    for (const auto& p : m_cfg.app_ascii_list) {
        m_appData.push_back(AppRowData{ p, 1, 0, 0, false });
    }
    for (const auto& p : m_cfg.app_cn_list) {
        const bool dup = std::any_of(m_appData.begin(), m_appData.end(),
                                     [&](const AppRowData& d) { return d.name == p; });
        if (!dup) {
            m_appData.push_back(AppRowData{ p, 2, 0, 0, false });
        }
    }
    auto upsertApp = [&](const std::wstring& p) -> AppRowData& {
        auto it = std::find_if(m_appData.begin(), m_appData.end(),
                               [&](const AppRowData& d) { return d.name == p; });
        if (it != m_appData.end()) {
            return *it;
        }
        m_appData.push_back(AppRowData{ p, 0, 0, 0, false });
        return m_appData.back();
    };
    for (const auto& p : m_cfg.app_inline_list) {
        upsertApp(p).inlineMode = 1;
    }
    for (const auto& p : m_cfg.app_no_inline_list) {
        auto& row = upsertApp(p);
        if (row.inlineMode == 0) {
            row.inlineMode = 2;
        }
    }
    for (const auto& p : m_cfg.app_self_draw_list) {
        upsertApp(p).selfDraw = 1;
    }
    for (const auto& p : m_cfg.app_no_self_draw_list) {
        auto& row = upsertApp(p);
        if (row.selfDraw == 0) {
            row.selfDraw = 2;
        }
    }
    for (const auto& p : m_cfg.app_vim_list) {
        upsertApp(p).vimOn = true;
    }
    RebuildAppList();

    // 语音（V0.5.9）
    m_chkVoiceEnabled->SetChecked(m_cfg.voice.enabled);
    // 引擎状态：泰深检测（优先路径）
    const taishen::TaishenDetection det =
        taishen::VoiceManager::DetectTaishen(m_cfg.voice.server_port);
    if (det.server_running) {
        m_lblVoiceStatus->SetText(L"泰深已连接（直连模式）");
        m_lblVoiceStatus->SetColor(D2D1::ColorF(0x6AA84F, 1.0f));
    } else if (det.installed) {
        m_lblVoiceStatus->SetText(L"泰深已安装（server 未运行）");
        m_lblVoiceStatus->SetColor(D2D1::ColorF(0xB8860B, 1.0f));
    } else {
        m_lblVoiceStatus->SetText(L"本机独立运行（需下载引擎与模型）");
        m_lblVoiceStatus->SetColor(D2D1::ColorF(0x9A9A9A, 1.0f));
    }
    // 模型大小
    static const wchar_t* const kModels[] = {
        L"tiny", L"base", L"small", L"medium", L"large-v3-turbo",
    };
    int modelIdx = 4;
    for (int i = 0; i < 5; ++i) {
        if (m_cfg.voice.model_size == kModels[i]) {
            modelIdx = i;
            break;
        }
    }
    m_comboVoiceModel->SetSelectedIndex(modelIdx);
    // 引擎风格
    static const wchar_t* const kFlavors[] = { L"cpu", L"cuda", L"blas" };
    int flavorIdx = 0;
    for (int i = 0; i < 3; ++i) {
        if (m_cfg.voice.engine_flavor == kFlavors[i]) {
            flavorIdx = i;
            break;
        }
    }
    m_comboVoiceFlavor->SetSelectedIndex(flavorIdx);
    // 语言
    m_comboVoiceLang->SetSelectedIndex(m_cfg.voice.language == L"auto" ? 1 : 0);
    // VAD 参数：输入框直接显示真实数值（阈值 0.01-0.20；时间为秒，可带一位小数）
    m_editVoiceThreshold->SetText(FormatFloat(m_cfg.voice.vad_threshold, 2));
    m_editVoiceSilence->SetText(FormatFloat(m_cfg.voice.vad_silence_timeout_sec, 1));
    m_editVoiceMinSpeech->SetText(FormatFloat(m_cfg.voice.vad_min_speech_sec, 1));

    // 按键（0.1.49）
    m_chkKeyCtrlSpace->SetChecked(m_cfg.keys.toggle_ascii_ctrl_space);
    m_chkKeyShift->SetChecked(m_cfg.keys.toggle_ascii_shift);
    m_comboKeyFullwidth->SetSelectedIndex(m_cfg.keys.toggle_fullwidth == 1 ? 1 : 0);
    m_comboKeyPunct->SetSelectedIndex(m_cfg.keys.toggle_punct == 1 ? 1 : 0);
    {
        const int k = m_cfg.keys.toggle_traditional_key;
        int idx = 0;
        if (k >= 'A' && k <= 'Z') {
            idx = 1 + (k - 'A');
        }
        m_comboKeyTrad->SetSelectedIndex(idx);
    }
    m_chkPageComma->SetChecked(m_cfg.keys.page_comma_period);
    m_chkPageMinus->SetChecked(m_cfg.keys.page_minus_equal);
    m_chkPageBrackets->SetChecked(m_cfg.keys.page_brackets);
    m_chkPageNumpad->SetChecked(m_cfg.keys.page_numpad);

    // 词库与数据（Q2.2）
    ApplyDictPageToUI();
}

void CSettingsWindow::CollectFromUI()
{
    // 基础
    m_cfg.candidate_count = std::clamp(_wtoi(m_editCandidate->Text().c_str()), 1, 20);
    m_cfg.font_face = m_editFontFace->Text();
    m_cfg.font_size = static_cast<float>(std::clamp(_wtoi(m_editFontSize->Text().c_str()), 12, 32));
    m_cfg.vertical_candidates = m_chkVerticalCandidates->IsChecked();
    m_cfg.inline_preedit = m_chkInline->IsChecked();
    m_cfg.label_format = m_editLabelFormat->Text();
    if (m_cfg.label_format.empty()) {
        m_cfg.label_format = L"%d.";
    }

    // 输入
    CollectFuzzyGroupsFromUI();
    m_cfg.correction_enabled = m_chkCorrection->IsChecked();
    m_cfg.mix_mode_enabled = m_chkMix->IsChecked();
    m_cfg.traditional_enabled = m_chkTraditional->IsChecked();
    m_cfg.shuangpin_mode = m_chkShuangpin->IsChecked();
    m_cfg.shuangpin_full_preedit = m_chkSpFullPreedit->IsChecked();
    const int si = m_comboScheme->SelectedIndex();
    m_cfg.shuangpin_scheme = (si >= 0 && si < 6) ? kSchemeKeys[si] : "mspy";
    m_cfg.phrase_enabled = m_chkPhrase->IsChecked();
    m_cfg.ascii_punct = m_chkAsciiPunct->IsChecked();
    m_cfg.pair_punct = m_chkPairPunct->IsChecked();
    m_cfg.emoji_enabled = m_chkEmoji->IsChecked();
    m_cfg.debug_log = m_chkDebugLog->IsChecked();
    // P0-2：候选排序模式
    const int sm = m_comboSortMode->SelectedIndex();
    m_cfg.sort_mode = (sm >= 0 && sm <= 2) ? sm : 0;
    // P1-1：上下文联想
    m_cfg.context_assoc = m_chkContextAssoc->IsChecked();
    // V0.6.x：前缀补全
    m_cfg.completion_enabled = m_chkCompletion->IsChecked();

    // 外观
    const int tm = m_comboThemeMode->SelectedIndex();
    m_cfg.theme_mode = tm;
    m_cfg.userThemeExplicit = (tm != 0);
    m_cfg.theme.bg = m_swatches[0]->Color();
    m_cfg.theme.text = m_swatches[1]->Color();
    m_cfg.theme.label = m_swatches[2]->Color();
    m_cfg.theme.comment = m_swatches[3]->Color();
    m_cfg.theme.border = m_swatches[4]->Color();
    m_cfg.theme.highlight_bg = m_swatches[5]->Color();
    m_cfg.theme.highlight_text = m_swatches[6]->Color();
    m_cfg.theme.highlight_label = m_swatches[7]->Color();
    m_cfg.theme.dim = m_swatches[8]->Color();
    m_cfg.theme.mark = m_swatches[9]->Color();
    m_cfg.corner_radius = static_cast<float>(std::clamp(_wtoi(m_editCorner->Text().c_str()), 1, 16));
    m_cfg.hilite_corner_radius = static_cast<float>(std::clamp(_wtoi(m_editHilite->Text().c_str()), 1, 16));
    m_cfg.padding = std::clamp(_wtoi(m_editPadding->Text().c_str()), 0, 20);
    m_cfg.candidate_spacing = std::clamp(_wtoi(m_editSpacing->Text().c_str()), 0, 40);

    // 高级：行模型 → 7 列表
    m_cfg.app_ascii_list.clear();
    m_cfg.app_cn_list.clear();
    m_cfg.app_inline_list.clear();
    m_cfg.app_no_inline_list.clear();
    m_cfg.app_self_draw_list.clear();
    m_cfg.app_no_self_draw_list.clear();
    m_cfg.app_vim_list.clear();
    for (const auto& d : m_appData) {
        std::wstring name = d.name;
        for (auto& ch : name) {
            ch = static_cast<wchar_t>(towlower(ch));
        }
        if (name.empty()) {
            continue;
        }
        if (d.mode == 1) {
            m_cfg.app_ascii_list.push_back(name);
        } else if (d.mode == 2) {
            m_cfg.app_cn_list.push_back(name);
        }
        if (d.inlineMode == 1) {
            m_cfg.app_inline_list.push_back(name);
        } else if (d.inlineMode == 2) {
            m_cfg.app_no_inline_list.push_back(name);
        }
        if (d.selfDraw == 1) {
            m_cfg.app_self_draw_list.push_back(name);
        } else if (d.selfDraw == 2) {
            m_cfg.app_no_self_draw_list.push_back(name);
        }
        if (d.vimOn) {
            m_cfg.app_vim_list.push_back(name);
        }
    }

    // 语音（V0.5.9）
    m_cfg.voice.enabled = m_chkVoiceEnabled->IsChecked();
    static const wchar_t* const kModels[] = {
        L"tiny", L"base", L"small", L"medium", L"large-v3-turbo",
    };
    const int mi = m_comboVoiceModel->SelectedIndex();
    m_cfg.voice.model_size = (mi >= 0 && mi < 5) ? kModels[mi] : L"large-v3-turbo";
    static const wchar_t* const kFlavors[] = { L"cpu", L"cuda", L"blas" };
    const int fi = m_comboVoiceFlavor->SelectedIndex();
    m_cfg.voice.engine_flavor = (fi >= 0 && fi < 3) ? kFlavors[fi] : L"cpu";
    m_cfg.voice.language = (m_comboVoiceLang->SelectedIndex() == 1) ? L"auto" : L"zh";
    // VAD 参数：按真实数值解析，夹到与旧版等价的范围（阈值 0.01-0.20；时间 0.5-5.0 / 0.3-2.0 秒）
    m_cfg.voice.vad_threshold = std::clamp(
        ParseFloat(m_editVoiceThreshold->Text(), m_cfg.voice.vad_threshold), 0.01f, 0.20f);
    m_cfg.voice.vad_silence_timeout_sec = std::clamp(
        ParseFloat(m_editVoiceSilence->Text(), m_cfg.voice.vad_silence_timeout_sec), 0.5f, 5.0f);
    m_cfg.voice.vad_min_speech_sec = std::clamp(
        ParseFloat(m_editVoiceMinSpeech->Text(), m_cfg.voice.vad_min_speech_sec), 0.3f, 2.0f);

    // 按键（0.1.49）：两项都取消时回落到 Ctrl+空格，避免完全无法切中英
    m_cfg.keys.toggle_ascii_ctrl_space = m_chkKeyCtrlSpace->IsChecked();
    m_cfg.keys.toggle_ascii_shift = m_chkKeyShift->IsChecked();
    if (!m_cfg.keys.toggle_ascii_ctrl_space && !m_cfg.keys.toggle_ascii_shift) {
        m_cfg.keys.toggle_ascii_ctrl_space = true;
    }
    m_cfg.keys.toggle_fullwidth =
        (m_comboKeyFullwidth->SelectedIndex() == 1) ? 1 : 0;
    m_cfg.keys.toggle_punct = (m_comboKeyPunct->SelectedIndex() == 1) ? 1 : 0;
    {
        const int idx = m_comboKeyTrad->SelectedIndex();
        m_cfg.keys.toggle_traditional_key =
            (idx >= 1 && idx <= 26) ? ('A' + idx - 1) : 0;
    }
    m_cfg.keys.page_comma_period = m_chkPageComma->IsChecked();
    m_cfg.keys.page_minus_equal = m_chkPageMinus->IsChecked();
    m_cfg.keys.page_brackets = m_chkPageBrackets->IsChecked();
    m_cfg.keys.page_numpad = m_chkPageNumpad->IsChecked();

    // 词库与数据（Q2.2）
    CollectDictPageFromUI();
}

void CSettingsWindow::SaveAndClose()
{
    CollectFromUI();
    if (SaveConfig(m_dllDir, m_cfg)) {
        // 0.1.68：保存后立即应用到本进程引擎并刷新工具栏。
        // 原来只写文件——热加载靠 2s 轮询（无托盘窗口时轮询根本没启动），
        // 用户关掉双拼后工具栏仍显示「双拼」，要再按一次键才跟上。
        taishen::ApplyConfigToEngine(m_cfg);
        taishen::NotifyConfigChanged();
        taishen::DebugLog("Settings: config saved (engine applied, toolbar refreshed)");
    } else {
        taishen::DebugLog("Settings: SaveConfig FAILED");
    }
    EndModal(IDOK);
}

} // namespace taishen
