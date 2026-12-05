/// 现代化设置窗体 — 声明（V0.3.4）
///
/// 对应 SPEC: docs/modules/ui-framework/SPEC.md §3.7 + docs/modules/settings-ui/SPEC.md
/// 基于自研窗体系统：UIWindow 模态 + 自绘标题栏（可拖动）+ 左侧导航 + 右侧内容面板。
/// 替代 Win32 对话框（settings.rc / resource.h 的 IDC_ 资源全部移除）。
/// 视觉：左侧 4 项导航（基础/输入/外观/高级），右侧卡片式内容，深浅主题跟随系统。

#pragma once

#include <string>
#include <vector>
#include "config_reader.h"
#include "ui_window.h"
#include "ui_layout.h"
#include "ui_edit.h"
#include "ui_checkbox.h"
#include "ui_combobox.h"
#include "ui_colorpicker.h"
#include "ui_label.h"
#include "ui_button.h"

namespace taishen {

/// 现代化设置窗体
class CSettingsWindow : public UIWindow
{
public:
    explicit CSettingsWindow(const std::wstring& dllDir, int initialPage = 0);

    /// 运行模态，返回 IDOK / IDCANCEL
    int Run();

    /// 无头布局回归测试用：在给定卡片宽度下构建模糊音区并布局，返回 9 组复选框矩形与标签区命中索引
    void MeasureFuzzyGroupLayoutForTest(int cardWidth,
                                        RECT outRects[9],
                                        RECT* outMasterRect = nullptr,
                                        int* outCardHeight = nullptr,
                                        int outHitIndices[9] = nullptr);

    /// 无头布局回归测试用：高级页说明、操作按钮、空态提示与双行规则卡各子控件矩形
    struct AdvancedLayoutMetricsForTest {
        RECT descRect{};
        RECT pickBtnRect{};
        RECT addBtnRect{};
        RECT emptyHintRect{};
        RECT rowRect{};
        RECT rowChildRects[6] = {}; // 0=edit 1=mode 2=inline 3=selfDraw 4=vim 5=del
        int cardHeightEmpty = 0;
        int cardHeightWithRow = 0;
    };
    void MeasureAdvancedPageLayoutForTest(int cardWidth,
                                          AdvancedLayoutMetricsForTest& out);

protected:
    LRESULT HandleMessage(UINT msg, WPARAM wp, LPARAM lp) override;
    /// 自绘标题栏 + 内容区
    void OnRender(UIRenderer& r) override;

private:
    // ── UI 构建 ──
    void BuildUI();           // 整体骨架：标题栏/导航/内容区/底部按钮
    void BuildBasicPage();    // 页 0 基础
    void BuildInputPage();    // 页 1 输入
    void BuildAppearancePage(); // 页 2 外观
    void BuildAdvancedPage(); // 页 3 高级
    void BuildSymbolPage();   // 页 4 符号速查（0.2.33）
    void BuildVoicePage();    // 页 5 语音（V0.5.9）
    void BuildKeyPage();      // 页 6 按键（0.1.49）
    void BuildCertPage();     // 页 7 证书（开发自签证书导入）
    void BuildDictPage();     // 页 8 词库与数据（Q2.2）

    // ── 交互 ──
    void SwitchPage(int idx);
    void OnThemeModeChanged(int mode);   // 主题下拉 → 同步色板
    void BuildPresetCard(UILayout* page);// Q2.2：迁移预设卡片
    void ShowAppPickerMenu();            // Q2.2：EnumWindows 进程拾取器菜单
    bool AddAppRowWithName(const std::wstring& exeName);
    void AddAppRow();                    // 应用级列表加行
    void RemoveAppRow(size_t idx);       // 应用级列表删行
    void RebuildAppList();               // 重建应用级列表控件
    void ReflowPage();                   // V0.3.6：重排当前页（卡片高变化后更新滚动）
    void RefreshDictStats();             // Q2.2：刷新词库统计
    void OnExportUserDict();             // Q2.2：导出用户词库
    void OnImportUserDict();             // Q2.2：导入用户词库
    void OnClearUserDict();              // Q2.2：清空用户词库

    // ── 配置 ──
    void BuildFuzzyGroupRows(UILayout* parent); // Q2.1：模糊音 9 组独立开关 UI
    void ApplyFuzzyGroupsToUI();
    void CollectFuzzyGroupsFromUI();
    void ApplyDictPageToUI();
    void CollectDictPageFromUI();
    void ApplyToUI();        // cfg → 控件
    void CollectFromUI();    // 控件 → cfg
    void SaveAndClose();     // Collect + SaveConfig + EndModal

    std::wstring m_dllDir;
    ImeConfig m_cfg;
    int m_currentPage = 0;

    static constexpr int kSettingsPageCount = 9;
    // 页根（右侧面板内，切换可见性；V0.3.6 起为 ScrollPanel）
    UILayout* m_pageRoots[kSettingsPageCount] = {};
    // V0.3.6：左侧导航项（SwitchPage 更新选中态）
    class NavItem;
    NavItem* m_navItems[kSettingsPageCount] = {};

