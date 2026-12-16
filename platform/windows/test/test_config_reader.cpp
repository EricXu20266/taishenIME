/// 配置读取冒烟测试 — 独立 exe
///
/// 验证 LoadConfig 能正确解析 config.ini（候选数、词库路径）。
/// 返回 0 = 通过。

#include <windows.h>
#include <cstdio>
#include <string>

#include "config_reader.h"

int wmain()
{
    // 模拟 DLL 目录（带尾分隔符）—— 使用当前 exe 所在目录
    wchar_t exePath[MAX_PATH] = {0};
    GetModuleFileNameW(nullptr, exePath, MAX_PATH);
    std::wstring dllDir(exePath);
    const size_t slash = dllDir.find_last_of(L"\\/");
    dllDir = dllDir.substr(0, slash + 1);

    // 测试 1：正常配置
    {
        // 写一个临时配置
        const std::wstring path = dllDir + L"config.ini";
        FILE* f = _wfopen(path.c_str(), L"wb");
        if (f != nullptr) {
            const char* content =
                "# 泰深输入法配置\n"
                "candidate_count=5\n"
                "dict_path=system_dict.db\n"
                "unknown_key=ignore_me\n";
            fwrite(content, 1, strlen(content), f);
            fclose(f);
        }

        const taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
        wprintf(L"candidate_count=%d (期望 5)\n", cfg.candidate_count);
        wprintf(L"dict_path=%ls (期望 system_dict.db)\n", cfg.dict_path.c_str());

        if (cfg.candidate_count != 5) {
            wprintf(L"FAIL: candidate_count 解析错误\n");
            return 1;
        }
        if (cfg.dict_path != L"system_dict.db") {
            wprintf(L"FAIL: dict_path 解析错误\n");
            return 1;
        }

        // 路径解析测试
        const std::wstring abs = taishen::ResolveDictPath(cfg, dllDir);
        wprintf(L"resolved=%ls (期望 %ls)\n", abs.c_str(),
                (dllDir + L"system_dict.db").c_str());
        if (abs != dllDir + L"system_dict.db") {
            wprintf(L"FAIL: 路径解析错误\n");
            return 1;
        }
    }

    // 测试 2：配置缺失 → 默认值
    {
        const std::wstring missingDir = L"C:\\test\\missing\\";
        const taishen::ImeConfig cfg = taishen::LoadConfig(missingDir);
        wprintf(L"默认 candidate_count=%d (期望 7)\n", cfg.candidate_count);
        if (cfg.candidate_count != 7 || !cfg.dict_path.empty()) {
            wprintf(L"FAIL: 默认值错误\n");
            return 1;
        }
        if (!cfg.keys.page_minus_equal) {
            wprintf(L"FAIL: S2-7 默认 page_minus_equal 应为 true\n");
            return 1;
        }
        if (!cfg.use_server_render || !cfg.use_server_engine) {
            wprintf(L"FAIL: V2-1 默认 use_server_render/use_server_engine 均应为 true\n");
            return 1;
        }
        // 默认主题 = 深色（V0.2.4）
        const taishen::CandidateTheme def = taishen::CandidateTheme::Default();
        if (cfg.theme.bg.r != def.bg.r || cfg.theme.bg.g != def.bg.g ||
            cfg.theme.bg.b != def.bg.b) {
            wprintf(L"FAIL: 默认主题背景色错误\n");
            return 1;
        }
        wprintf(L"默认主题 OK (bg=0x%02X%02X%02X)\n",
                static_cast<int>(cfg.theme.bg.r * 255),
                static_cast<int>(cfg.theme.bg.g * 255),
                static_cast<int>(cfg.theme.bg.b * 255));
    }

    // 测试 3：主题配置解析（V0.2.4）
    {
        const std::wstring path = dllDir + L"config.ini";
        FILE* f = _wfopen(path.c_str(), L"wb");
        if (f != nullptr) {
            const char* content =
                "theme_bg=F5F5F5\n"
                "theme_text=333333\n"
                "theme_highlight=0078D4\n"
                "theme_dim=999999\n"
                "theme_bad=XYZ\n";  // 非法 HEX → 回退默认
            fwrite(content, 1, strlen(content), f);
            fclose(f);
        }
        const taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
        const int r = static_cast<int>(cfg.theme.bg.r * 255);
        const int g = static_cast<int>(cfg.theme.bg.g * 255);
        const int b = static_cast<int>(cfg.theme.bg.b * 255);
        wprintf(L"theme_bg=%02X%02X%02X (期望 F5F5F5)\n", r, g, b);
        if (r != 0xF5 || g != 0xF5 || b != 0xF5) {
            wprintf(L"FAIL: theme_bg 解析错误\n");
            return 1;
        }
        const int tr = static_cast<int>(cfg.theme.text.r * 255);
        const int tg = static_cast<int>(cfg.theme.text.g * 255);
        const int tb = static_cast<int>(cfg.theme.text.b * 255);
        if (tr != 0x33 || tg != 0x33 || tb != 0x33) {
            wprintf(L"FAIL: theme_text 解析错误\n");
            return 1;
        }
        wprintf(L"主题解析 OK\n");
    }

    // 测试 4：应用级配置解析（V0.2.32 app_ascii/app_cn/app_inline）
    {
        const std::wstring path = dllDir + L"config.ini";
        FILE* f = _wfopen(path.c_str(), L"wb");
        if (f != nullptr) {
            const char* content =
                "app_ascii=cod.exe, CMD.EXE\n"
                "app_cn=notepad.exe\n"
                "app_inline=firefox.exe\n"
                "app_vim=nvim-qt.exe\n"
                "app_ascii=wechat.exe\n";  // 重复 key → 追加
            fwrite(content, 1, strlen(content), f);
            fclose(f);
        }
        const taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
        wprintf(L"app_ascii 数=%zu (期望 3)\n", cfg.app_ascii_list.size());
        if (cfg.app_ascii_list.size() != 3 ||
            cfg.app_ascii_list[0] != L"cod.exe" ||
            cfg.app_ascii_list[1] != L"cmd.exe" ||   // 大小写归一
            cfg.app_ascii_list[2] != L"wechat.exe") {
            wprintf(L"FAIL: app_ascii 解析错误\n");
            return 1;
        }
        wprintf(L"app_cn 数=%zu (期望 1)\n", cfg.app_cn_list.size());
        if (cfg.app_cn_list.size() != 1 || cfg.app_cn_list[0] != L"notepad.exe") {
            wprintf(L"FAIL: app_cn 解析错误\n");
            return 1;
        }
        wprintf(L"app_inline 数=%zu (期望 1)\n", cfg.app_inline_list.size());
        if (cfg.app_inline_list.size() != 1 || cfg.app_inline_list[0] != L"firefox.exe") {
            wprintf(L"FAIL: app_inline 解析错误\n");
            return 1;
        }
        wprintf(L"app_vim 数=%zu (期望 1)\n", cfg.app_vim_list.size());
        if (cfg.app_vim_list.size() != 1 || cfg.app_vim_list[0] != L"nvim-qt.exe") {
            wprintf(L"FAIL: app_vim 解析错误\n");
            return 1;
        }
        wprintf(L"应用级配置解析 OK\n");
    }

    // 翻页附加键（0.1.66）：key_page_extra 逗号分隔解析
    {
        const std::wstring path = dllDir + L"config.ini";
        FILE* f = _wfopen(path.c_str(), L"wb");
        if (f != nullptr) {
            const char* content = "key_page_extra=minus_equal,numpad\n";
            fwrite(content, 1, strlen(content), f);
            fclose(f);
        }
        const taishen::ImeConfig cfg = taishen::LoadConfig(dllDir);
        wprintf(L"key_page_extra: minus=%d numpad=%d brackets=%d comma=%d (期望 1/1/0/0)\n",
                cfg.keys.page_minus_equal ? 1 : 0, cfg.keys.page_numpad ? 1 : 0,
                cfg.keys.page_brackets ? 1 : 0, cfg.keys.page_comma_period ? 1 : 0);
        if (!cfg.keys.page_minus_equal || !cfg.keys.page_numpad ||
            cfg.keys.page_brackets || cfg.keys.page_comma_period) {
            wprintf(L"FAIL: key_page_extra 解析错误\n");
            return 1;
        }
        if (!cfg.use_server_render || !cfg.use_server_engine) {
            wprintf(L"FAIL: V2-1 未配置时 use_server_render/engine 默认应为 true\n");
            return 1;
        }
        // 已废弃键向后解析兼容：置 0 仍应可解析为 false（并写警告日志），无进程内回退实现
        FILE* fEsc = _wfopen(path.c_str(), L"ab");
        if (fEsc == nullptr) {
            wprintf(L"FAIL: 无法追加 use_server_* 兼容测试项\n");
            return 1;
        }
        fputs("use_server_engine=0\nuse_server_render=0\n", fEsc);
        fclose(fEsc);
        const taishen::ImeConfig cfgEscape = taishen::LoadConfig(dllDir);
        if (cfgEscape.use_server_engine || cfgEscape.use_server_render) {
            wprintf(L"FAIL: use_server_engine=0 / use_server_render=0 向后兼容解析失败\n");
            return 1;
        }
        // 显式置 1 及非法值回退默认（true）
        FILE* fRestore = _wfopen(path.c_str(), L"ab");
        if (fRestore == nullptr) {
            wprintf(L"FAIL: 无法追加 use_server_* 恢复测试项\n");
            return 1;
        }
        fputs("use_server_engine=1\nuse_server_render=invalid\n", fRestore);
        fclose(fRestore);
        const taishen::ImeConfig cfgRemote = taishen::LoadConfig(dllDir);
        if (!cfgRemote.use_server_engine || !cfgRemote.use_server_render) {
            wprintf(L"FAIL: use_server_*=1 或非法值回退默认 true 解析错误\n");
            return 1;
        }
        DeleteFileW(path.c_str());
    }

    // 测试 5：Q2.1 模糊音默认全关 + 9 组独立开关 + 向后兼容 + Save/Load 往返
    {
        const std::wstring missingDir = L"C:\\test\\missing\\";
        const taishen::ImeConfig def = taishen::LoadConfig(missingDir);
        if (def.fuzzy_enabled || def.FuzzyMask() != 0) {
            wprintf(L"FAIL: Q2.1 默认 fuzzy_enabled 应为 false 且 FuzzyMask()==0\n");
            return 1;
        }

        const std::wstring path = dllDir + L"config.ini";
        auto writeIni = [&path](const char* text) {
            FILE* fp = _wfopen(path.c_str(), L"wb");
            if (fp != nullptr) {
                fwrite(text, 1, strlen(text), fp);
                fclose(fp);
            }
        };

        // 旧配置仅有 fuzzy=1 → 展开为 9 组全开
        writeIni("fuzzy=1\n");
        const taishen::ImeConfig legacyOn = taishen::LoadConfig(dllDir);
        if (!legacyOn.fuzzy_enabled || legacyOn.FuzzyMask() != taishen::kFuzzyAll) {
            wprintf(L"FAIL: 旧配置 fuzzy=1 应展开为 kFuzzyAll\n");
            return 1;
        }

        // 只配分项键且未写 fuzzy → 自动点亮总开关，只开指定两组
        writeIni("fuzzy_z_zh=1\nfuzzy_an_ang=1\n");
        const taishen::ImeConfig partial = taishen::LoadConfig(dllDir);
        if (!partial.fuzzy_enabled ||
            partial.FuzzyMask() != (taishen::kFuzzyZ_ZH | taishen::kFuzzyAN_ANG)) {
            wprintf(L"FAIL: 单独配置 fuzzy_z_zh/an_ang 未正确聚合掩码\n");
            return 1;
        }

        // 显式 fuzzy=0 + fuzzy_z_zh=1 → 总开关保持关，同时保留分组勾选状态
        writeIni("fuzzy=0\nfuzzy_z_zh=1\n");
        const taishen::ImeConfig muted = taishen::LoadConfig(dllDir);
        if (muted.fuzzy_enabled || !muted.fuzzy_z_zh ||
            muted.FuzzyMask() != taishen::kFuzzyZ_ZH) {
            wprintf(L"FAIL: 显式 fuzzy=0 不应被分项开关覆盖\n");
            return 1;
        }

        // SaveConfig -> LoadConfig 10 键往返一致性
        taishen::ImeConfig saved;
        saved.fuzzy_enabled = true;
        saved.fuzzy_c_ch = true;
        saved.fuzzy_en_eng = true;
        saved.fuzzy_r_l = true;
        if (!taishen::SaveConfig(dllDir, saved)) {
            wprintf(L"FAIL: SaveConfig 写入模糊音配置失败\n");
            return 1;
        }
        const taishen::ImeConfig reloaded = taishen::LoadConfig(dllDir);
        const uint32_t expectedMask =
            taishen::kFuzzyC_CH | taishen::kFuzzyEN_ENG | taishen::kFuzzyR_L;
        if (!reloaded.fuzzy_enabled || reloaded.FuzzyMask() != expectedMask) {
            wprintf(L"FAIL: SaveConfig/LoadConfig 模糊音 9 组往返不一致\n");
            return 1;
        }
        DeleteFileW(path.c_str());
        wprintf(L"Q2.1 模糊音 9 组配置测试 OK\n");
    }

    // 测试 6：Q2.2 竖排候选 / 恢复默认保留 app_* / 迁移预设
    {
        const std::wstring path = dllDir + L"config.ini";
        const std::wstring missingDir = L"C:\\test\\missing\\";
        const taishen::ImeConfig def = taishen::LoadConfig(missingDir);
        if (def.vertical_candidates) {
            wprintf(L"FAIL: Q2.2 默认 vertical_candidates 应为 false\n");
            return 1;
        }

        // 6.1 vertical_candidates SaveConfig/LoadConfig 往返 + candidate_layout=vertical 别名
        taishen::ImeConfig vcfg;
        vcfg.vertical_candidates = true;
        if (!taishen::SaveConfig(dllDir, vcfg)) {
            wprintf(L"FAIL: SaveConfig vertical_candidates 失败\n");
            return 1;
        }
        const taishen::ImeConfig vreloaded = taishen::LoadConfig(dllDir);
        if (!vreloaded.vertical_candidates) {
            wprintf(L"FAIL: vertical_candidates Save/Load 往返失败\n");
            return 1;
        }
        FILE* fpAlias = _wfopen(path.c_str(), L"wb");
        if (fpAlias != nullptr) {
            const char* aliasIni = "candidate_layout=vertical\n";
            fwrite(aliasIni, 1, strlen(aliasIni), fpAlias);
            fclose(fpAlias);
        }
        if (!taishen::LoadConfig(dllDir).vertical_candidates) {
            wprintf(L"FAIL: candidate_layout=vertical 别名解析失败\n");
            return 1;
        }
        DeleteFileW(path.c_str());

        // 6.2 ResetConfigToDefaultsPreservingApps：非应用项全重置 + 7 项 app_* 完整保留
        taishen::ImeConfig dirty;
        dirty.candidate_count = 9;
        dirty.vertical_candidates = true;
        dirty.fuzzy_enabled = true;
        dirty.fuzzy_z_zh = true;
        dirty.theme_mode = 2;
        dirty.keys.page_comma_period = true;
        dirty.app_ascii_list = { L"code.exe", L"cmd.exe" };
        dirty.app_cn_list = { L"notepad.exe" };
        dirty.app_inline_list = { L"firefox.exe" };
        dirty.app_no_inline_list = { L"wow.exe" };
        dirty.app_vim_list = { L"nvim-qt.exe" };
        dirty.app_self_draw_list = { L"game.exe" };
        dirty.app_no_self_draw_list = { L"wechat.exe" };

        const taishen::ImeConfig reset = taishen::ResetConfigToDefaultsPreservingApps(dirty);
        if (reset.candidate_count != 7 || reset.vertical_candidates ||
            reset.fuzzy_enabled || reset.fuzzy_z_zh || reset.theme_mode != 0 ||
            reset.keys.page_comma_period) {
            wprintf(L"FAIL: ResetConfigToDefaultsPreservingApps 未把非应用设置重置回默认\n");
            return 1;
        }
        if (reset.app_ascii_list != dirty.app_ascii_list ||
            reset.app_cn_list != dirty.app_cn_list ||
            reset.app_inline_list != dirty.app_inline_list ||
            reset.app_no_inline_list != dirty.app_no_inline_list ||
            reset.app_vim_list != dirty.app_vim_list ||
            reset.app_self_draw_list != dirty.app_self_draw_list ||
            reset.app_no_self_draw_list != dirty.app_no_self_draw_list) {
            wprintf(L"FAIL: ResetConfigToDefaultsPreservingApps 误清了 app_* 列表\n");
            return 1;
        }

        // 6.3 ApplyMigrationPreset：逐一验证 4 个预设且不覆盖 app_*/user_dict_path/theme_mode
        auto checkPreset = [&](taishen::MigrationPreset preset) -> taishen::ImeConfig {
            taishen::ImeConfig c = dirty;
            c.user_dict_path = L"custom_user.db";
            taishen::ApplyMigrationPreset(c, preset);
            if (c.app_ascii_list != dirty.app_ascii_list ||
                c.app_vim_list != dirty.app_vim_list ||
                c.app_no_self_draw_list != dirty.app_no_self_draw_list ||
                c.user_dict_path != L"custom_user.db" ||
                c.theme_mode != 2) {
                wprintf(L"FAIL: ApplyMigrationPreset 意外修改了 app_*/user_dict_path/theme_mode\n");
                exit(1);
            }
            return c;
        };

        const taishen::ImeConfig pDef = checkPreset(taishen::MigrationPreset::TaishenDefault);
        const taishen::ImeConfig pMs = checkPreset(taishen::MigrationPreset::MicrosoftPinyin);
        const taishen::ImeConfig pSg = checkPreset(taishen::MigrationPreset::SogouPinyin);
        const taishen::ImeConfig pRime = checkPreset(taishen::MigrationPreset::RimeWeasel);

        if (pDef.vertical_candidates || !pDef.inline_preedit || pDef.keys.page_comma_period) {
            wprintf(L"FAIL: TaishenDefault 预设参数异常\n");
            return 1;
        }
        if (pMs.vertical_candidates || !pMs.inline_preedit || pMs.shuangpin_scheme != "mspy") {
            wprintf(L"FAIL: MicrosoftPinyin 预设参数异常\n");
            return 1;
        }
        if (pSg.vertical_candidates || pSg.inline_preedit || !pSg.keys.page_comma_period ||
            pSg.shuangpin_scheme != "sogou" || !pSg.emoji_enabled) {
            wprintf(L"FAIL: SogouPinyin 预设参数异常\n");
            return 1;
        }
        if (!pRime.vertical_candidates || !pRime.inline_preedit || !pRime.keys.page_brackets ||
            pRime.shuangpin_scheme != "flypy") {
            wprintf(L"FAIL: RimeWeasel 预设参数异常\n");
            return 1;
        }
        wprintf(L"Q2.2 竖排/恢复默认/迁移预设配置测试 OK\n");
    }

    // 测试 6.5（P1-4）：SaveConfig 保留未知键与用户注释
    {
        const std::wstring path = dllDir + L"config.ini";
        FILE* seed = _wfopen(path.c_str(), L"wb");
        if (seed == nullptr) {
            wprintf(L"FAIL: 无法写入未知键测试样本\n");
            return 1;
        }
        const char* content =
            "# 用户自定义注释\n"
            "foo_bar=123\n"
            "settings_ui=nsh\n"
            "candidate_count=3\n";
        fwrite(content, 1, strlen(content), seed);
        fclose(seed);

        taishen::ImeConfig cfg;
        cfg.candidate_count = 9;
        if (!taishen::SaveConfig(dllDir, cfg)) {
            wprintf(L"FAIL: SaveConfig 未知键保留用例写入失败\n");
            return 1;
        }

        FILE* read = _wfopen(path.c_str(), L"rb");
        if (read == nullptr) {
            wprintf(L"FAIL: 无法读取 SaveConfig 输出\n");
            return 1;
        }
        std::string saved;
        char chunk[512];
        size_t n = 0;
        while ((n = fread(chunk, 1, sizeof(chunk), read)) > 0) {
            saved.append(chunk, n);
        }
        fclose(read);

        if (saved.find("foo_bar=123") == std::string::npos) {
            wprintf(L"FAIL: SaveConfig 丢弃了未知键 foo_bar\n");
            return 1;
        }
        if (saved.find("settings_ui=nsh") == std::string::npos) {
            wprintf(L"FAIL: SaveConfig 丢弃了 settings_ui\n");
            return 1;
        }
        if (saved.find("# 用户自定义注释") == std::string::npos) {
            wprintf(L"FAIL: SaveConfig 丢弃了用户注释\n");
            return 1;
        }
        if (saved.find("candidate_count=9") == std::string::npos) {
            wprintf(L"FAIL: SaveConfig 未写入新值 candidate_count=9\n");
            return 1;
        }
        const size_t first = saved.find("candidate_count=");
        if (first != std::string::npos &&
            saved.find("candidate_count=", first + 1) != std::string::npos) {
            wprintf(L"FAIL: SaveConfig 重复写出 candidate_count\n");
            return 1;
        }
        DeleteFileW(path.c_str());
        wprintf(L"P1-4 SaveConfig 未知键保留测试 OK\n");
    }

    // 测试 7：Q3.2 %ProgramFiles% 只读安装目录配置重定向与热重载切换
    {
        auto createDirTree = [](const std::wstring& dir) {
            CreateDirectoryW(dir.c_str(), nullptr);
        };
        auto writeTextFile = [](const std::wstring& filePath, const char* text) {
            FILE* fp = _wfopen(filePath.c_str(), L"wb");
            if (fp != nullptr) {
                fwrite(text, 1, strlen(text), fp);
                fclose(fp);
            }
        };
        auto removeDirRecursive = [](auto&& self, const std::wstring& dir) -> void {
            WIN32_FIND_DATAW fd{};
            HANDLE hFind = FindFirstFileW((dir + L"\\*").c_str(), &fd);
            if (hFind != INVALID_HANDLE_VALUE) {
                do {
                    if (wcscmp(fd.cFileName, L".") == 0 || wcscmp(fd.cFileName, L"..") == 0) {
                        continue;
                    }
                    const std::wstring child = dir + L"\\" + fd.cFileName;
                    if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
                        self(self, child);
                    } else {
                        DeleteFileW(child.c_str());
                    }
                } while (FindNextFileW(hFind, &fd));
                FindClose(hFind);
            }
            RemoveDirectoryW(dir.c_str());
        };

        wchar_t tempBuf[MAX_PATH] = {0};
        const DWORD tlen = GetTempPathW(MAX_PATH, tempBuf);
        if (tlen == 0 || tlen >= MAX_PATH) {
            wprintf(L"FAIL: 无法获取 TEMP 目录\n");
            return 1;
        }
        const std::wstring base =
            std::wstring(tempBuf, tlen) + L"taishen_q32_cfg_test_" +
            std::to_wstring(GetCurrentProcessId());
        removeDirRecursive(removeDirRecursive, base);

        const std::wstring pfRoot = base + L"\\pf";
        const std::wstring pfInstall = pfRoot + L"\\TaishenIME\\";
        const std::wstring pf86Root = base + L"\\pf86";
        const std::wstring pf86Install = pf86Root + L"\\TaishenIME\\";
        const std::wstring appDataRoot = base + L"\\appdata";
        const std::wstring userCfgDir = appDataRoot + L"\\taishen-ime";
        const std::wstring localRoot = base + L"\\localappdata";
        const std::wstring legacyCfgDir = localRoot + L"\\TaishenIME";
        const std::wstring portableDir = base + L"\\portable\\";

        createDirTree(base);
        createDirTree(pfRoot);
        createDirTree(pfRoot + L"\\TaishenIME");
        createDirTree(pf86Root);
        createDirTree(pf86Root + L"\\TaishenIME");
        createDirTree(appDataRoot);
        createDirTree(userCfgDir);
        createDirTree(localRoot);
        createDirTree(legacyCfgDir);
        createDirTree(base + L"\\portable");

        // 7.1 IsProtectedInstallDir：验证系统 ProgramFiles 与 ProgramFiles(x86)（含大小写、正斜杠）
        wchar_t envBuf[MAX_PATH] = {0};
        DWORD envLen = GetEnvironmentVariableW(L"ProgramW6432", envBuf, MAX_PATH);
        if (envLen == 0 || envLen >= MAX_PATH) {
            envLen = GetEnvironmentVariableW(L"ProgramFiles", envBuf, MAX_PATH);
        }
        if (envLen > 0 && envLen < MAX_PATH) {
            std::wstring realPf = std::wstring(envBuf, envLen) + L"\\TaishenIME\\";
            if (!taishen::IsProtectedInstallDir(realPf)) {
                wprintf(L"FAIL: IsProtectedInstallDir 应对 %ls 返回 true\n", realPf.c_str());
                return 1;
            }
            for (wchar_t& ch : realPf) {
                if (ch == L'\\') ch = L'/';
                else ch = static_cast<wchar_t>(towlower(ch));
            }
            if (!taishen::IsProtectedInstallDir(realPf)) {
                wprintf(L"FAIL: IsProtectedInstallDir 小写+正斜杠失败\n");
                return 1;
            }
        }
        envLen = GetEnvironmentVariableW(L"ProgramFiles(x86)", envBuf, MAX_PATH);
        if (envLen > 0 && envLen < MAX_PATH) {
            const std::wstring realPf86 = std::wstring(envBuf, envLen) + L"\\TaishenIME\\";
            if (!taishen::IsProtectedInstallDir(realPf86)) {
                wprintf(L"FAIL: IsProtectedInstallDir 应对 x86 ProgramFiles 返回 true\n");
                return 1;
            }
        }
        if (taishen::IsProtectedInstallDir(portableDir) ||
            taishen::IsProtectedInstallDir(legacyCfgDir + L"\\")) {
            wprintf(L"FAIL: 非受保护目录不应被判定为受保护安装目录\n");
            return 1;
        }

        // 7.2 ResolveConfigPathEx 4 级优先级 & AppContainer / Portable 分支
        const std::wstring instIni = pfInstall + L"config.ini";
        const std::wstring legacyIni = legacyCfgDir + L"\\config.ini";
        const std::wstring userIni = userCfgDir + L"\\config.ini";
        const std::wstring portableIni = portableDir + L"config.ini";

        // 均不存在 → 默认指向 %APPDATA%\taishen-ime\config.ini
        if (taishen::ResolveConfigPathEx(pfInstall, pfRoot, pf86Root, appDataRoot, localRoot, false) != userIni) {
            wprintf(L"FAIL: 全缺失时应默认指向 %%APPDATA%%\\taishen-ime\\config.ini\n");
            return 1;
        }
        // 仅 %ProgramFiles%\config.ini 存在 → 读模板
        writeTextFile(instIni, "candidate_count=5\n");
        if (taishen::ResolveConfigPathEx(pfInstall, pfRoot, pf86Root, appDataRoot, localRoot, false) != instIni) {
            wprintf(L"FAIL: 仅存在安装模板时应读安装模板\n");
            return 1;
        }
        // 迁移过渡：%LOCALAPPDATA%\TaishenIME\config.ini 优先于安装模板
        writeTextFile(legacyIni, "candidate_count=7\n");
        if (taishen::ResolveConfigPathEx(pfInstall, pfRoot, pf86Root, appDataRoot, localRoot, false) != legacyIni) {
            wprintf(L"FAIL: 存在历史 LOCALAPPDATA 配置时应优先读取\n");
            return 1;
        }
        // 最高优先级：%APPDATA%\taishen-ime\config.ini 优先于一切
        writeTextFile(userIni, "candidate_count=8\n");
        if (taishen::ResolveConfigPathEx(pfInstall, pfRoot, pf86Root, appDataRoot, localRoot, false) != userIni ||
            taishen::ResolveConfigPathEx(pf86Install, pfRoot, pf86Root, appDataRoot, localRoot, false) != userIni) {
            wprintf(L"FAIL: 存在 APPDATA 配置时应最高优先读取\n");
            return 1;
        }
        // AppContainer 容器进程：忽略 %APPDATA%，读安装目录只读模板
        if (taishen::ResolveConfigPathEx(pfInstall, pfRoot, pf86Root, appDataRoot, localRoot, true) != instIni) {
            wprintf(L"FAIL: AppContainer 应只读安装目录模板\n");
            return 1;
        }
        // 便携/开发目录：恒读写同目录 config.ini
        if (taishen::ResolveConfigPathEx(portableDir, pfRoot, pf86Root, appDataRoot, localRoot, false) != portableIni) {
            wprintf(L"FAIL: 便携目录应读写同目录 config.ini\n");
            return 1;
        }

        // 7.3 ResolveConfigWritePathEx
        if (taishen::ResolveConfigWritePathEx(pfInstall, pfRoot, pf86Root, appDataRoot, false) != userIni ||
            !taishen::ResolveConfigWritePathEx(pfInstall, pfRoot, pf86Root, appDataRoot, true).empty() ||
            taishen::ResolveConfigWritePathEx(portableDir, pfRoot, pf86Root, appDataRoot, false) != portableIni) {
            wprintf(L"FAIL: ResolveConfigWritePathEx 返回不符合预期\n");
            return 1;
        }

        // 7.4 CheckConfigFileChanged：首次基准 → 同时间戳不触发 → 更新内容后触发
        writeTextFile(portableIni, "candidate_count=5\n");
        std::wstring trackedPath;
        FILETIME trackedMtime{};
        if (!taishen::CheckConfigFileChanged(portableDir, trackedPath, trackedMtime) ||
            trackedPath != portableIni) {
            wprintf(L"FAIL: CheckConfigFileChanged 首次探测应返回 true\n");
            return 1;
        }
        if (taishen::CheckConfigFileChanged(portableDir, trackedPath, trackedMtime)) {
            wprintf(L"FAIL: 文件未变时 CheckConfigFileChanged 不应误触发\n");
            return 1;
        }
        Sleep(20);
        FILETIME bumped = trackedMtime;
        ULARGE_INTEGER uli{};
        uli.LowPart = bumped.dwLowDateTime;
        uli.HighPart = bumped.dwHighDateTime;
        uli.QuadPart += 20000000ULL; // +2s，绕过文件系统时间粒度误差
        bumped.dwLowDateTime = uli.LowPart;
        bumped.dwHighDateTime = uli.HighPart;
        HANDLE hCfg = CreateFileW(portableIni.c_str(), FILE_WRITE_ATTRIBUTES,
                                  FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
                                  OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (hCfg != INVALID_HANDLE_VALUE) {
            SetFileTime(hCfg, nullptr, nullptr, &bumped);
            CloseHandle(hCfg);
        }
        if (!taishen::CheckConfigFileChanged(portableDir, trackedPath, trackedMtime)) {
            wprintf(L"FAIL: mtime 更新后 CheckConfigFileChanged 应返回 true\n");
            return 1;
        }

        removeDirRecursive(removeDirRecursive, base);
        wprintf(L"Q3.2 ProgramFiles 配置重定向与热重载测试 OK\n");
    }

    wprintf(L"ALL TESTS PASSED\n");
    return 0;
}
