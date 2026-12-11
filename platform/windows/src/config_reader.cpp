/// 配置读取 — 实现
///
/// 对应 SPEC: docs/modules/config-system/SPEC.md
/// 格式：
///   # 注释
///   candidate_count=9
///   dict_path=system_dict.db

#include "config_reader.h"
#include "app_container.h"
#include "debug_log.h"

#include <algorithm>
#include <cwctype>
#include <fstream>
#include <functional>
#include <set>
#include <sstream>
#include <shlobj.h>

namespace taishen {

/// 去除字符串首尾空白
static std::wstring Trim(const std::wstring& s)
{
    size_t start = 0;
    while (start < s.size() && (s[start] == L' ' || s[start] == L'\t')) {
        ++start;
    }
    size_t end = s.size();
    while (end > start && (s[end - 1] == L' ' || s[end - 1] == L'\t' ||
                           s[end - 1] == L'\r' || s[end - 1] == L'\n')) {
        --end;
    }
    return s.substr(start, end - start);
}

/// 解析布尔配置值（1/true/on/yes → true，0/false/off/no → false，非法回退默认）
static bool ParseBool(const std::wstring& value, bool defaultValue)
{
    if (value == L"1" || value == L"true" || value == L"on" ||
        value == L"yes" || value == L"True" || value == L"ON") {
        return true;
    }
    if (value == L"0" || value == L"false" || value == L"off" ||
        value == L"no" || value == L"False" || value == L"OFF") {
        return false;
    }
    return defaultValue;
}

/// 解析 HEX 颜色 "RRGGBB"（如 2E2E2E）→ D2D1_COLOR_F（alpha=1）
/// 非法/空 → 返回 false（调用方回退默认）
static bool ParseHexColor(const std::wstring& value, D2D1_COLOR_F& out)
{
    if (value.size() != 6) {
        return false;
    }
    auto hexVal = [](wchar_t c) -> int {
        if (c >= L'0' && c <= L'9') return c - L'0';
        if (c >= L'a' && c <= L'f') return c - L'a' + 10;
        if (c >= L'A' && c <= L'F') return c - L'A' + 10;
        return -1;
    };
    int r = 0, g = 0, b = 0;
    for (int i = 0; i < 6; ++i) {
        const int v = hexVal(value[i]);
        if (v < 0) {
            return false;
        }
        if (i < 2)      { r = r * 16 + v; }
        else if (i < 4) { g = g * 16 + v; }
        else            { b = b * 16 + v; }
    }
    out.r = r / 255.0f;
    out.g = g / 255.0f;
    out.b = b / 255.0f;
    out.a = 1.0f;
    return true;
}

/// 逐行读取配置文件（UTF-8 兼容：文件可能为 UTF-8 或 ANSI）。
/// 返回 false 表示文件打不开（不存在 / 拒绝访问）——调用方据此记日志。
static bool ReadConfigFile(const std::wstring& path,
                           std::function<void(const std::wstring&)> onLine)
{
    // 用标准 ifstream 读字节流，按 UTF-8 解码
    std::ifstream file(path, std::ios::binary);
    if (!file.is_open()) {
        return false;
    }
    std::string line;
    while (std::getline(file, line)) {
        // 转为宽字符串
        std::wstring wline;
        const int len = MultiByteToWideChar(CP_UTF8, 0, line.c_str(),
                                            static_cast<int>(line.size()),
                                            nullptr, 0);
        if (len > 0) {
            wline.resize(static_cast<size_t>(len));
            MultiByteToWideChar(CP_UTF8, 0, line.c_str(),
                                static_cast<int>(line.size()), &wline[0], len);
        }
        onLine(wline);
    }
    return true;
}

/// D2D1_COLOR_F → "RRGGBB"（每通道 0-255 取整）
static std::string ColorToHex(const D2D1_COLOR_F& c)
{
    char buf[8] = {0};
    snprintf(buf, sizeof(buf), "%02X%02X%02X",
             static_cast<int>(c.r * 255.0f + 0.5f),
             static_cast<int>(c.g * 255.0f + 0.5f),
             static_cast<int>(c.b * 255.0f + 0.5f));
    return buf;
}

/// 将宽字符串转 UTF-8（SaveConfig 写盘用）
static std::string WToUtf8(const std::wstring& w)
{
    if (w.empty()) {
        return std::string();
    }
    const int len = WideCharToMultiByte(CP_UTF8, 0, w.c_str(),
                                        static_cast<int>(w.size()),
                                        nullptr, 0, nullptr, nullptr);
    if (len <= 0) {
        return std::string();
    }
    std::string s(static_cast<size_t>(len), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w.c_str(), static_cast<int>(w.size()),
                        &s[0], len, nullptr, nullptr);
    return s;
}

/// 布尔转 "1"/"0"
static const char* BoolToStr(bool b) { return b ? "1" : "0"; }

/// 浮点数 → 字符串（保留 3 位小数，去尾 0，如 0.020→"0.02"、1.800→"1.8"）
static std::string FloatToStr(float v)
{
    char buf[32] = {0};
    snprintf(buf, sizeof(buf), "%.3f", v);
    std::string s(buf);
    while (s.size() > 1 && s.back() == '0') {
        s.pop_back();
    }
    if (s.size() > 1 && s.back() == '.') {
        s.pop_back();
    }
    return s;
}

static std::wstring NormalizeDir(const std::wstring& raw)
{
    if (raw.empty()) {
        return L"";
    }
    std::wstring out = raw;
    for (wchar_t& c : out) {
        if (c == L'/') {
            c = L'\\';
        }
    }
    while (out.size() > 1 && out.back() == L'\\') {
        out.pop_back();
    }
    if (out.back() != L'\\') {
        out.push_back(L'\\');
    }
    return out;
}

static std::wstring GetEnvDirW(const wchar_t* name)
{
    wchar_t buf[MAX_PATH] = {0};
    const DWORD len = GetEnvironmentVariableW(name, buf, MAX_PATH);
    if (len == 0 || len >= MAX_PATH) {
        return L"";
    }
    return std::wstring(buf, len);
}

static bool FileExistsW(const std::wstring& path)
{
    if (path.empty()) {
        return false;
    }
    const DWORD attrs = GetFileAttributesW(path.c_str());
    return attrs != INVALID_FILE_ATTRIBUTES &&
           (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

static bool StartsWithDirInsensitive(const std::wstring& dir, const std::wstring& baseDir)
{
    const std::wstring normDir = NormalizeDir(dir);
    const std::wstring normBase = NormalizeDir(baseDir);
    if (normDir.empty() || normBase.empty() || normDir.size() < normBase.size()) {
        return false;
    }
    for (size_t i = 0; i < normBase.size(); ++i) {
        if (std::towlower(normDir[i]) != std::towlower(normBase[i])) {
            return false;
        }
    }
    return true;
}

static bool IsProtectedDirAgainst(const std::wstring& dir,
                                  const std::wstring& pf64,
                                  const std::wstring& pf,
                                  const std::wstring& pfX86)
{
    return StartsWithDirInsensitive(dir, pf64) ||
           StartsWithDirInsensitive(dir, pf) ||
           StartsWithDirInsensitive(dir, pfX86);
}

bool IsProtectedInstallDir(const std::wstring& dir)
{
    return IsProtectedDirAgainst(dir,
                                 GetEnvDirW(L"ProgramW6432"),
                                 GetEnvDirW(L"ProgramFiles"),
                                 GetEnvDirW(L"ProgramFiles(x86)"));
}

std::wstring ResolveConfigPathEx(const std::wstring& dllDir,
                                   const std::wstring& programFilesDir,
                                   const std::wstring& programFilesX86Dir,
                                   const std::wstring& appDataDir,
                                   const std::wstring& localAppDataDir,
                                   bool isAppContainer)
{
    const std::wstring normDll = NormalizeDir(dllDir);
    if (normDll.empty()) {
        return L"config.ini";
    }
    const std::wstring instCfg = normDll + L"config.ini";
    if (!IsProtectedDirAgainst(normDll, programFilesDir, programFilesDir, programFilesX86Dir)) {
        return instCfg;
    }
    if (isAppContainer) {
        return instCfg;
    }
    const std::wstring normApp = NormalizeDir(appDataDir);
    const std::wstring userCfg = normApp.empty() ? L"" : (normApp + L"taishen-ime\\config.ini");
    if (!userCfg.empty() && FileExistsW(userCfg)) {
        return userCfg;
    }
    const std::wstring normLocal = NormalizeDir(localAppDataDir);
    const std::wstring legacyCfg = normLocal.empty() ? L"" : (normLocal + L"TaishenIME\\config.ini");
    if (!legacyCfg.empty() && FileExistsW(legacyCfg)) {
        return legacyCfg;
    }
    if (FileExistsW(instCfg)) {
        return instCfg;
    }
    return !userCfg.empty() ? userCfg : instCfg;
}

std::wstring ResolveConfigWritePathEx(const std::wstring& dllDir,
                                        const std::wstring& programFilesDir,
                                        const std::wstring& programFilesX86Dir,
                                        const std::wstring& appDataDir,
                                        bool isAppContainer)
{
    const std::wstring normDll = NormalizeDir(dllDir);
    if (normDll.empty()) {
        return L"";
    }
    if (!IsProtectedDirAgainst(normDll, programFilesDir, programFilesDir, programFilesX86Dir)) {
        return normDll + L"config.ini";
    }
    if (isAppContainer) {
        return L"";
    }
    const std::wstring normApp = NormalizeDir(appDataDir);
    return normApp.empty() ? L"" : (normApp + L"taishen-ime\\config.ini");
}

std::wstring ResolveConfigPath(const std::wstring& dllDir)
{
    std::wstring pf = GetEnvDirW(L"ProgramW6432");
    if (pf.empty()) {
        pf = GetEnvDirW(L"ProgramFiles");
    }
    return ResolveConfigPathEx(dllDir, pf, GetEnvDirW(L"ProgramFiles(x86)"),
                               GetEnvDirW(L"APPDATA"), GetEnvDirW(L"LOCALAPPDATA"),
                               IsAppContainerProcess());
}

std::wstring ResolveConfigWritePath(const std::wstring& dllDir)
{
    std::wstring pf = GetEnvDirW(L"ProgramW6432");
    if (pf.empty()) {
        pf = GetEnvDirW(L"ProgramFiles");
    }
    return ResolveConfigWritePathEx(dllDir, pf, GetEnvDirW(L"ProgramFiles(x86)"),
                                    GetEnvDirW(L"APPDATA"), IsAppContainerProcess());
}

bool CheckConfigFileChanged(const std::wstring& dllDir,
                            std::wstring& trackedPath,
                            FILETIME& trackedMtime)
{
    const std::wstring resolved = ResolveConfigPath(dllDir);
    if (resolved.empty()) {
        return false;
    }
    WIN32_FILE_ATTRIBUTE_DATA attrs{};
    if (!GetFileAttributesExW(resolved.c_str(), GetFileExInfoStandard, &attrs)) {
        return false;
    }
    if (resolved == trackedPath &&
        attrs.ftLastWriteTime.dwHighDateTime == trackedMtime.dwHighDateTime &&
        attrs.ftLastWriteTime.dwLowDateTime == trackedMtime.dwLowDateTime) {
        return false;
    }
    trackedPath = resolved;
    trackedMtime = attrs.ftLastWriteTime;
    return true;
}

ImeConfig LoadConfig(const std::wstring& dllDir)
{
    ImeConfig cfg;
    bool hasExplicitFuzzyMaster = false;
    bool hasAnyFuzzyGroupKey = false;

    const std::wstring path = ResolveConfigPath(dllDir);
    const bool readOk = ReadConfigFile(path, [&cfg, &hasExplicitFuzzyMaster, &hasAnyFuzzyGroupKey](const std::wstring& wline) {
        const std::wstring line = Trim(wline);
        if (line.empty() || line[0] == L'#') {
            return; // 空行/注释
        }

        const size_t eq = line.find(L'=');
        if (eq == std::wstring::npos) {
            return; // 无 =，忽略
        }

        const std::wstring key = Trim(line.substr(0, eq));
        const std::wstring value = Trim(line.substr(eq + 1));
        if (key.empty()) {
            return;
        }

        if (key == L"candidate_count") {
            // 非数字值忽略（保持默认）
            try {
                const int n = std::stoi(value);
                if (n >= 1 && n <= 20) {
                    cfg.candidate_count = n;
                }
            } catch (...) {
                // 忽略非法值
            }
        } else if (key == L"sort_mode") {
            // 候选排序模式（P0-2）：0=默认 1=单字优先 2=长词优先
            try {
                const int n = std::stoi(value);
                if (n >= 0 && n <= 2) {
                    cfg.sort_mode = n;
                }
            } catch (...) {
                // 忽略非法值
            }
        } else if (key == L"context_assoc") {
            // 智能联想开关：1/true/on 开，0/false/off 关（默认开）
            cfg.context_assoc = ParseBool(value, true);
        } else if (key == L"completion") {
            // 前缀补全开关（V0.6.x）：1/true/on 开，0/false/off 关（默认开）
            cfg.completion_enabled = ParseBool(value, true);
        } else if (key == L"use_server_render") {
            // V4 D2（已废弃，保留解析兼容）：THIN_DLL 下进程内渲染已摘除，应急回退请降级安装旧版本
            cfg.use_server_render = ParseBool(value, true);
        } else if (key == L"use_server_engine") {
            // V4 D3（已废弃，保留解析兼容）：THIN_DLL 下本地 HandleKeyDown 已编译排除，置 false 时写警告日志
            cfg.use_server_engine = ParseBool(value, true);
            if (!cfg.use_server_engine) {
                ForceLog("WARN: config.ini use_server_engine=0 已废弃（THIN_DLL 下无进程内引擎回退，应急回退请降级安装旧版本）");
            }
        } else if (key == L"domain_dicts") {
            // 专业词库分类文件（逗号分隔多个；空 = 停用）
            cfg.domain_dicts = value;
        } else if (key == L"dict_path") {
            cfg.dict_path = value;
        } else if (key == L"user_dict_path") {
            // 用户词库路径（V0.2.2）；空值 = 用默认 %APPDATA%
            cfg.user_dict_path = value;
        } else if (key == L"fuzzy") {
            // 模糊音总开关（Q2.1 默认关）：1/true/on 开，0/false/off 关
            hasExplicitFuzzyMaster = true;
            cfg.fuzzy_enabled = ParseBool(value, false);
        } else if (key == L"fuzzy_z_zh") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_z_zh = ParseBool(value, false);
        } else if (key == L"fuzzy_c_ch") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_c_ch = ParseBool(value, false);
        } else if (key == L"fuzzy_s_sh") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_s_sh = ParseBool(value, false);
        } else if (key == L"fuzzy_an_ang") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_an_ang = ParseBool(value, false);
        } else if (key == L"fuzzy_en_eng") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_en_eng = ParseBool(value, false);
        } else if (key == L"fuzzy_in_ing") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_in_ing = ParseBool(value, false);
        } else if (key == L"fuzzy_n_l") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_n_l = ParseBool(value, false);
        } else if (key == L"fuzzy_f_h") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_f_h = ParseBool(value, false);
        } else if (key == L"fuzzy_r_l") {
            hasAnyFuzzyGroupKey = true;
            cfg.fuzzy_r_l = ParseBool(value, false);
        } else if (key == L"correction") {
            // 智能纠错开关（0.2.10）：1/true/on 开，0/false/off 关
            cfg.correction_enabled = ParseBool(value, true);
        } else if (key == L"mix_mode") {
            // 中英混输开关（0.2.8）：1/true/on 开，0/false/off 关
            cfg.mix_mode_enabled = ParseBool(value, true);
        } else if (key == L"traditional") {
            // 简繁转换开关（0.2.11）：1/true/on 开，0/false/off 关
            cfg.traditional_enabled = ParseBool(value, false);
        } else if (key == L"phrase") {
            // 快捷短语开关（0.2.12）：1/true/on 开，0/false/off 关
            cfg.phrase_enabled = ParseBool(value, true);
        } else if (key == L"phrase_path") {
            // 自定义短语文件（0.2.12，每行 code=text）
            cfg.phrase_path = value;
        } else if (key == L"theme_mode") {
            // 主题模式（0.2.34）：0=跟随系统 1=深色 2=浅色。
            // 显式标记覆盖 theme_* 的隐式推断——放在 SaveConfig 的 theme_* 之后写出，
            // 读回时最后生效（旧 config 无此键 → 保持 theme_* 旧推断兼容）
            cfg.theme_mode = _wtoi(value.c_str());
            if (cfg.theme_mode < 0 || cfg.theme_mode > 2) {
                cfg.theme_mode = 0;
            }
            cfg.userThemeExplicit = (cfg.theme_mode != 0);
        } else if (key == L"theme_bg") {
            // 候选窗口主题：背景（V0.2.4，HEX RRGGBB）
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.bg = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_text") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.text = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_highlight") {
            // 兼容旧键名 → 选中候选背景（P0-1 改名 highlight→highlight_bg）
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.highlight_bg = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_dim") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.dim = c; cfg.userThemeExplicit = true; }
        } else if (key == L"shuangpin") {
            // 双拼模式开关（0.1.14）
            cfg.shuangpin_mode = ParseBool(value, false);
        } else if (key == L"shuangpin_scheme") {
            // 双拼方案（P2-7）：mspy/flypy/sogou/zrm/ziguang/jiajia
            std::string utf8;
            const int len = WideCharToMultiByte(CP_UTF8, 0, value.c_str(),
                                                static_cast<int>(value.size()),
                                                nullptr, 0, nullptr, nullptr);
            if (len > 0) {
                utf8.resize(static_cast<size_t>(len));
                WideCharToMultiByte(CP_UTF8, 0, value.c_str(),
                                    static_cast<int>(value.size()),
                                    &utf8[0], len, nullptr, nullptr);
            }
            if (!utf8.empty()) {
                cfg.shuangpin_scheme = utf8;
            }
        } else if (key == L"shuangpin_full_preedit") {
            // 双拼组合区显示全拼音节（0.1.68，默认关 = 显示按键）
            cfg.shuangpin_full_preedit = ParseBool(value, false);
        } else if (key == L"font_face") {
            // 候选窗字体名（V0.2.21）；空/非法忽略（保持默认）
            if (!value.empty()) {
                cfg.font_face = value;
            }
        } else if (key == L"font_size") {
            // 候选窗正文字号（V0.2.21，px，12-32，非法回退默认 16）
            try {
                const int n = std::stoi(value);
                if (n >= 12 && n <= 32) {
                    cfg.font_size = static_cast<float>(n);
                }
            } catch (...) {
                // 忽略非法值
            }
        } else if (key == L"inline_preedit") {
            // 行内预编辑（V0.2.18）：1=拼音写组合（候选窗不重复），0=候选窗画拼音行
            cfg.inline_preedit = ParseBool(value, true);
        } else if (key == L"vertical_candidates") {
            // 竖排候选窗（Q2.2）：1=竖排 0=横排
            cfg.vertical_candidates = ParseBool(value, false);
        } else if (key == L"candidate_layout") {
            // 手写别名：vertical/1/true → 竖排，horizontal/0/false → 横排
            if (value == L"vertical" || value == L"v") {
                cfg.vertical_candidates = true;
            } else if (value == L"horizontal" || value == L"h") {
                cfg.vertical_candidates = false;
            } else {
                cfg.vertical_candidates = ParseBool(value, false);
            }
        } else if (key == L"ascii_punct") {
            // 中英标点开关（P0-2）：1=英文标点透传，0=中文标点全角化
            cfg.ascii_punct = ParseBool(value, false);
        } else if (key == L"pair_punct") {
            // 配对符号成对上屏（V0.4.x）：1=成对+光标居中，0=单符号
            cfg.pair_punct = ParseBool(value, true);
        } else if (key == L"debug_log") {
            // 诊断日志（V0.4.x，默认关）：1=开，0=关
            cfg.debug_log = ParseBool(value, false);
        } else if (key == L"toolbar") {
            // 浮动工具栏（0.1.54 起默认显示）：1=显示，0=隐藏
            cfg.toolbar_enabled = ParseBool(value, true);
        } else if (key == L"key_toggle_ascii") {
            // 中英切换键（0.1.49）：逗号分隔，ctrl_space / shift；全空回落默认
            bool ctrlSpace = false;
            bool shiftKey = false;
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                if (item == L"ctrl_space") {
                    ctrlSpace = true;
                } else if (item == L"shift") {
                    shiftKey = true;
                }
            }
            if (ctrlSpace || shiftKey) {
                cfg.keys.toggle_ascii_ctrl_space = ctrlSpace;
                cfg.keys.toggle_ascii_shift = shiftKey;
            }
        } else if (key == L"key_toggle_fullwidth") {
            // 全/半角切换：none / shift_space
            cfg.keys.toggle_fullwidth = (value == L"shift_space") ? 1 : 0;
        } else if (key == L"key_toggle_punct") {
            // 中英标点切换：none / ctrl_period
            cfg.keys.toggle_punct = (value == L"ctrl_period") ? 1 : 0;
        } else if (key == L"key_toggle_traditional") {
            // 简繁切换：none / ctrl_shift_<字母>
            if (value.empty() || value == L"none") {
                cfg.keys.toggle_traditional_key = 0;
            } else {
                const wchar_t ch = static_cast<wchar_t>(towupper(value.back()));
                cfg.keys.toggle_traditional_key =
                    (ch >= L'A' && ch <= L'Z') ? ch : 'F';
            }
        } else if (key == L"key_page_extra") {
            // 翻页附加键：逗号分隔，comma_period / minus_equal / brackets / numpad
            bool commaPeriod = false;
            bool minusEqual = false;
            bool brackets = false;
            bool numpad = false;
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                if (item == L"comma_period") {
                    commaPeriod = true;
                } else if (item == L"minus_equal") {
                    minusEqual = true;
                } else if (item == L"brackets") {
                    brackets = true;
                } else if (item == L"numpad") {
                    numpad = true;
                }
            }
            cfg.keys.page_comma_period = commaPeriod;
            cfg.keys.page_minus_equal = minusEqual;
            cfg.keys.page_brackets = brackets;
            cfg.keys.page_numpad = numpad;
        } else if (key == L"emoji") {
            // Emoji 开关（P2-5）：1=开，0=关
            cfg.emoji_enabled = ParseBool(value, false);
        } else if (key == L"app_ascii") {
            // 应用级默认英文（P2-6 → V0.2.32 语义修正）：逗号分隔进程名（cod.exe,cmd.exe）
            // 首次进入该程序时初始英文；用户手动切换后保持（不再每次按键强制）
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                std::transform(item.begin(), item.end(), item.begin(), ::towlower);
                if (!item.empty()) {
                    cfg.app_ascii_list.push_back(item);
                }
            }
        } else if (key == L"app_cn") {
            // 应用级默认中文（V0.2.32）：逗号分隔进程名（notepad.exe）
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                std::transform(item.begin(), item.end(), item.begin(), ::towlower);
                if (!item.empty()) {
                    cfg.app_cn_list.push_back(item);
                }
            }
        } else if (key == L"app_inline") {
            // 应用级强制行内预编辑（V0.2.32，对标 weasel firefox inline_preedit）：逗号分隔进程名
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                std::transform(item.begin(), item.end(), item.begin(), ::towlower);
                if (!item.empty()) {
                    cfg.app_inline_list.push_back(item);
                }
            }
        } else if (key == L"app_no_inline") {
            // 应用级禁用行内预编辑（V0.6.x）：逗号分隔进程名
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                std::transform(item.begin(), item.end(), item.begin(), ::towlower);
                if (!item.empty()) {
                    cfg.app_no_inline_list.push_back(item);
                }
            }
        } else if (key == L"app_vim") {
            // 应用级 vim 模式（V0.2.36，对标 weasel app_options vim_mode）：逗号分隔进程名
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                std::transform(item.begin(), item.end(), item.begin(), ::towlower);
                if (!item.empty()) {
                    cfg.app_vim_list.push_back(item);
                }
            }
        } else if (key == L"app_self_draw") {
            // 应用级强制自绘候选窗（V0.6.x）：宿主拒绝 TSF 候选 UI 时无条件由我们画
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                std::transform(item.begin(), item.end(), item.begin(), ::towlower);
                if (!item.empty()) {
                    cfg.app_self_draw_list.push_back(item);
                }
            }
        } else if (key == L"app_no_self_draw") {
            // 应用级禁止自绘候选窗（V0.6.x）：宿主自己会画，别叠一层
            std::wstringstream ss(value);
            std::wstring item;
            while (std::getline(ss, item, L',')) {
                item = Trim(item);
                std::transform(item.begin(), item.end(), item.begin(), ::towlower);
                if (!item.empty()) {
                    cfg.app_no_self_draw_list.push_back(item);
                }
            }
        } else if (key == L"label_format") {
            // 候选标签格式（P0-1）：%d 数字 / %s 文本，如 "%d." "①" "%s、"
            if (!value.empty()) {
                cfg.label_format = value;
            }
        } else if (key == L"corner_radius") {
            // 窗口圆角（P0-1，1-16，非法回退 4）
            try {
                const int n = std::stoi(value);
                if (n >= 1 && n <= 16) { cfg.corner_radius = static_cast<float>(n); }
            } catch (...) {}
        } else if (key == L"hilite_corner_radius") {
            // 高亮块圆角（P0-1，1-16，非法回退 3）
            try {
                const int n = std::stoi(value);
                if (n >= 1 && n <= 16) { cfg.hilite_corner_radius = static_cast<float>(n); }
            } catch (...) {}
        } else if (key == L"padding") {
            // 窗口内边距（P0-1，0-20，非法回退 8）
            try {
                const int n = std::stoi(value);
                if (n >= 0 && n <= 20) { cfg.padding = n; }
            } catch (...) {}
        } else if (key == L"candidate_spacing") {
            // 候选间距（P0-1，0-40，非法回退 14）
            try {
                const int n = std::stoi(value);
                if (n >= 0 && n <= 40) { cfg.candidate_spacing = n; }
            } catch (...) {}
        } else if (key == L"theme_label") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.label = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_comment") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.comment = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_border") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.border = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_highlight_text") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.highlight_text = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_highlight_label") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.highlight_label = c; cfg.userThemeExplicit = true; }
        } else if (key == L"theme_mark") {
            D2D1_COLOR_F c;
            if (ParseHexColor(value, c)) { cfg.theme.mark = c; cfg.userThemeExplicit = true; }
        } else if (key == L"voice_enabled") {
            // 语音输入总开关（V0.5）：1=开 0=关
            cfg.voice.enabled = ParseBool(value, false);
        } else if (key == L"voice_engine") {
            // 语音引擎（V0.5）：whisper
            if (!value.empty()) { cfg.voice.engine = value; }
        } else if (key == L"voice_model_size") {
            // 模型大小（V0.5）：tiny/base/small/medium/large-v3-turbo
            if (!value.empty()) { cfg.voice.model_size = value; }
        } else if (key == L"voice_server_port") {
            // whisper-server 端口（V0.5，默认 9080）
            try {
                const int n = std::stoi(value);
                if (n > 0 && n < 65536) { cfg.voice.server_port = n; }
            } catch (...) {}
        } else if (key == L"voice_language") {
            // 识别语言（V0.5）：zh / auto
            if (!value.empty()) { cfg.voice.language = value; }
        } else if (key == L"voice_engine_flavor") {
            // 引擎风格（V0.5）：cpu / cuda / blas
            if (!value.empty()) { cfg.voice.engine_flavor = value; }
        } else if (key == L"voice_vad_threshold") {
            // VAD 能量阈值（V0.5，0.005-0.20）
            try {
                const float n = std::stof(value);
                if (n >= 0.005f && n <= 0.20f) { cfg.voice.vad_threshold = n; }
            } catch (...) {}
        } else if (key == L"voice_vad_silence_timeout_sec") {
            // 静音超时（V0.5，0.5-5.0s）
            try {
                const float n = std::stof(value);
                if (n >= 0.5f && n <= 5.0f) { cfg.voice.vad_silence_timeout_sec = n; }
            } catch (...) {}
        } else if (key == L"voice_vad_min_speech_sec") {
            // 最短语音时长（V0.5，0.3-2.0s）
            try {
                const float n = std::stof(value);
                if (n >= 0.3f && n <= 2.0f) { cfg.voice.vad_min_speech_sec = n; }
            } catch (...) {}
        }
        // 未知 key 忽略（向前兼容）
    });

    // 向后兼容旧配置：仅写 fuzzy=1 而未写分项开关时，展开为 9 组全开
    if (cfg.fuzzy_enabled && !hasAnyFuzzyGroupKey) {
        cfg.fuzzy_z_zh = cfg.fuzzy_c_ch = cfg.fuzzy_s_sh = true;
        cfg.fuzzy_an_ang = cfg.fuzzy_en_eng = cfg.fuzzy_in_ing = true;
        cfg.fuzzy_n_l = cfg.fuzzy_f_h = cfg.fuzzy_r_l = true;
    }
    // 若用户只启用分项键、未显式写 fuzzy=0，则自动点亮总开关
    if (!hasExplicitFuzzyMaster && cfg.FuzzyMask() != 0) {
        cfg.fuzzy_enabled = true;
    }

    // 容器内配置大概率不可读：尽力读 + 用默认值，但留一条日志（否则「配置没生效」无从排查）。
    // 容器外保持原有静默行为（首次安装 config.ini 未生成属正常）。
    // 此时 ApplyConfig 尚未执行，debug 开关默认关闭 → 用 ForceLog 才能落盘。
    if (!readOk && IsAppContainerProcess()) {
        ForceLog("AppContainer=1: config.ini not readable, using defaults");
    }

    return cfg;
}

