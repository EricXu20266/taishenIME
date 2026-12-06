/// 中英文切换冒烟测试 — 独立 exe
///
/// 验证：
///   1. Ctrl+Space 切换模式
///   2. 英文模式下字母直通 committed
///   3. 中文模式下字母累积拼音
/// 返回 0 = 通过。

#include <windows.h>
#include <cstdio>
#include <cwchar>
#include <string>

#include "tsf_keyevent.h"
#include "engine_bridge.h"
#include "interp_host.h"
#include "config_reader.h"
#include "app_state.h"

static void SetCtrlState(bool down)
{
    BYTE ks[256] = {0};
    GetKeyboardState(ks);
    const BYTE val = down ? 0x80 : 0x00;
    ks[VK_CONTROL] = val;
    ks[VK_LCONTROL] = val;
    SetKeyboardState(ks);
}

static void SetShiftState(bool down)
{
    BYTE ks[256] = {0};
    GetKeyboardState(ks);
    const BYTE val = down ? 0x80 : 0x00;
    ks[VK_SHIFT] = val;
    ks[VK_LSHIFT] = val;
    SetKeyboardState(ks);
}

static int TestRemoteKeyPolicy()
{
    // STEP13（S0.5-5）：校验 C++ EncodeEditStatePostcard 与 Rust taishen_server_encode_edit_state
    // 逐字节等价，并校验 Rust classify_ref（taishen_server_classify_sync）的核心策略（N11/Vim/中英文）。
    auto verifyPostcardParity = [](const taishen::EditStateCache& st, const char* label) -> bool {
        uint8_t cppBuf[taishen::kEditStateMaxBytes] = {0};
        const size_t cppLen = taishen::EncodeEditStatePostcard(st, cppBuf, sizeof(cppBuf));
        if (cppLen == 0) {
            printf("STEP13 FAIL(%s): EncodeEditStatePostcard returned 0\n", label);
            return false;
        }
        ServerEditStateC cSt{};
        cSt.buffer_utf8 = st.bufferUtf8.empty()
                              ? nullptr
                              : reinterpret_cast<const uint8_t*>(st.bufferUtf8.data());
        cSt.buffer_utf8_len = st.bufferUtf8.size();
        cSt.cursor = st.cursor;
        cSt.mode_bits = st.modeBits;
        cSt.special = st.special;
        cSt.semicolon_active = st.semicolonActive ? 1u : 0u;
        cSt.in_compose = st.inCompose ? 1u : 0u;
        cSt.page_len = st.pageLen;
        cSt.double_quote_open = st.doubleQuoteOpen ? 1u : 0u;
        cSt.single_quote_open = st.singleQuoteOpen ? 1u : 0u;
        cSt.after_digit = st.afterDigit ? 1u : 0u;
        cSt.page_cursor = st.pageCursor;
        cSt.memory_epoch = st.memoryEpoch;
        cSt.view_rev = st.viewRev;
        cSt.last_ts_ms = st.lastTsMs;

        uint8_t* rustPtr = nullptr;
        size_t rustLen = 0;
        if (taishen_server_encode_edit_state(&cSt, &rustPtr, &rustLen) != 0 || rustPtr == nullptr) {
            printf("STEP13 FAIL(%s): taishen_server_encode_edit_state failed\n", label);
            return false;
        }
        const bool same = (cppLen == rustLen) && (memcmp(cppBuf, rustPtr, cppLen) == 0);
        taishen_server_free_bytes(rustPtr, rustLen);
        if (!same) {
            printf("STEP13 FAIL(%s): postcard mismatch cppLen=%zu rustLen=%zu\n",
                   label, cppLen, rustLen);
            return false;
        }
        return true;
    };

    taishen::EditStateCache emptySt;
    if (!verifyPostcardParity(emptySt, "empty")) {
        return 1;
    }

    taishen::EditStateCache richSt;
    richSt.bufferUtf8 = "ni'hao";
    richSt.cursor = 4;
    richSt.SetAscii(false);
    richSt.SetAsciiPunct(false);
    richSt.SetFullWidth(true);
    richSt.SetTraditional(true);
    richSt.SetVimApp(true);
    richSt.special = taishen::kSpecialModeCalculator;
    richSt.semicolonActive = true;
    richSt.inCompose = true;
    richSt.pageLen = 7;
    richSt.doubleQuoteOpen = true;
    richSt.singleQuoteOpen = true;
    richSt.afterDigit = true;
    richSt.pageCursor = 300;
    richSt.memoryEpoch = 123456789ULL;
    richSt.viewRev = 9876543210ULL;
    richSt.lastTsMs = 42424242ULL;
    if (!verifyPostcardParity(richSt, "rich")) {
        return 1;
    }

    ServerClassifyConfigC cfg{};
    cfg.key_toggle_ascii_ctrl_space = 1;
    cfg.key_toggle_ascii_shift = 1;
    cfg.key_toggle_fullwidth = 1;
    cfg.key_toggle_punct = 1;
    cfg.key_toggle_traditional = 'F';
    cfg.page_minus_equal = 1;
    cfg.pair_punct = 1;

    auto evalSync = [&](const taishen::EditStateCache& st, uint32_t code,
                        uint32_t mods, uint32_t caps) -> uint8_t {
        uint8_t buf[taishen::kEditStateMaxBytes] = {0};
        const size_t n = taishen::EncodeEditStatePostcard(st, buf, sizeof(buf));
        return taishen_server_classify_sync(&cfg, buf, n, code, mods, caps, nullptr, 0, nullptr);
    };

    // 1) 中文模式下字母 'A' 应 EatAndStep(2)，英文模式下 'A' 应 Pass(0)
    taishen::EditStateCache cnSt;
    if (evalSync(cnSt, 'A', 0, taishen::kInterpCapsLower) != taishen::kKeyVerdictEatAndStep) {
        printf("STEP13 FAIL: CN mode 'A' expected EatAndStep(2)\n");
        return 1;
    }
    taishen::EditStateCache enSt;
    enSt.SetAscii(true);
    if (evalSync(enSt, 'A', 0, taishen::kInterpCapsLower) != taishen::kKeyVerdictPass) {
        printf("STEP13 FAIL: ASCII mode 'A' expected Pass(0)\n");
        return 1;
    }

    // 2) N11 安全/密码框：即便存在未完成拼音或按下 Ctrl+Space 也绝不吞键
    taishen::EditStateCache secSt;
    secSt.bufferUtf8 = "ni";
    secSt.cursor = 2;
    secSt.inCompose = true;
    secSt.pageLen = 5;
    secSt.SetSecure(true);
    const uint32_t probeVks[] = {
        'A', VK_SPACE, VK_RETURN, VK_BACK, '1', VK_OEM_COMMA, VK_SHIFT
    };
    for (const uint32_t vk : probeVks) {
        if (evalSync(secSt, vk, 0, taishen::kInterpCapsLower) != taishen::kKeyVerdictPass ||
            evalSync(secSt, vk, taishen::kInterpModCtrl, taishen::kInterpCapsLower) !=
                taishen::kKeyVerdictPass) {
            printf("STEP13 FAIL: N11 SECURE must never eat vk=%u\n", vk);
            return 1;
        }
    }

    // 3) Vim 透传：Esc / Ctrl+C / Ctrl+[ 一律 Pass(0)
    taishen::EditStateCache vimSt;
    vimSt.SetVimApp(true);
    if (evalSync(vimSt, VK_ESCAPE, 0, 0) != taishen::kKeyVerdictPass ||
        evalSync(vimSt, 'C', taishen::kInterpModCtrl, 0) != taishen::kKeyVerdictPass ||
        evalSync(vimSt, VK_OEM_4, taishen::kInterpModCtrl, 0) != taishen::kKeyVerdictPass) {
        printf("STEP13 FAIL: Vim passthrough keys must return Pass(0)\n");
        return 1;
    }

    printf("STEP13 OK EditState postcard byte-parity & Rust classify_ref policy (CN/EN/N11/Vim)\n");
    return 0;
}