    // ── 基础页控件 ──
    UIComboBox* m_comboPreset = nullptr;
    UIEdit* m_editCandidate = nullptr;
    UIEdit* m_editFontFace = nullptr;
    UIEdit* m_editFontSize = nullptr;
    UICheckBox* m_chkVerticalCandidates = nullptr;
    UICheckBox* m_chkInline = nullptr;
    UICheckBox* m_chkDebugLog = nullptr;
    UIEdit* m_editLabelFormat = nullptr;

    // ── 输入页控件 ──
    UICheckBox* m_chkFuzzy = nullptr;
    UICheckBox* m_chkFuzzyGroups[9] = {};
    UICheckBox* m_chkCorrection = nullptr;
    UICheckBox* m_chkMix = nullptr;
    UICheckBox* m_chkTraditional = nullptr;
    UICheckBox* m_chkShuangpin = nullptr;
    UIComboBox* m_comboScheme = nullptr;
    UICheckBox* m_chkSpFullPreedit = nullptr;
    UICheckBox* m_chkPhrase = nullptr;
    UICheckBox* m_chkAsciiPunct = nullptr;
    UICheckBox* m_chkPairPunct = nullptr;
    UICheckBox* m_chkEmoji = nullptr;
    // 候选排序 / 智能联想（专业词库 v2 自动加载，无需配置）
    UIComboBox* m_comboSortMode = nullptr;
    UICheckBox* m_chkContextAssoc = nullptr;
    UICheckBox* m_chkCompletion = nullptr;

    // ── 外观页控件 ──
    UIComboBox* m_comboThemeMode = nullptr;
    UIColorSwatch* m_swatches[10] = {};
    UIEdit* m_editCorner = nullptr;
    UIEdit* m_editHilite = nullptr;
    UIEdit* m_editPadding = nullptr;
    UIEdit* m_editSpacing = nullptr;

    // ── 高级页控件 ──
    /// 应用级配置行数据模型
    struct AppRowData {
        std::wstring name;   // 进程名（小写）
        int mode = 0;        // 0=跟随全局 1=默认英文 2=默认中文
        int inlineMode = 0;  // 0=跟随全局 1=强制开启 2=强制禁用
        int selfDraw = 0;    // 0=跟随全局 1=强制自绘 2=禁止自绘
        bool vimOn = false;
    };
    std::vector<AppRowData> m_appData;
    UILayout* m_appList = nullptr;     // 应用级行容器

    // ── 证书页控件（开发自签证书脚本引导）──
    UILabel* m_lblCertStatus = nullptr;    // 状态：已导入 / 未导入
    UIButton* m_btnImportCert = nullptr;   // 一键运行导入脚本按钮
    void RefreshCertStatus();              // 刷新 LocalMachine\Root 状态显示
    void OnRunCertScript();                // 可见管理员终端运行 tools\enable-uiaccess.ps1
    void OnOpenToolsFolder();              // 打开 tools 文件夹供自行查看与手动运行

    // ── 语音页控件（V0.5.9）──
    UICheckBox* m_chkVoiceEnabled = nullptr;
    UILabel* m_lblVoiceStatus = nullptr;    // 引擎状态（泰深已连接/本机独立运行）
    UIComboBox* m_comboVoiceModel = nullptr;
    UIComboBox* m_comboVoiceFlavor = nullptr;
    UIComboBox* m_comboVoiceLang = nullptr;
    UIEdit* m_editVoiceThreshold = nullptr; // VAD 阈值
    UIEdit* m_editVoiceSilence = nullptr;   // 静音超时
    UIEdit* m_editVoiceMinSpeech = nullptr; // 最短语音

    // ── 按键页控件（0.1.49）──
    UICheckBox* m_chkKeyCtrlSpace = nullptr;   // Ctrl+空格 切中英
    UICheckBox* m_chkKeyShift = nullptr;       // 单按 Shift 切中英
    UIComboBox* m_comboKeyFullwidth = nullptr; // 全/半角切换键
    UIComboBox* m_comboKeyPunct = nullptr;     // 中英标点切换键
    UIComboBox* m_comboKeyTrad = nullptr;      // 简繁切换键（无 / Ctrl+Shift+字母）
    UICheckBox* m_chkPageComma = nullptr;      // 逗号/句号 翻页
    UICheckBox* m_chkPageMinus = nullptr;      // 主键盘 +/− 翻页
    UICheckBox* m_chkPageBrackets = nullptr;   // 左右方括号 翻页
    UICheckBox* m_chkPageNumpad = nullptr;     // 小键盘 +/− 翻页

    // ── 词库与数据页控件（Q2.2，页 8）──
    UILabel* m_lblSysDictInfo = nullptr;
    UILabel* m_lblExtraDictInfo = nullptr;
    UILabel* m_lblUserDictPath = nullptr;
    UILabel* m_lblUserDictStats = nullptr;
    UIEdit* m_editUserDictPath = nullptr;
    UIEdit* m_editPhrasePath = nullptr;
};

} // namespace taishen