std::wstring ResolveDictPath(const ImeConfig& cfg, const std::wstring& dllDir)
{
    if (cfg.dict_path.empty()) {
        return std::wstring(); // 内置词库
    }
    // 已是绝对路径（含盘符）则直接使用
    if (cfg.dict_path.size() >= 2 &&
        ((cfg.dict_path[0] >= L'A' && cfg.dict_path[0] <= L'Z') ||
         (cfg.dict_path[0] >= L'a' && cfg.dict_path[0] <= L'z')) &&
        cfg.dict_path[1] == L':') {
        return cfg.dict_path;
    }
    // 相对路径：以 DLL 目录为基准
    return dllDir + cfg.dict_path;
}

std::wstring ResolveUserDictPath(const ImeConfig& cfg, const std::wstring& dllDir)
{
    // 配置为空 → 默认 %APPDATA%/taishen-ime/user_dict.db
    if (cfg.user_dict_path.empty()) {
        wchar_t buf[MAX_PATH] = {0};
        if (SHGetFolderPathW(nullptr, CSIDL_APPDATA, nullptr, 0, buf) == S_OK) {
            std::wstring path = buf;
            path += L"\\taishen-ime";
            // 确保目录存在（引擎打开失败会静默降级，但主动创建更稳）
            CreateDirectoryW(path.c_str(), nullptr);
            return path + L"\\user_dict.db";
        }
        return std::wstring();
    }
    // 已是绝对路径（含盘符）则直接使用
    if (cfg.user_dict_path.size() >= 2 &&
        ((cfg.user_dict_path[0] >= L'A' && cfg.user_dict_path[0] <= L'Z') ||
         (cfg.user_dict_path[0] >= L'a' && cfg.user_dict_path[0] <= L'z')) &&
        cfg.user_dict_path[1] == L':') {
        return cfg.user_dict_path;
    }
    // 相对路径：以 DLL 目录为基准
    return dllDir + cfg.user_dict_path;
}

