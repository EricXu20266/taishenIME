/// 现代化设置窗体 — 符号速查 / 语音 / 按键页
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
#include <vector>
#include <windows.h>

namespace taishen {

using settings_ui::CardLayout;
using settings_ui::CheckRow;
using settings_ui::FormRow;
using settings_ui::HintText;

// ===========================================================================
// 页 4 符号速查（0.2.33）
// ===========================================================================
void CSettingsWindow::BuildSymbolPage()
{
    UILayout* page = m_pageRoots[4];

    // 说明（收进卡片，避免标题与列表间距过大）
    auto* hintCard = new CardLayout(L"符号输入");
    hintCard->AddChild(FormRow(L"入口", new UILabel(L"按 v 立即显示常用符号；v+数字/码 直达更多"), 70));
    hintCard->AddChild(FormRow(L"选词", new UILabel(L"数字 1-9 选词，空格选首个，+/- 翻页"), 70));
    hintCard->AddChild(FormRow(L"双拼", new UILabel(L"v 为 zh 声母，符号模式自动排除"), 70));
    page->AddChild(hintCard);

    // 数字模式
    auto* card1 = new CardLayout(L"数字模式 v1-v9（QQ 拼音同款）");
    const wchar_t* kDigits[][2] = {
        { L"v1", L"序号 ① ⑪ ㉑ · ⑴ ⒈ · ⅰ Ⅰ" },
        { L"v2", L"数学 ± √ ∞ ∑ · ≈ ≠ ≤ ≥" },
        { L"v3", L"标点 、 。 「 」 《 》 〖 〗" },
        { L"v4", L"箭头 → ← ↑ ↓ · ↔ ⇒ ➜" },
        { L"v5", L"单位货币 ℃ ㎞ ㎡ · ¥ € £" },
        { L"v6", L"希腊 α β γ · Ω（大小写）" },
        { L"v7", L"特殊符号 © ® ™ · ☯ ⚡ ⚠" },
        { L"v8", L"拼音注音 ā á ǎ · ㄅ ㄆ ˉ" },
        { L"v9", L"部首笔画 一 丨 ㇀ · ⿰" },
    };
    for (const auto& row : kDigits) {
        card1->AddChild(FormRow(row[0], new UILabel(row[1]), 60));
    }
    page->AddChild(card1);

    // 分类码模式（label 控制在 9 字符内避免裁切）
    auto* card2 = new CardLayout(L"分类码模式（rime/雾凇同款，183 分类全量）");
    const wchar_t* kCodes[][2] = {
        { L"vbd", L"标点 、 。 「 」 《 》" },
        { L"vjt", L"箭头 → ← ↑ ↓（160+）" },
        { L"vsx", L"数学 ≈ ≠ ≤ · ± × ÷" },
        { L"vdw", L"单位 ℃ ㎞ ㎡ Å" },
        { L"vhb", L"货币 ¥ € £ $ ￥" },
        { L"vxl/xld", L"希腊 α … Ω 大小写" },
        { L"vszq", L"圆序号 ① ⑪ ⓪" },
        { L"vszh/szd", L"括号·点 ⑴ ⒈" },
        { L"vzmq", L"圈字母 ⓐ ⓑ ⓒ" },
        { L"vyf", L"月份 一月 · ㋀ ㋁" },
        { L"vtg/dz/gz", L"干支 甲 子 · 甲子" },
        { L"vjq", L"节气 立春 … 冬至" },
        { L"vkx/bh", L"部首笔画 一 丨 ㇀" },
        { L"vjm/vpjm", L"假名 の ノ" },
        { L"vbg/lssg", L"八卦/六十四卦 ☰ ䷀" },
        { L"vxz/xzm", L"星座 ♈ 白羊座" },
    };
    for (const auto& row : kCodes) {
        card2->AddChild(FormRow(row[0], new UILabel(row[1]), 105));
    }
    page->AddChild(card2);

    // 快捷短码（长 label 拆行）
    auto* card3 = new CardLayout(L"快捷短码（高频直达）");
    const wchar_t* kShortcuts[][2] = {
        { L"vdui", L"✓ ✔ ✅" },
        { L"vcuo", L"✗ ✘ ❎ ❌" },
        { L"vpi", L"π" },
        { L"vgenhao", L"√" },
        { L"vno", L"の（之的日文版）" },
        { L"vshang/vxia", L"↑ ↓" },
        { L"vzuo/vyou", L"← →" },
        { L"vdu", L"° °C °F" },
        { L"vyinwei/suoyi", L"∵ ∴" },
    };
    for (const auto& row : kShortcuts) {
        card3->AddChild(FormRow(row[0], new UILabel(row[1]), 140));
    }
    page->AddChild(card3);
}

// ===========================================================================
// 页 5 语音（V0.5.9，SPEC 5.4）
// ===========================================================================
void CSettingsWindow::BuildVoicePage()
{
    UILayout* page = m_pageRoots[5];

    // 卡片 1：总开关与状态
    auto* card1 = new CardLayout(L"语音输入");
    m_chkVoiceEnabled = CheckRow(card1, L"启用语音输入（工具栏麦克风按钮）");
    m_lblVoiceStatus = new UILabel();
    m_lblVoiceStatus->SetColor(D2D1::ColorF(0x6AA84F, 1.0f));
    card1->AddChild(FormRow(L"引擎状态", m_lblVoiceStatus, 70));
    page->AddChild(card1);

    // 卡片 2：模型管理
    auto* card2 = new CardLayout(L"模型管理");
    m_comboVoiceModel = new UIComboBox();
    m_comboVoiceModel->SetItems({
        L"tiny（~78MB，最快）",
        L"base（~148MB）",
        L"small（~488MB）",
        L"medium（~1.5GB）",
        L"large-v3-turbo（~1.5GB，推荐）",
    });
    card2->AddChild(FormRow(L"模型大小", m_comboVoiceModel, 70));
    m_comboVoiceFlavor = new UIComboBox();
    m_comboVoiceFlavor->SetItems({ L"CPU", L"CUDA（NVIDIA GPU）", L"BLAS" });
    card2->AddChild(FormRow(L"引擎风格", m_comboVoiceFlavor, 70));
    page->AddChild(card2);

    // 卡片 3：识别参数
    auto* card3 = new CardLayout(L"识别参数");
    m_comboVoiceLang = new UIComboBox();
    m_comboVoiceLang->SetItems({ L"中文", L"自动检测" });
    card3->AddChild(FormRow(L"识别语言", m_comboVoiceLang, 110));
    m_editVoiceThreshold = new UIEdit();
    m_editVoiceThreshold->SetPlaceholder(L"0.005-0.20");
    card3->AddChild(FormRow(L"VAD 能量阈值", m_editVoiceThreshold, 110));
    m_editVoiceSilence = new UIEdit();
    m_editVoiceSilence->SetPlaceholder(L"0.5-5.0");
    card3->AddChild(FormRow(L"静音超时（秒）", m_editVoiceSilence, 110));
    m_editVoiceMinSpeech = new UIEdit();
    m_editVoiceMinSpeech->SetPlaceholder(L"0.3-2.0");
    card3->AddChild(FormRow(L"最短语音（秒）", m_editVoiceMinSpeech, 110));
    page->AddChild(card3);

    // 说明（收进卡片）：整宽多行文本，不再用 FormRow 的固定标签列
    auto* hintCard = new CardLayout(L"说明");
    hintCard->AddChild(new HintText(
        L"双路径：检测到泰深 whisper-server 时直连复用；否则需自行下载引擎与模型", 2));
    hintCard->AddChild(new HintText(
        L"模型：下载管理（v0.5.5）与 server 自启（v0.5.6）即将上线，当前需手动准备", 2));
    page->AddChild(hintCard);
}

// ===========================================================================
// 页 6 按键（0.1.49，对齐微软拼音「按键」页）
// ===========================================================================
void CSettingsWindow::BuildKeyPage()
{
    UILayout* page = m_pageRoots[6];

    // 卡片 1：模式切换
    auto* card1 = new CardLayout(L"模式切换");
    m_chkKeyCtrlSpace = CheckRow(card1, L"Ctrl + 空格：中英文模式切换");
    m_chkKeyShift = CheckRow(card1, L"Shift：中英文模式切换（快速点按）");

    m_comboKeyFullwidth = new UIComboBox();
    m_comboKeyFullwidth->SetItems({ L"无", L"Shift + 空格" });
    card1->AddChild(FormRow(L"全/半角切换", m_comboKeyFullwidth, 110));

    m_comboKeyPunct = new UIComboBox();
    m_comboKeyPunct->SetItems({ L"无", L"Ctrl + 句点" });
    card1->AddChild(FormRow(L"中/英文标点切换", m_comboKeyPunct, 110));

    m_comboKeyTrad = new UIComboBox();
    {
        std::vector<std::wstring> items;
        items.push_back(L"无");
        for (wchar_t c = L'A'; c <= L'Z'; ++c) {
            items.push_back(std::wstring(L"Ctrl + Shift + ") + c);
        }
        m_comboKeyTrad->SetItems(items);
    }
    card1->AddChild(FormRow(L"简/繁切换", m_comboKeyTrad, 110));
    page->AddChild(card1);

    // 卡片 2：候选词导航
    auto* card2 = new CardLayout(L"候选词导航");
    card2->AddChild(new HintText(
        L"翻页：PgUp / PgDn 固定生效。以下按键可同时勾选作为额外翻页键：", 2));
    m_chkPageMinus = CheckRow(card2, L"主键盘 + / −");
    m_chkPageNumpad = CheckRow(card2, L"小键盘 + / −");
    m_chkPageComma = CheckRow(card2, L"逗号 / 句号");
    m_chkPageBrackets = CheckRow(card2, L"左 / 右方括号：取候选首 / 末字（非翻页）");
    page->AddChild(card2);

    // 卡片 3：恢复默认（只重置按键，不动其他设置）
    auto* card3 = new CardLayout(L"默认值");
    card3->AddChild(new HintText(
        L"恢复后需点右下角「确定」才会写入 config.ini", 2));
    auto* btnReset = new UIButton(L"恢复按键默认设置");
    btnReset->SetOnClick([this]() {
        m_cfg.keys = KeyBindings();
        ApplyToUI();
    });
    card3->AddChild(btnReset);
    page->AddChild(card3);
}

} // namespace taishen