int wmain(int argc, wchar_t** argv)
{
    {
        // 清空当前测试线程的 CapsLock 与修饰键映射（只作用于本进程线程队列，避免受宿主机键盘灯状态影响）
        BYTE ks[256] = {0};
        GetKeyboardState(ks);
        for (int k : {VK_CAPITAL, VK_SHIFT, VK_LSHIFT, VK_RSHIFT,
                      VK_CONTROL, VK_LCONTROL, VK_RCONTROL,
                      VK_MENU, VK_LMENU, VK_RMENU}) {
            ks[k] = 0;
        }
        SetKeyboardState(ks);
    }
    if (argc > 1 && wcscmp(argv[1], L"--remote-policy") == 0) {
        return TestRemoteKeyPolicy();
    }
    engine_init(nullptr);
    engine_set_candidate_count(9);

    // 初始中文模式
    if (engine_get_ascii_mode() != 0) {
        printf("STEP1 FAIL: initial ascii_mode=%d\n", engine_get_ascii_mode());
        return 1;
    }
    printf("STEP1 OK initial chinese mode\n");

    // 中文模式：字母累积拼音
    {
        taishen::KeyEventResult r;
        const bool eat = taishen::HandleKeyDown('N', 0, r);
        if (!eat || !r.state_changed) {
            printf("STEP2 FAIL: chinese letter not eaten, eat=%d changed=%d\n", eat, r.state_changed);
            return 1;
        }
        char buf[64] = {0};
        engine_get_pinyin_str(buf, sizeof(buf));
        printf("STEP2 pinyin=%s\n", buf);
        if (strcmp(buf, "n") != 0) {
            printf("STEP2 FAIL: pinyin accumulate wrong: %s\n", buf);
            return 1;
        }
    }

    // Ctrl+Space 切换（模拟 Ctrl 按下）
    {
        SetCtrlState(true);
        taishen::KeyEventResult r;
        const bool eat = taishen::HandleKeyDown(VK_SPACE, 0, r);
        SetCtrlState(false);
        printf("STEP3 ctrl+space: eat=%d ascii=%d\n", eat, engine_get_ascii_mode());
        if (!eat || engine_get_ascii_mode() != 1) {
            printf("STEP3 FAIL: ctrl+space should switch to english\n");
            return 1;
        }
        printf("STEP3 OK switched to english\n");
    }

    // 英文模式：字母直通（0.1.15 契约：透传给应用，不吞键、不 committed）
    // 修复历史：旧版走 committed 提交但无组合时 CommitComposition 不写文本 → 字母丢失。
    // 透传是输入法英文模式的业界标准——应用直接接收按键上屏。
    {
        taishen::KeyEventResult r;
        const bool eat = taishen::HandleKeyDown('A', 0, r);
        printf("STEP4 english letter: eat=%d committed=%ls changed=%d\n", eat, r.committed.c_str(), r.state_changed);
        if (eat || !r.committed.empty() || r.state_changed) {
            printf("STEP4 FAIL: english letter should pass through (not eaten, no commit)\n");
            return 1;
        }
        // 拼音不累积
        char buf[64] = {0};
        engine_get_pinyin_str(buf, sizeof(buf));
        if (strcmp(buf, "") != 0) {
            printf("STEP4 FAIL: english mode should not accumulate pinyin: %s\n", buf);
            return 1;
        }
        printf("STEP4 OK passed through\n");
    }

    // 再 Ctrl+Space 切回中文
    {
        SetCtrlState(true);
        taishen::KeyEventResult r;
        taishen::HandleKeyDown(VK_SPACE, 0, r);
        SetCtrlState(false);
        printf("STEP5 switch back: ascii=%d\n", engine_get_ascii_mode());
        if (engine_get_ascii_mode() != 0) {
            printf("STEP5 FAIL: should switch back to chinese\n");
            return 1;
        }
        printf("STEP5 OK back to chinese\n");
    }

    // 多行展开/收起（0.2.14）：↓ 展开请求 / ↑ 收起请求
    {
        engine_process_key('z');
        engine_process_key('h');  // 有候选
        taishen::KeyEventResult r;
        const bool eatDown = taishen::HandleKeyDown(VK_DOWN, 0, r);
        printf("STEP6 down: eat=%d multirow=%d\n", eatDown, r.multirow_requested);
        if (!eatDown || !r.multirow_requested) {
            printf("STEP6 FAIL: down should request multirow expand\n");
            return 1;
        }
        taishen::KeyEventResult r2;
        const bool eatUp = taishen::HandleKeyDown(VK_UP, 0, r2);
        printf("STEP6 up: eat=%d multirow=%d collapse=%d\n", eatUp, r2.multirow_requested, r2.multirow_collapse);
        if (!eatUp || r2.multirow_requested || !r2.multirow_collapse) {
            printf("STEP6 FAIL: up should request multirow collapse\n");
            return 1;
        }
        // V0.3.x：新字母 → 自动复位多行（输入新词不再维持多列）
        taishen::KeyEventResult r3;
        taishen::HandleKeyDown('A', 0, r3);
        printf("STEP6 letter: collapse=%d\n", r3.multirow_collapse);
        if (!r3.multirow_collapse) {
            printf("STEP6 FAIL: new letter should reset multirow\n");
            return 1;
        }
        engine_reset();
        printf("STEP6 OK multirow toggle + auto-collapse\n");
    }

    // V0.2.36 vim_mode：vim 键透传（Esc / Ctrl+C / Ctrl+[），vimPassthrough 时强制不吞
    {
        if (!taishen::IsVimModeKey(VK_ESCAPE)) {
            printf("STEP7 FAIL: Esc should be vim key\n");
            return 1;
        }
        // 无 vim 模式：Esc 无候选时本来就透传（应用取消/退出插入）
        if (taishen::ShouldEatKey(VK_ESCAPE, false)) {
            printf("STEP7 FAIL: Esc should pass without vim mode\n");
            return 1;
        }
        // vim 模式：Esc 强制透传（vim 收到退出插入模式）
        if (taishen::ShouldEatKey(VK_ESCAPE, true)) {
            printf("STEP7 FAIL: Esc should pass in vim mode\n");
            return 1;
        }
        // Ctrl+C：V0.3.x 中文模式也透传（问题 2：Ctrl+C 复制等系统快捷键可用）；
        // vim 模式强制透传（IsVimModeKey 判定）
        SetCtrlState(true);
        const bool ctrlDown = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
        if (!ctrlDown || !taishen::IsVimModeKey('C')) {
            printf("STEP7 FAIL: Ctrl+C should be vim key (ctrl=%d)\n", ctrlDown);
            SetCtrlState(false);
            return 1;
        }
        if (!taishen::ShouldEatKey('C', false)) {
            printf("STEP7 OK: Ctrl+C passed through (system shortcut)\n");
        } else {
            printf("STEP7 FAIL: Ctrl+C should pass through without vim mode (chinese)\n");
            SetCtrlState(false);
            return 1;
        }
        if (taishen::ShouldEatKey('C', true)) {
            printf("STEP7 FAIL: Ctrl+C should pass in vim mode\n");
            SetCtrlState(false);
            return 1;
        }
        SetCtrlState(false);
        printf("STEP7 OK vim passthrough\n");
    }

    // 小键盘符号（0.1.52）：归一化不得丢掉 + / * 的 Shift 语义
    {
        // 中文模式：小键盘 + 应输出 '+'，不能输出 '='（原 bug）
        taishen::KeyEventResult rAdd;
        const bool eatAdd = taishen::HandleKeyDown(VK_OEM_PLUS, 0, rAdd, VK_ADD);
        printf("STEP8 keypad+: eat=%d committed=%ls\n", eatAdd, rAdd.committed.c_str());
        if (!eatAdd || rAdd.committed != L"+") {
            printf("STEP8 FAIL: keypad + should commit '+', got %ls\n",
                   rAdd.committed.c_str());
            return 1;
        }
        // 小键盘 * → '*'（归一化成 '8' 后不能变数字 8 或选第 8 个候选）
        taishen::KeyEventResult rMul;
        const bool eatMul = taishen::HandleKeyDown('8', 0, rMul, VK_MULTIPLY);
        printf("STEP8 keypad*: eat=%d committed=%ls\n", eatMul, rMul.committed.c_str());
        if (!eatMul || rMul.committed != L"*") {
            printf("STEP8 FAIL: keypad * should commit '*', got %ls\n",
                   rMul.committed.c_str());
            return 1;
        }
        // 小键盘 - → '-'
        taishen::KeyEventResult rSub;
        const bool eatSub = taishen::HandleKeyDown(VK_OEM_MINUS, 0, rSub, VK_SUBTRACT);
        printf("STEP8 keypad-: eat=%d committed=%ls\n", eatSub, rSub.committed.c_str());
        if (!eatSub || rSub.committed != L"-") {
            printf("STEP8 FAIL: keypad - should commit '-', got %ls\n",
                   rSub.committed.c_str());
            return 1;
        }
        // 小键盘数字不选词（候选存在时也透传给应用输出数字）
        if (taishen::ShouldEatKey('5', false, VK_NUMPAD5)) {
            printf("STEP8 FAIL: keypad 5 should not pick candidate\n");
            return 1;
        }
        taishen::KeyEventResult rNum;
        if (taishen::HandleKeyDown('5', 0, rNum, VK_NUMPAD5)) {
            printf("STEP8 FAIL: keypad 5 should pass through\n");
            return 1;
        }
        printf("STEP8 OK keypad symbols\n");
    }

    // 英文模式：小键盘 + / - 不参与翻页（有候选时也不吞键）
    {
        SetCtrlState(true);
        taishen::KeyEventResult r;
        taishen::HandleKeyDown(VK_SPACE, 0, r);
        SetCtrlState(false);
        if (engine_get_ascii_mode() != 1) {
            printf("STEP9 FAIL: should be english mode\n");
            return 1;
        }
        if (taishen::ShouldEatKey(VK_OEM_PLUS, false, VK_ADD) ||
            taishen::ShouldEatKey(VK_OEM_MINUS, false, VK_SUBTRACT)) {
            printf("STEP9 FAIL: keypad +/- should pass through in english mode\n");
            return 1;
        }
        printf("STEP9 OK keypad no paging in english mode\n");
    }

    // 翻页优先级（0.1.52）：勾选主键盘 +/− 后，有候选时翻页优先于标点
    {
        // 切回中文模式（STEP9 结束时是英文）
        SetCtrlState(true);
        taishen::KeyEventResult rs;
        taishen::HandleKeyDown(VK_SPACE, 0, rs);
        SetCtrlState(false);
        if (engine_get_ascii_mode() != 0) {
            printf("STEP10 FAIL: should be chinese mode\n");
            return 1;
        }
        engine_reset();
        const char* pinyin = "zhonggou";
        for (const char* p = pinyin; *p != 0; ++p) {
            engine_process_key(*p);
        }
        if (engine_get_candidate_count() <= 0) {
            printf("STEP10 FAIL: need candidates, got %d\n",
                   engine_get_candidate_count());
            return 1;
        }
        taishen::KeyBindingState kb = taishen::GetKeyBindings();
        kb.pageMinusEqual = true;
        taishen::SetKeyBindings(kb);
        // 测试内置词库候选不足一页，无法断言真实换页；
        // 断言「进入翻页分支」：吞键且不提交标点（区别于未勾选时输出 '='）
        taishen::KeyEventResult rPage;
        const bool eatPage = taishen::HandleKeyDown(VK_OEM_PLUS, 0, rPage);
        printf("STEP10 page: eat=%d committed=%ls\n", eatPage,
               rPage.committed.c_str());
        if (!eatPage || !rPage.committed.empty()) {
            printf("STEP10 FAIL: + should hit page branch when pageMinusEqual on\n");
            return 1;
        }
        // 关闭后 + 恢复标点语义（输出 '='）
        kb.pageMinusEqual = false;
        taishen::SetKeyBindings(kb);
        taishen::KeyEventResult rPunct;
        const bool eatPunct = taishen::HandleKeyDown(VK_OEM_PLUS, 0, rPunct);
        printf("STEP10 kb.minus=%d eat=%d len=%d\n",
               (int)taishen::GetKeyBindings().pageMinusEqual, (int)eatPunct,
               (int)rPunct.committed.size());
        // 未勾选翻页：+ 恢复标点语义，末字符必须是 '='
        // （有候选时先上屏默认候选再接 '='，与既有标点行为一致）
        if (!eatPunct || rPunct.committed.empty() ||
            rPunct.committed.back() != L'=') {
            printf("STEP10 FAIL: + should commit '=' when paging off\n");
            return 1;
        }
        engine_reset();
        printf("STEP10 OK page key priority\n");
    }

    // 输入进行中的数字键：候选越界必须吞键（bug 复现：组词翻页到末页后按
    // 数字选字，数字透传给宿主被写进组合串，出现「12」这类无来源数字）
    {
        if (engine_get_ascii_mode() != 0) {
            SetCtrlState(true);
            taishen::KeyEventResult rs;
            taishen::HandleKeyDown(VK_SPACE, 0, rs);
            SetCtrlState(false);
        }
        // 场景 A：有拼音、候选不足 9 个 → 按 9 越界，必须吞且不提交
        engine_reset();
        for (const char* p = "vvvvv"; *p != 0; ++p) {
            engine_process_key(*p);
        }
        const int count = engine_get_candidate_count();
        const int pinyinLen = engine_get_pinyin_str(nullptr, 0);
        printf("STEP11 state: cands=%d pinyin_len=%d\n", count, pinyinLen);
        if (pinyinLen <= 1) {
            printf("STEP11 FAIL: setup pinyin failed\n");
            return 1;
        }
        if (count < 9) {
            if (!taishen::ShouldEatKey('9', false, '9')) {
                printf("STEP11 FAIL: out-of-range digit should be eaten while input active\n");
                return 1;
            }
            taishen::KeyEventResult r;
            const bool eat = taishen::HandleKeyDown('9', 0, r);
            printf("STEP11 out-of-range 9: eat=%d committed=%ls\n", (int)eat,
                   r.committed.c_str());
            if (!eat || !r.committed.empty()) {
                printf("STEP11 FAIL: out-of-range digit leaked to host\n");
                return 1;
            }
            // 引擎状态不被破坏：拼音仍在，可以继续输入
            if (engine_get_pinyin_str(nullptr, 0) <= 1) {
                printf("STEP11 FAIL: pinyin should stay after ignored digit\n");
                return 1;
            }
        }
        // 场景 B（回归）：无拼音无候选时数字仍透传，不影响正常输入数字
        engine_reset();
        taishen::KeyEventResult rPlain;
        const bool eatPlain = taishen::HandleKeyDown('5', 0, rPlain);
        printf("STEP11 idle digit: eat=%d\n", (int)eatPlain);
        if (eatPlain) {
            printf("STEP11 FAIL: digit without pinyin should pass through\n");
            return 1;
        }
        printf("STEP11 OK out-of-range digit eaten, idle digit passes\n");
    }

    // STEP12：组词全程翻页/选字不得带出数字（Eric 复现："多翻几页冒出 12"）
    // 完整模拟：输入多音节 → 反复翻页触发组词 → 数字选首字 → 继续翻页选字，
    // 每一步检查 committed / 拼音串里是否混入 ASCII 数字。
    {
        engine_reset();
        for (const char* p = "zhongguo"; *p != 0; ++p) {
            engine_process_key(*p);
        }
        printf("STEP12 setup: cands=%d pinyin_len=%d\n",
               engine_get_candidate_count(), engine_get_pinyin_str(nullptr, 0));

        auto hasDigit = [](const std::wstring& w) {
            for (wchar_t c : w) {
                if (c >= L'0' && c <= L'9') return true;
            }
            return false;
        };
        auto pinyinHasDigit = []() {
            const int need = engine_get_pinyin_str(nullptr, 0);
            if (need <= 1) return false;
            std::string py(static_cast<size_t>(need), '\0');
            engine_get_pinyin_str(py.data(), need);
            for (char c : py) {
                if (c >= '0' && c <= '9') return true;
            }
            return false;
        };

        // 打印组合串状态的小工具
        auto compRemain = []() {
            const int need = engine_compose_remaining(nullptr, 0);
            if (need <= 1) return std::string();
            std::string s(static_cast<size_t>(need), '\0');
            engine_compose_remaining(s.data(), need);
            return s;
        };
        auto compCur = []() {
            const int need = engine_compose_info(nullptr, 0);
            if (need <= 1) return std::string();
            std::string s(static_cast<size_t>(need), '\0');
            engine_compose_info(s.data(), need);
            return s;
        };
        auto compPrefix = []() {
            const int need = engine_compose_prefix(nullptr, 0);
            if (need <= 1) return std::string();
            std::string s(static_cast<size_t>(need), '\0');
            engine_compose_prefix(s.data(), need);
            return s;
        };

        bool leaked = false;
        // 第一段：不选字，连续翻页 8 次（跨过页边界与进组词阈值）
        for (int i = 0; i < 8; ++i) {
            taishen::KeyEventResult r;
            const bool eat = taishen::HandleKeyDown(VK_NEXT, 0, r);
            const bool eatTest = taishen::ShouldEatKey(VK_NEXT, false, VK_NEXT);
            if (hasDigit(r.committed)) leaked = true;
            printf("STEP12 page[%d] eat=%d eatTest=%d compose=%d page=%d cands=%d "
                   "committed_len=%zu cur=[%s] remain=[%s] pref=[%s]\n",
                   i, (int)eat, (int)eatTest, engine_in_compose(),
                   engine_get_current_page(), engine_get_candidate_count(),
                   r.committed.size(), compCur().c_str(), compRemain().c_str(),
                   compPrefix().c_str());
        }
        // 第二段：核心断言——组词首位必须是单字；按 1 后组词必须继续。
        // 修复前的失败态：首位是吃掉全部剩余音节的整词，按 1 后 compose=0、
        // 拼音清空，后续数字全部透传宿主（正文冒出「12」）。
        {
            char first[128] = {0};
            engine_get_candidate_at(0, first, sizeof(first));
            const int firstChars =
                MultiByteToWideChar(CP_UTF8, 0, first, -1, nullptr, 0) - 1;
            printf("STEP12 compose first=[%s] chars=%d compose=%d\n", first,
                   firstChars, engine_in_compose());
            if (engine_in_compose() != 1) {
                printf("STEP12 FAIL: expected compose mode after 3 pages\n");
                return 1;
            }
            if (firstChars != 1) {
                printf("STEP12 FAIL: compose first candidate must be single char, "
                       "got [%s]\n", first);
                return 1;
            }
            taishen::KeyEventResult r;
            const bool eat = taishen::HandleKeyDown('1', 0, r);
            printf("STEP12 pick1 eat=%d compose=%d committed_len=%zu remain=[%s]\n",
                   (int)eat, engine_in_compose(), r.committed.size(),
                   compRemain().c_str());
            if (!eat || r.committed.size() != 1) {
                printf("STEP12 FAIL: picking first candidate should commit one char\n");
                return 1;
            }
            if (engine_in_compose() != 1) {
                printf("STEP12 FAIL: picking first char must keep compose alive "
                       "(this is the 12-digit root cause), compose=%d\n",
                       engine_in_compose());
                return 1;
            }
        }
        // 组词中按 0 与小键盘数字：不参与选词，但必须被吞（审计发现的透传路径）
        {
            const struct {
                int vk;
                int raw;
                const char* name;
            } digits[] = {{'0', '0', "main-0"}, {'5', VK_NUMPAD5, "numpad-5"}};
            for (const auto& d : digits) {
                taishen::KeyEventResult rd;
                const bool eatTest = taishen::ShouldEatKey(d.vk, false, d.raw);
                const bool eat = taishen::HandleKeyDown(d.vk, 0, rd, d.raw);
                printf("STEP12 digit %s eat=%d eatTest=%d compose=%d\n", d.name,
                       (int)eat, (int)eatTest, engine_in_compose());
                if (!eat || !eatTest) {
                    printf("STEP12 FAIL: %s must be eaten while composing\n", d.name);
                    return 1;
                }
            }
        }
        printf("STEP12 pinyin_has_digit=%d leaked=%d\n", (int)pinyinHasDigit(),
               (int)leaked);
        if (leaked) {
            printf("STEP12 FAIL: digit leaked during compose paging\n");
            return 1;
        }
        printf("STEP12 OK compose first is single char, digits swallowed\n");
    }

    // STEP14：S2.1 拼音中部插入与光标移动
    {
        engine_reset();
        engine_set_ascii_mode(0);
        for (const char* p = "NIHAO"; *p != 0; ++p) {
            taishen::KeyEventResult r;
            taishen::HandleKeyDown(*p, 0, r);
        }
        if (!taishen::ShouldEatKey(VK_LEFT, false, VK_LEFT) ||
            !taishen::ShouldEatKey(VK_RIGHT, false, VK_RIGHT) ||
            !taishen::ShouldEatKey(VK_HOME, false, VK_HOME) ||
            !taishen::ShouldEatKey(VK_END, false, VK_END)) {
            printf("STEP14 FAIL: arrow/Home/End must be eaten when pinyin active\n");
            return 1;
        }
        for (int i = 0; i < 2; ++i) {
            taishen::KeyEventResult rl;
            if (!taishen::HandleKeyDown(VK_LEFT, 0, rl)) {
                printf("STEP14 FAIL: VK_LEFT not handled\n");
                return 1;
            }
        }
        if (engine_get_cursor() != 3) {
            printf("STEP14 FAIL: expected cursor=3, got %d\n", engine_get_cursor());
            return 1;
        }
        taishen::KeyEventResult rx;
        taishen::HandleKeyDown('X', 0, rx);
        char pyBuf[64] = {0};
        engine_get_pinyin_str(pyBuf, sizeof(pyBuf));
        if (strcmp(pyBuf, "nihxao") != 0 || engine_get_cursor() != 4) {
            printf("STEP14 FAIL: expected nihxao cursor=4, got %s cursor=%d\n",
                   pyBuf, engine_get_cursor());
            return 1;
        }
        taishen::KeyEventResult rh;
        taishen::HandleKeyDown(VK_HOME, 0, rh);
        if (engine_get_cursor() != 0) {
            printf("STEP14 FAIL: VK_HOME expected cursor=0, got %d\n", engine_get_cursor());
            return 1;
        }
        taishen::KeyEventResult re;
        taishen::HandleKeyDown(VK_END, 0, re);
        if (engine_get_cursor() != 6) {
            printf("STEP14 FAIL: VK_END expected cursor=6, got %d\n", engine_get_cursor());
            return 1;
        }
        // Ctrl+Left 音节跳移（nihxao -> 退到上一音节边界）
        SetCtrlState(true);
        taishen::KeyEventResult rcl;
        const bool eatCtrlLeft = taishen::HandleKeyDown(VK_LEFT, 0, rcl);
        SetCtrlState(false);
        if (!eatCtrlLeft || engine_get_cursor() >= 6) {
            printf("STEP14 FAIL: Ctrl+Left expected cursor < 6, got eat=%d cursor=%d\n",
                   (int)eatCtrlLeft, engine_get_cursor());
            return 1;
        }
        engine_reset();
        printf("STEP14 OK mid-pinyin insert & cursor navigation\n");
    }

    // STEP15：S2.3 数字后标点半角上屏（, . :）、重入幂等性与连续场景 1.23.6. 6.2
    {
        engine_reset();
        engine_set_ascii_mode(0);
        engine_set_ascii_punct(0);
        taishen::g_lastCommitEndsWithDigit = false;

        // 模拟宿主 OnTestKeyDown -> OnKeyDown 流程（含 OnTestKeyDown 重复 3 次探测幂等）
        auto pressDotCommaColon = [&](int vk, bool shift, std::wstring& committed) -> bool {
            SetShiftState(shift);
            const bool eat1 = taishen::ShouldEatKey(vk, false, vk);
            const bool eat2 = taishen::ShouldEatKey(vk, false, vk);
            const bool eat3 = taishen::ShouldEatKey(vk, false, vk);
            if (!eat1 || !eat2 || !eat3) {
                SetShiftState(false);
                return false;
            }
            taishen::KeyEventResult r;
            const bool handled = taishen::HandleKeyDown(vk, 0, r, vk);
            SetShiftState(false);
            committed = r.committed;
            return handled;
        };

        // 重复 ShouldEatKey 不得过早清掉尾随数字状态（Chromium msctf 重入根因回归）
        taishen::UpdateDigitFollowOnPassthrough('3', '3', false, false, false);
        if (!taishen::g_lastCommitEndsWithDigit ||
            !taishen::ShouldEatKey(VK_OEM_PERIOD, false, VK_OEM_PERIOD) ||
            !taishen::ShouldEatKey(VK_OEM_PERIOD, false, VK_OEM_PERIOD) ||
            !taishen::ShouldEatKey(VK_OEM_PERIOD, false, VK_OEM_PERIOD) ||
            !taishen::g_lastCommitEndsWithDigit) {
            printf("STEP15 FAIL: ShouldEatKey on period must be eaten and idempotent\n");
            return 1;
        }
        // 纯修饰键与系统/IME/合成键（Shift / 0x15 / VK_PROCESSKEY / VK_PACKET / 0 / 0xFF）不得清除状态
        taishen::UpdateDigitFollowOnPassthrough(VK_SHIFT, VK_SHIFT, true, false, false);
        taishen::UpdateDigitFollowOnPassthrough(0x15, 0x15, false, false, false);
        taishen::UpdateDigitFollowOnPassthrough(VK_PROCESSKEY, VK_PROCESSKEY, false, false, false);
        taishen::UpdateDigitFollowOnPassthrough(VK_PACKET, VK_PACKET, false, false, false);
        taishen::UpdateDigitFollowOnPassthrough(0, 0, false, false, false);
        taishen::UpdateDigitFollowOnPassthrough(0xFF, 0xFF, false, false, false);
        if (!taishen::g_lastCommitEndsWithDigit ||
            !taishen::IsDigitFollowPunctKey(VK_OEM_PERIOD, false)) {
            printf("STEP15 FAIL: modifier/synthetic vk cleared state or '.' not matched\n");
            return 1;
        }
        // 连续输入 1.23.6. 6.2：每个数字后的点必须严格输出半角 '.'
        std::wstring seqOut;
        const char* seq = "1.23.6. 6.2";
        for (const char* p = seq; *p != 0; ++p) {
            if (*p >= '0' && *p <= '9') {
                if (taishen::ShouldEatKey(*p, false, *p)) {
                    printf("STEP15 FAIL: bare digit '%c' should passthrough\n", *p);
                    return 1;
                }
                taishen::UpdateDigitFollowOnPassthrough(*p, *p, false, false, false);
                seqOut.push_back(static_cast<wchar_t>(*p));
            } else if (*p == ' ') {
                if (taishen::ShouldEatKey(VK_SPACE, false, VK_SPACE)) {
                    printf("STEP15 FAIL: bare space should passthrough\n");
                    return 1;
                }
                taishen::UpdateDigitFollowOnPassthrough(VK_SPACE, VK_SPACE, false, false, false);
                seqOut.push_back(L' ');
            } else if (*p == '.') {
                std::wstring c;
                if (!pressDotCommaColon(VK_OEM_PERIOD, false, c) || c != L".") {
                    printf("STEP15 FAIL: dot in '%s' expected '.', got %ls\n",
                           seq, c.c_str());
                    return 1;
                }
                seqOut += c;
            }
        }
        if (seqOut != L"1.23.6. 6.2") {
            printf("STEP15 FAIL: sequence mismatch, got %ls\n", seqOut.c_str());
            return 1;
        }
        // 只跟随一次：第二个连续点恢复全角 '。'
        {
            taishen::UpdateDigitFollowOnPassthrough('1', '1', false, false, false);
            std::wstring c1, c2;
            if (!pressDotCommaColon(VK_OEM_PERIOD, false, c1) || c1 != L"." ||
                !pressDotCommaColon(VK_OEM_PERIOD, false, c2) || c2 != L"。") {
                printf("STEP15 FAIL: double dot expected '.' then '。', got %ls then %ls\n",
                       c1.c_str(), c2.c_str());
                return 1;
            }
        }
        // 1ni.：数字后先输入拼音选字，末尾句号恢复全角 '。'
        {
            taishen::UpdateDigitFollowOnPassthrough('1', '1', false, false, false);
            taishen::KeyEventResult rn, ri;
            taishen::HandleKeyDown('N', 0, rn);
            taishen::HandleKeyDown('I', 0, ri);
            std::wstring cNiDot;
            if (!pressDotCommaColon(VK_OEM_PERIOD, false, cNiDot) ||
                cNiDot.empty() || cNiDot.back() != L'。') {
                printf("STEP15 FAIL: 1ni. expected trailing '。', got %ls\n", cNiDot.c_str());
                return 1;
            }
            engine_reset();
        }
        // DigitFollowHalfWidthPunct 单一真源映射校验（P1-2：仅主/小键盘小数点保半角）
        const char* pDot = taishen::DigitFollowHalfWidthPunct(VK_OEM_PERIOD, false);
        const char* pDec = taishen::DigitFollowHalfWidthPunct(VK_DECIMAL, false);
        const char* pComma = taishen::DigitFollowHalfWidthPunct(VK_OEM_COMMA, false);
        const char* pColon = taishen::DigitFollowHalfWidthPunct(VK_OEM_1, true);
        if (pDot == nullptr || std::string(pDot) != "." ||
            pDec == nullptr || std::string(pDec) != "." ||
            pComma != nullptr || pColon != nullptr ||
            taishen::DigitFollowHalfWidthPunct(VK_OEM_PERIOD, true) != nullptr ||
            taishen::DigitFollowHalfWidthPunct(VK_OEM_1, false) != nullptr) {
            printf("STEP15 FAIL: DigitFollowHalfWidthPunct mapping mismatch\n");
            return 1;
        }
        // 非数字直通（例如空格）复位尾随状态，下一个 '.' 提交 '。'
        taishen::UpdateDigitFollowOnPassthrough('9', '9', false, false, false);
        taishen::UpdateDigitFollowOnPassthrough(VK_SPACE, VK_SPACE, false, false, false);
        std::wstring cFull;
        if (taishen::g_lastCommitEndsWithDigit ||
            !pressDotCommaColon(VK_OEM_PERIOD, false, cFull) || cFull != L"。") {
            printf("STEP15 FAIL: non-digit passthrough should reset state and commit '。'\n");
            return 1;
        }
        printf("STEP15 OK digit-followed half-width '.' & 1.23.6. 6.2\n");
    }

    // -----------------------------------------------------------------------
    // STEP16（P1-2）：数字后标点收敛——仅 '.' 保半角（主/小键盘一致），','/':'/'!'/'?' 全角中文
    // -----------------------------------------------------------------------
    {
        engine_reset();
        engine_set_ascii_mode(0);
        engine_set_ascii_punct(0);
        taishen::g_lastCommitEndsWithDigit = false;

        auto pressKey = [&](int rawVk, bool shift, std::wstring& outText) -> bool {
            const int effVk = taishen::NormalizeKeypad(rawVk);
            SetShiftState(shift);
            const bool eat = taishen::ShouldEatKey(effVk, false, rawVk);
            if (!eat) {
                const bool effShift = shift || taishen::KeypadShiftEquivalent(rawVk);
                taishen::UpdateDigitFollowOnPassthrough(effVk, rawVk, effShift, false, false);
                SetShiftState(false);
                if (effVk >= '0' && effVk <= '9') {
                    outText.assign(1, static_cast<wchar_t>(effVk));
                }
                return true;
            }
            taishen::KeyEventResult r;
            const bool handled = taishen::HandleKeyDown(effVk, 0, r, rawVk);
            SetShiftState(false);
            outText = r.committed;
            return handled;
        };

        auto typeAsciiSeq = [&](const char* s, bool useNumpadDot, std::wstring& out) -> bool {
            out.clear();
            taishen::g_lastCommitEndsWithDigit = false;
            for (const char* p = s; *p != 0; ++p) {
                std::wstring piece;
                bool ok = false;
                if (*p >= '0' && *p <= '9') {
                    const int vk = useNumpadDot ? (VK_NUMPAD0 + (*p - '0')) : static_cast<int>(*p);
                    ok = pressKey(vk, false, piece);
                } else if (*p == '.') {
                    ok = pressKey(useNumpadDot ? VK_DECIMAL : VK_OEM_PERIOD, false, piece);
                } else if (*p == ',') {
                    ok = pressKey(VK_OEM_COMMA, false, piece);
                } else if (*p == ':') {
                    ok = pressKey(VK_OEM_1, true, piece);
                } else if (*p == '!') {
                    ok = pressKey('1', true, piece);
                } else if (*p == '?') {
                    ok = pressKey(VK_OEM_2, true, piece);
                } else if (*p == '+') {
                    ok = pressKey(VK_OEM_PLUS, true, piece);
                } else if (*p == '-') {
                    ok = pressKey(VK_OEM_MINUS, false, piece);
                } else if (*p == '*') {
                    ok = pressKey('8', true, piece);
                } else if (*p == '/') {
                    ok = pressKey(VK_OEM_2, false, piece);
                } else if (*p == '%') {
                    ok = pressKey('5', true, piece);
                }
                if (!ok) {
                    return false;
                }
                out += piece;
            }
            return true;
        };

        std::wstring out;
        // 1) 逗号与冒号在数字后一律中文全角
        if (!typeAsciiSeq("1,000", false, out) || out != L"1\xFF0C" L"000") {
            printf("STEP16 FAIL: 1,000 expected '1，000', got %ls\n", out.c_str());
            return 1;
        }
        if (!typeAsciiSeq("12:30", false, out) || out != L"12\xFF1A" L"30") {
            printf("STEP16 FAIL: 12:30 expected '12：30', got %ls\n", out.c_str());
            return 1;
        }
        if (!typeAsciiSeq("1.458,", false, out) || out != L"1.458\xFF0C") {
            printf("STEP16 FAIL: 1.458, expected '1.458，', got %ls\n", out.c_str());
            return 1;
        }
        if (!typeAsciiSeq("1.458!", false, out) || out != L"1.458\xFF01") {
            printf("STEP16 FAIL: 1.458! expected '1.458！', got %ls\n", out.c_str());
            return 1;
        }
        if (!typeAsciiSeq("1.458?", false, out) || out != L"1.458\xFF1F") {
            printf("STEP16 FAIL: 1.458? expected '1.458？', got %ls\n", out.c_str());
            return 1;
        }
        // 2) 小数点、版本号、IP 保持半角 '.'，且主键盘与小键盘行为一致
        for (const char* numSeq : { "3.14", "0.1.96", "192.168.1.1" }) {
            std::wstring expected(numSeq, numSeq + strlen(numSeq));
            std::wstring mainOut, kpOut;
            if (!typeAsciiSeq(numSeq, false, mainOut) || mainOut != expected) {
                printf("STEP16 FAIL: main '%s' got %ls\n", numSeq, mainOut.c_str());
                return 1;
            }
            if (!typeAsciiSeq(numSeq, true, kpOut) || kpOut != expected) {
                printf("STEP16 FAIL: numpad '%s' got %ls\n", numSeq, kpOut.c_str());
                return 1;
            }
        }
        // 3) 算术符号 + - * / % 维持半角
        if (!typeAsciiSeq("1+2-3*4/5%", false, out) || out != L"1+2-3*4/5%") {
            printf("STEP16 FAIL: arithmetic expected '1+2-3*4/5%%', got %ls\n", out.c_str());
            return 1;
        }
        printf("STEP16 OK P1-2 digit-followed '.' only (comma/colon/!/? CN, main/numpad consistent)\n");
    }

    // STEP17：per-app 初始中英优先级（app_ascii > app_cn > 内置默认英文 > fallback）
    {
        taishen::ImeConfig cfg;
        // 1) 无配置时内置终端默认英文，普通应用继承 fallback
        if (!taishen::AppStateInitialAsciiForProcess(cfg, L"cmd.exe", false) ||
            !taishen::AppStateInitialAsciiForProcess(cfg, L"windowsterminal.exe", false) ||
            taishen::AppStateInitialAsciiForProcess(cfg, L"notepad.exe", false) ||
            !taishen::AppStateInitialAsciiForProcess(cfg, L"notepad.exe", true)) {
            printf("STEP17 FAIL: default builtin/fallback precedence wrong\n");
            engine_destroy();
            return 1;
        }
        // 2) 用户显式 app_cn 可覆盖内置默认英文（如把 cmd.exe 设为默认中文）
        cfg.app_cn_list.push_back(L"cmd.exe");
        if (taishen::AppStateInitialAsciiForProcess(cfg, L"cmd.exe", true)) {
            printf("STEP17 FAIL: explicit app_cn should override builtin cmd.exe ascii\n");
            engine_destroy();
            return 1;
        }
        // 3) app_ascii 与 app_cn 同配时 app_ascii 优先；普通应用配 app_ascii 默认英文
        cfg.app_ascii_list.push_back(L"cmd.exe");
        cfg.app_ascii_list.push_back(L"notepad.exe");
        if (!taishen::AppStateInitialAsciiForProcess(cfg, L"cmd.exe", false) ||
            !taishen::AppStateInitialAsciiForProcess(cfg, L"notepad.exe", false)) {
            printf("STEP17 FAIL: explicit app_ascii precedence wrong\n");
            engine_destroy();
            return 1;
        }
        printf("STEP17 OK per-app initial ascii precedence (app_ascii > app_cn > builtin > fallback)\n");
    }

    if (TestRemoteKeyPolicy() != 0) {
        engine_destroy();
        return 1;
    }

    printf("ALL TESTS PASSED\n");
    engine_destroy();
    return 0;
}