bool SaveConfig(const std::wstring& dllDir, const ImeConfig& cfg)
{
    // AppContainer：config.ini 在容器外，写不可达。
    // 直接拒绝并记 WARN——假装成功会让设置页显示「已保存」但实际丢失。
    if (IsAppContainerProcess()) {
        ForceLog("AppContainer=1: config.ini write skipped (read-only environment)");
        return false;
    }
    const std::wstring path = ResolveConfigWritePath(dllDir);
    if (path.empty()) {
        return false;
    }
    const size_t slash = path.find_last_of(L"\\/");
    if (slash != std::wstring::npos) {
        CreateDirectoryW(path.substr(0, slash).c_str(), nullptr);
    }
    std::string out;
    auto line = [&out](const std::string& s) { out += s; out += '\n'; };

    line("# 泰深输入法配置（由设置窗口生成，可直接编辑）");
    line("# 修改保存后 2 秒内自动生效");
    line("");
    line("# 候选词数量上限（1-20，默认 7）");
    line("candidate_count=" + std::to_string(cfg.candidate_count));
    line("# 候选排序模式（0=默认 1=单字优先 2=长词优先）");
    line("sort_mode=" + std::to_string(cfg.sort_mode));
    line("# 智能联想（按前文搭配与用词习惯调整候选，1=开 0=关）");
    line("context_assoc=" + std::string(BoolToStr(cfg.context_assoc)));
    line("# 前缀补全（输入停在音节边界时补「只差一个音节」的词，1=开 0=关）");
    line("completion=" + std::string(BoolToStr(cfg.completion_enabled)));
    line("# 进程外候选窗渲染（已废弃，保留兼容；V4 THIN_DLL 统一走 taishen_server.exe，应急回退请降级安装旧版本）");
    line("use_server_render=" + std::string(BoolToStr(cfg.use_server_render)));
    line("# 进程外服务端引擎（已废弃，保留兼容；置 0 无进程内回退且会记录警告日志，应急回退请降级安装旧版本）");
    line("use_server_engine=" + std::string(BoolToStr(cfg.use_server_engine)));
    line("# 专业词库分类（逗号分隔文件路径，空=停用）");
    line("domain_dicts=" + WToUtf8(cfg.domain_dicts));
    line("");
    line("# 系统词库路径（相对 DLL 目录或绝对路径；留空 = 内置词库）");
    line("dict_path=" + WToUtf8(cfg.dict_path));
    line("# 用户词库路径（留空 = 默认 %APPDATA%/taishen-ime/user_dict.db）");
    line("user_dict_path=" + WToUtf8(cfg.user_dict_path));
    line("");
    line("# 模糊音总开关与 9 组独立开关（1=开，0=关；Q2.1 默认全关）");
    line("fuzzy=" + std::string(BoolToStr(cfg.fuzzy_enabled)));
    line("fuzzy_z_zh=" + std::string(BoolToStr(cfg.fuzzy_z_zh)));
    line("fuzzy_c_ch=" + std::string(BoolToStr(cfg.fuzzy_c_ch)));
    line("fuzzy_s_sh=" + std::string(BoolToStr(cfg.fuzzy_s_sh)));
    line("fuzzy_an_ang=" + std::string(BoolToStr(cfg.fuzzy_an_ang)));
    line("fuzzy_en_eng=" + std::string(BoolToStr(cfg.fuzzy_en_eng)));
    line("fuzzy_in_ing=" + std::string(BoolToStr(cfg.fuzzy_in_ing)));
    line("fuzzy_n_l=" + std::string(BoolToStr(cfg.fuzzy_n_l)));
    line("fuzzy_f_h=" + std::string(BoolToStr(cfg.fuzzy_f_h)));
    line("fuzzy_r_l=" + std::string(BoolToStr(cfg.fuzzy_r_l)));
    line("# 智能纠错开关");
    line("correction=" + std::string(BoolToStr(cfg.correction_enabled)));
    line("# 中英混输开关");
    line("mix_mode=" + std::string(BoolToStr(cfg.mix_mode_enabled)));
    line("# 简繁转换开关");
    line("traditional=" + std::string(BoolToStr(cfg.traditional_enabled)));
    line("# 快捷短语开关");
    line("phrase=" + std::string(BoolToStr(cfg.phrase_enabled)));
    line("# 自定义短语文件路径（留空 = 仅内置）");
    line("phrase_path=" + WToUtf8(cfg.phrase_path));
    line("# 双拼模式开关");
    line("shuangpin=" + std::string(BoolToStr(cfg.shuangpin_mode)));
    line("# 双拼方案（mspy/flypy/sogou/zrm/ziguang/jiajia）");
    line("shuangpin_scheme=" + cfg.shuangpin_scheme);
    line("# 双拼组合区显示全拼音节（1=显示全拼 0=显示按键）");
    line("shuangpin_full_preedit=" +
         std::string(BoolToStr(cfg.shuangpin_full_preedit)));
    line("# 候选窗字体名");
    line("font_face=" + WToUtf8(cfg.font_face));
    line("# 候选窗正文字号（px，12-32）");
    line("font_size=" + std::to_string(static_cast<int>(cfg.font_size)));
    line("# 行内预编辑开关");
    line("inline_preedit=" + std::string(BoolToStr(cfg.inline_preedit)));
    line("# 竖排候选窗（1=竖排，0=横排，默认 0）");
    line("vertical_candidates=" + std::string(BoolToStr(cfg.vertical_candidates)));
    line("# 英文标点透传开关（1=英文标点，0=中文全角）");
    line("ascii_punct=" + std::string(BoolToStr(cfg.ascii_punct)));
    line("# 配对符号成对上屏（1=成对+光标居中，0=单符号）");
    line("pair_punct=" + std::string(BoolToStr(cfg.pair_punct)));
    line("# 诊断日志（1=开，0=关——默认关，开发调试用）");
    line("debug_log=" + std::string(BoolToStr(cfg.debug_log)));
    line("# Emoji 候选开关");
    line("emoji=" + std::string(BoolToStr(cfg.emoji_enabled)));
    line("# 浮动工具栏（1=显示在屏幕右下角，0=隐藏；对应托盘菜单「显示工具栏」）");
    line("toolbar=" + std::string(BoolToStr(cfg.toolbar_enabled)));
    // ── 快捷键（0.1.49）──
    line("# 中英切换键（逗号分隔：ctrl_space / shift；至少保留一个）");
    {
        std::string v;
        if (cfg.keys.toggle_ascii_ctrl_space) {
            v = "ctrl_space";
        }
        if (cfg.keys.toggle_ascii_shift) {
            v += (v.empty() ? "" : ",") + std::string("shift");
        }
        line("key_toggle_ascii=" + (v.empty() ? std::string("ctrl_space") : v));
    }
    line("# 全/半角切换（none / shift_space）");
    line("key_toggle_fullwidth=" +
         std::string(cfg.keys.toggle_fullwidth == 1 ? "shift_space" : "none"));
    line("# 中英标点切换（none / ctrl_period）");
    line("key_toggle_punct=" +
         std::string(cfg.keys.toggle_punct == 1 ? "ctrl_period" : "none"));
    line("# 简繁切换（none / ctrl_shift_<字母>）");
    {
        std::string v = "none";
        if (cfg.keys.toggle_traditional_key >= 'A' &&
            cfg.keys.toggle_traditional_key <= 'Z') {
            v = "ctrl_shift_";
            v += static_cast<char>(cfg.keys.toggle_traditional_key);
        }
        line("key_toggle_traditional=" + v);
    }
    line("# 翻页附加键（逗号分隔：comma_period / minus_equal / brackets / numpad）");
    {
        std::string v;
        if (cfg.keys.page_comma_period) {
            v += "comma_period";
        }
        if (cfg.keys.page_minus_equal) {
            v += (v.empty() ? "" : ",") + std::string("minus_equal");
        }
        if (cfg.keys.page_brackets) {
            v += (v.empty() ? "" : ",") + std::string("brackets");
        }
        if (cfg.keys.page_numpad) {
            v += (v.empty() ? "" : ",") + std::string("numpad");
        }
        line("key_page_extra=" + v);
    }
    line("# 应用级默认英文：逗号分隔进程名（小写，如 cod.exe,cmd.exe），首次进入该程序时初始英文");
    {
        std::string joined;
        for (size_t i = 0; i < cfg.app_ascii_list.size(); ++i) {
            if (i > 0) {
                joined += ",";
            }
            joined += WToUtf8(cfg.app_ascii_list[i]);
        }
        line("app_ascii=" + joined);
    }
    line("# 应用级默认中文：逗号分隔进程名（小写，如 notepad.exe）");
    {
        std::string joined;
        for (size_t i = 0; i < cfg.app_cn_list.size(); ++i) {
            if (i > 0) {
                joined += ",";
            }
            joined += WToUtf8(cfg.app_cn_list[i]);
        }
        line("app_cn=" + joined);
    }
    line("# 应用级强制行内预编辑：逗号分隔进程名（小写，如 firefox.exe）");
    {
        std::string joined;
        for (size_t i = 0; i < cfg.app_inline_list.size(); ++i) {
            if (i > 0) {
                joined += ",";
            }
            joined += WToUtf8(cfg.app_inline_list[i]);
        }
        line("app_inline=" + joined);
    }
    line("# 应用级禁用行内预编辑：逗号分隔进程名（拼音只在候选窗显示，不写进应用文档）");
    {
        std::string joined;
        for (size_t i = 0; i < cfg.app_no_inline_list.size(); ++i) {
            if (i > 0) {
                joined += ",";
            }
            joined += WToUtf8(cfg.app_no_inline_list[i]);
        }
        line("app_no_inline=" + joined);
    }
    line("# 应用级 vim 模式：逗号分隔进程名（小写，如 nvim-qt.exe），Esc/Ctrl+C/Ctrl+[ 切英文并透传");
    {
        std::string joined;
        for (size_t i = 0; i < cfg.app_vim_list.size(); ++i) {
            if (i > 0) {
                joined += ",";
            }
            joined += WToUtf8(cfg.app_vim_list[i]);
        }
        line("app_vim=" + joined);
    }
    line("# 应用级强制自绘候选窗：逗号分隔进程名（宿主拒绝 TSF 候选 UI 时仍由我们画）");
    {
        std::string joined;
        for (size_t i = 0; i < cfg.app_self_draw_list.size(); ++i) {
            if (i > 0) {
                joined += ",";
            }
            joined += WToUtf8(cfg.app_self_draw_list[i]);
        }
        line("app_self_draw=" + joined);
    }
    line("# 应用级禁止自绘候选窗：逗号分隔进程名（宿主自己绘制候选时用）");
    {
        std::string joined;
        for (size_t i = 0; i < cfg.app_no_self_draw_list.size(); ++i) {
            if (i > 0) {
                joined += ",";
            }
            joined += WToUtf8(cfg.app_no_self_draw_list[i]);
        }
        line("app_no_self_draw=" + joined);
    }
    line("# 候选标签格式（%d = 数字，%s = 数字文本）");
    line("label_format=" + WToUtf8(cfg.label_format));
    line("# 候选窗口主题（HEX RRGGBB）");
    line("theme_bg=" + ColorToHex(cfg.theme.bg));
    line("theme_text=" + ColorToHex(cfg.theme.text));
    line("theme_label=" + ColorToHex(cfg.theme.label));
    line("theme_comment=" + ColorToHex(cfg.theme.comment));
    line("theme_border=" + ColorToHex(cfg.theme.border));
    line("theme_highlight=" + ColorToHex(cfg.theme.highlight_bg));
    line("theme_highlight_text=" + ColorToHex(cfg.theme.highlight_text));
    line("theme_highlight_label=" + ColorToHex(cfg.theme.highlight_label));
    line("theme_dim=" + ColorToHex(cfg.theme.dim));
    line("theme_mark=" + ColorToHex(cfg.theme.mark));
    // 主题模式（0.2.34）：0=跟随系统 1=深色 2=浅色——必须写在 theme_* 之后，
    // LoadConfig 读回时 theme_mode 最后覆盖 theme_* 的隐式 explicit 推断
    line("# 主题模式（0=跟随系统 1=深色 2=浅色）");
    line("theme_mode=" + std::to_string(cfg.theme_mode));
    line("# 窗口圆角（1-16）");
    line("corner_radius=" + std::to_string(static_cast<int>(cfg.corner_radius)));
    line("# 高亮块圆角（1-16）");
    line("hilite_corner_radius=" + std::to_string(static_cast<int>(cfg.hilite_corner_radius)));
    line("# 窗口内边距（0-20）");
    line("padding=" + std::to_string(cfg.padding));
    line("# 候选间距（0-40）");
    line("candidate_spacing=" + std::to_string(cfg.candidate_spacing));
    line("");
    line("# ═══ 语音输入（V0.5）═══");
    line("# 语音输入总开关（1=开，0=关——默认关，需在设置页下载引擎和模型后开启）");
    line("voice_enabled=" + std::string(BoolToStr(cfg.voice.enabled)));
    line("# 语音引擎（whisper，后续可扩展）");
    line("voice_engine=" + WToUtf8(cfg.voice.engine));
    line("# 模型大小（tiny/base/small/medium/large-v3-turbo，推荐 large-v3-turbo）");
    line("voice_model_size=" + WToUtf8(cfg.voice.model_size));
    line("# whisper-server 端口（1-65535，默认 9080；与泰深 18081 冲突时修改）");
    line("voice_server_port=" + std::to_string(cfg.voice.server_port));
    line("# 识别语言（zh=中文 / auto=自动）");
    line("voice_language=" + WToUtf8(cfg.voice.language));
    line("# 引擎风格（cpu / cuda / blas——GPU 检测后自动推荐）");
    line("voice_engine_flavor=" + WToUtf8(cfg.voice.engine_flavor));
    line("# VAD 能量阈值（0.005-0.20，安静环境 0.01-0.02，嘈杂调高）");
    line("voice_vad_threshold=" + FloatToStr(cfg.voice.vad_threshold));
    line("# 静音超时（0.5-5.0s，1.8s 是自然停顿平衡点）");
    line("voice_vad_silence_timeout_sec=" + FloatToStr(cfg.voice.vad_silence_timeout_sec));
    line("# 最短语音时长（0.3-2.0s，防杂音误触发）");
    line("voice_vad_min_speech_sec=" + FloatToStr(cfg.voice.vad_min_speech_sec));

    // P1-4：保留未知键与用户注释（对齐 Rust ConfigStore 的合并语义）。
    // out 即 canonical 内容：收集已知键与 canonical 注释，旧文件的其余行追加到末尾。
    {
        auto trimAscii = [](const std::string& s) {
            const size_t b = s.find_first_not_of(" \t\r");
            const size_t e = s.find_last_not_of(" \t\r");
            return b == std::string::npos ? std::string() : s.substr(b, e - b + 1);
        };
        std::set<std::string> knownKeys;
        std::set<std::string> canonicalComments;
        for (size_t cursor = 0; cursor < out.size();) {
            const size_t eol = out.find('\n', cursor);
            const std::string row =
                out.substr(cursor, eol == std::string::npos ? std::string::npos : eol - cursor);
            cursor = (eol == std::string::npos) ? out.size() : eol + 1;
            const std::string trimmed = trimAscii(row);
            if (trimmed.empty()) {
                continue;
            }
            if (trimmed[0] == '#') {
                canonicalComments.insert(trimmed);
            } else if (const size_t eq = trimmed.find('='); eq != std::string::npos) {
                knownKeys.insert(trimAscii(trimmed.substr(0, eq)));
            }
        }
        std::wstring source = path;  // 写路径优先，首次升级回退读路径
        if (GetFileAttributesW(source.c_str()) == INVALID_FILE_ATTRIBUTES) {
            source = ResolveConfigPath(dllDir);
        }
        std::vector<std::string> preserved;
        ReadConfigFile(source, [&](const std::wstring& wline) {
            const std::string row = WToUtf8(wline);
            const std::string trimmed = trimAscii(row);
            if (trimmed.empty()) {
                return;
            }
            if (trimmed[0] == '#' && canonicalComments.find(trimmed) != canonicalComments.end()) {
                return;
            }
            const size_t eq = trimmed.find('=');
            if (trimmed[0] != '#' && eq != std::string::npos &&
                knownKeys.find(trimAscii(trimmed.substr(0, eq))) != knownKeys.end()) {
                return;
            }
            preserved.push_back(row);
        });
        if (!preserved.empty()) {
            out += '\n';
            for (const std::string& row : preserved) {
                out += row + "\n";
            }
        }
    }

    std::ofstream file(path, std::ios::binary | std::ios::trunc);
    if (!file.is_open()) {
        return false;
    }
    file << out;
    return true;
}

ImeConfig ResetConfigToDefaultsPreservingApps(const ImeConfig& current)
{
    ImeConfig next;
    next.app_ascii_list = current.app_ascii_list;
    next.app_cn_list = current.app_cn_list;
    next.app_inline_list = current.app_inline_list;
    next.app_no_inline_list = current.app_no_inline_list;
    next.app_vim_list = current.app_vim_list;
    next.app_self_draw_list = current.app_self_draw_list;
    next.app_no_self_draw_list = current.app_no_self_draw_list;
    return next;
}

void ApplyMigrationPreset(ImeConfig& cfg, MigrationPreset preset)
{
    // 统一基线（保留 app_* 列表、词库路径、语音与主题配色不动）
    cfg.candidate_count = 7;
    cfg.label_format = L"%d.";
    cfg.pair_punct = true;
    cfg.keys = KeyBindings();
    cfg.phrase_enabled = true;

    switch (preset) {
    case MigrationPreset::MicrosoftPinyin:
        cfg.vertical_candidates = false;
        cfg.inline_preedit = true;
        cfg.keys.page_comma_period = false;
        cfg.keys.page_brackets = false;
        cfg.shuangpin_scheme = "mspy";
        cfg.emoji_enabled = false;
        break;
    case MigrationPreset::SogouPinyin:
        cfg.vertical_candidates = false;
        cfg.inline_preedit = false;
        cfg.keys.page_comma_period = true;
        cfg.keys.page_minus_equal = true;
        cfg.keys.page_brackets = false;
        cfg.shuangpin_scheme = "sogou";
        cfg.emoji_enabled = true;
        break;
    case MigrationPreset::RimeWeasel:
        cfg.vertical_candidates = true;
        cfg.inline_preedit = true;
        cfg.keys.page_comma_period = false;
        cfg.keys.page_minus_equal = true;
        cfg.keys.page_brackets = true;
        cfg.shuangpin_scheme = "flypy";
        cfg.emoji_enabled = true;
        break;
    case MigrationPreset::TaishenDefault:
    default:
        cfg.vertical_candidates = false;
        cfg.inline_preedit = true;
        cfg.keys.page_comma_period = false;
        cfg.keys.page_brackets = false;
        cfg.shuangpin_scheme = "mspy";
        cfg.emoji_enabled = false;
        cfg.sort_mode = 0;
        cfg.context_assoc = true;
        cfg.completion_enabled = true;
        cfg.correction_enabled = true;
        cfg.mix_mode_enabled = true;
        break;
    }
}

} // namespace taishen
