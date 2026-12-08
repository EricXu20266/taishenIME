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
#include "runtime_bridge.h"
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
        taishen::rt::ExplicitEditStateWire wire{};
        wire.bufferUtf8 = st.bufferUtf8;
        wire.cursor = st.cursor;
        wire.modeBits = st.modeBits;
        wire.special = st.special;
        wire.semicolonActive = st.semicolonActive;
        wire.inCompose = st.inCompose;
        wire.pageLen = st.pageLen;
        wire.doubleQuoteOpen = st.doubleQuoteOpen;
        wire.singleQuoteOpen = st.singleQuoteOpen;
        wire.afterDigit = st.afterDigit;
        wire.pageCursor = st.pageCursor;
        wire.memoryEpoch = st.memoryEpoch;
        wire.viewRev = st.viewRev;
        wire.lastTsMs = st.lastTsMs;

        std::vector<uint8_t> rustBytes;
        if (!taishen::rt::EncodeExplicitEditState(wire, rustBytes) || rustBytes.empty()) {
            printf("STEP13 FAIL(%s): rt::EncodeExplicitEditState failed\n", label);
            return false;
        }
        const bool same = (cppLen == rustBytes.size()) &&
                          (memcmp(cppBuf, rustBytes.data(), cppLen) == 0);
        if (!same) {
            printf("STEP13 FAIL(%s): postcard mismatch cppLen=%zu rustLen=%zu\n",
                   label, cppLen, rustBytes.size());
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

    taishen::rt::ClassifyConfigWire cfg{};
    cfg.keyToggleAsciiCtrlSpace = true;
    cfg.keyToggleAsciiShift = 1;
    cfg.keyToggleFullwidth = 1;
    cfg.keyTogglePunct = 1;
    cfg.keyToggleTraditional = 'F';
    cfg.pageMinusEqual = true;
    cfg.pairPunct = true;

    auto evalSync = [&](const taishen::EditStateCache& st, uint32_t code,
                        uint32_t mods, uint32_t caps) -> uint8_t {
        uint8_t buf[taishen::kEditStateMaxBytes] = {0};
        const size_t n = taishen::EncodeEditStatePostcard(st, buf, sizeof(buf));
        return taishen::rt::ClassifySync(
            cfg, buf, n, code,
            static_cast<uint16_t>(mods & 0xFFFFu),
            static_cast<uint8_t>(caps & 0xFFu));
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
    taishen::rt::InitDict(nullptr, true);
    taishen::rt::SetOption(taishen::rt::kOptPageSize, 9);

    // 初始中文模式
    if (taishen::rt::GetSettings().asciiMode) {
        printf("STEP1 FAIL: initial ascii_mode=1\n");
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
        const std::string py = taishen::rt::GetSnapshot().pinyin;
        printf("STEP2 pinyin=%s\n", py.c_str());
        if (py != "n") {
            printf("STEP2 FAIL: pinyin accumulate wrong: %s\n", py.c_str());
            return 1;
        }
    }

    // Ctrl+Space 切换（模拟 Ctrl 按下）
    {
        SetCtrlState(true);
        taishen::KeyEventResult r;
        const bool eat = taishen::HandleKeyDown(VK_SPACE, 0, r);
        SetCtrlState(false);
        const bool ascii = taishen::rt::GetSettings().asciiMode;
        printf("STEP3 ctrl+space: eat=%d ascii=%d\n", eat, (int)ascii);
        if (!eat || !ascii) {
            printf("STEP3 FAIL: ctrl+space should switch to english\n");
            return 1;
        }
        printf("STEP3 OK switched to english\n");
    }

    // 英文模式：字母直通
    {
        taishen::KeyEventResult r;
        const bool eat = taishen::HandleKeyDown('A', 0, r);
        printf("STEP4 english letter: eat=%d committed=%ls changed=%d\n", eat, r.committed.c_str(), r.state_changed);
        if (eat || !r.committed.empty() || r.state_changed) {
            printf("STEP4 FAIL: english letter should pass through (not eaten, no commit)\n");
            return 1;
        }
        const std::string py = taishen::rt::GetSnapshot().pinyin;
        if (!py.empty()) {
            printf("STEP4 FAIL: english mode should not accumulate pinyin: %s\n", py.c_str());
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
        const bool ascii = taishen::rt::GetSettings().asciiMode;
        printf("STEP5 switch back: ascii=%d\n", (int)ascii);
        if (ascii) {
            printf("STEP5 FAIL: should switch back to chinese\n");
            return 1;
        }
        printf("STEP5 OK back to chinese\n");
    }

    // 多行展开/收起（0.2.14）：↓ 展开请求 / ↑ 收起请求
    {
        taishen::rt::ProcessKey('z');
        taishen::rt::ProcessKey('h');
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
        taishen::KeyEventResult r3;
        taishen::HandleKeyDown('A', 0, r3);
        printf("STEP6 letter: collapse=%d\n", r3.multirow_collapse);
        if (!r3.multirow_collapse) {
            printf("STEP6 FAIL: new letter should reset multirow\n");
            return 1;
        }
        taishen::rt::Reset();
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
        if (!taishen::rt::GetSettings().asciiMode) {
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
        SetCtrlState(true);
        taishen::KeyEventResult rs;
        taishen::HandleKeyDown(VK_SPACE, 0, rs);
        SetCtrlState(false);
        if (taishen::rt::GetSettings().asciiMode) {
            printf("STEP10 FAIL: should be chinese mode\n");
            return 1;
        }
        taishen::rt::Reset();
        const char* pinyin = "zhonggou";
        taishen::rt::SessionSnapshot s10;
        for (const char* p = pinyin; *p != 0; ++p) {
            s10 = taishen::rt::ProcessKey(static_cast<uint32_t>(*p)).snapshot;
        }
        if (s10.CandidateCount() <= 0) {
            printf("STEP10 FAIL: need candidates, got %d\n", s10.CandidateCount());
            return 1;
        }
        taishen::KeyBindingState kb = taishen::GetKeyBindings();
        kb.pageMinusEqual = true;
        taishen::SetKeyBindings(kb);
        taishen::KeyEventResult rPage;
        const bool eatPage = taishen::HandleKeyDown(VK_OEM_PLUS, 0, rPage);
        printf("STEP10 page: eat=%d committed=%ls\n", eatPage, rPage.committed.c_str());
        if (!eatPage || !rPage.committed.empty()) {
            printf("STEP10 FAIL: + should hit page branch when pageMinusEqual on\n");
            return 1;
        }
        kb.pageMinusEqual = false;
        taishen::SetKeyBindings(kb);
        taishen::KeyEventResult rPunct;
        const bool eatPunct = taishen::HandleKeyDown(VK_OEM_PLUS, 0, rPunct);
        printf("STEP10 kb.minus=%d eat=%d len=%d\n",
               (int)taishen::GetKeyBindings().pageMinusEqual, (int)eatPunct,
               (int)rPunct.committed.size());
        if (!eatPunct || rPunct.committed.empty() || rPunct.committed.back() != L'=') {
            printf("STEP10 FAIL: + should commit '=' when paging off\n");
            return 1;
        }
        taishen::rt::Reset();
        printf("STEP10 OK page key priority\n");
    }

    // 输入进行中的数字键：候选越界必须吞键
    {
        if (taishen::rt::GetSettings().asciiMode) {
            SetCtrlState(true);
            taishen::KeyEventResult rs;
            taishen::HandleKeyDown(VK_SPACE, 0, rs);
            SetCtrlState(false);
        }
        taishen::rt::Reset();
        taishen::rt::SessionSnapshot s11;
        for (const char* p = "vvvvv"; *p != 0; ++p) {
            s11 = taishen::rt::ProcessKey(static_cast<uint32_t>(*p)).snapshot;
        }
        const int count = s11.CandidateCount();
        printf("STEP11 state: cands=%d pinyin_len=%zu\n", count, s11.pinyin.size());
        if (s11.pinyin.empty()) {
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
            printf("STEP11 out-of-range 9: eat=%d committed=%ls\n", (int)eat, r.committed.c_str());
            if (!eat || !r.committed.empty()) {
                printf("STEP11 FAIL: out-of-range digit leaked to host\n");
                return 1;
            }
            if (taishen::rt::GetSnapshot().pinyin.empty()) {
                printf("STEP11 FAIL: pinyin should stay after ignored digit\n");
                return 1;
            }
        }
        taishen::rt::Reset();
        taishen::KeyEventResult rPlain;
        const bool eatPlain = taishen::HandleKeyDown('5', 0, rPlain);
        printf("STEP11 idle digit: eat=%d\n", (int)eatPlain);
        if (eatPlain) {
            printf("STEP11 FAIL: digit without pinyin should pass through\n");
            return 1;
        }
        printf("STEP11 OK out-of-range digit eaten, idle digit passes\n");
    }

    // STEP12：组词全程翻页/选字不得带出数字
    {
        taishen::rt::Reset();
        taishen::rt::SessionSnapshot s12;
        for (const char* p = "zhongguo"; *p != 0; ++p) {
            s12 = taishen::rt::ProcessKey(static_cast<uint32_t>(*p)).snapshot;
        }
        printf("STEP12 setup: cands=%d pinyin_len=%zu\n",
               s12.CandidateCount(), s12.pinyin.size());

        auto hasDigit = [](const std::wstring& w) {
            for (wchar_t c : w) {
                if (c >= L'0' && c <= L'9') return true;
            }
            return false;
        };
        auto pinyinHasDigit = []() {
            const std::string py = taishen::rt::GetSnapshot().pinyin;
            for (char c : py) {
                if (c >= '0' && c <= '9') return true;
            }
            return false;
        };

        bool leaked = false;
        for (int i = 0; i < 8; ++i) {
            taishen::KeyEventResult r;
            const bool eat = taishen::HandleKeyDown(VK_NEXT, 0, r);
            const bool eatTest = taishen::ShouldEatKey(VK_NEXT, false, VK_NEXT);
            if (hasDigit(r.committed)) leaked = true;
            const auto snap = taishen::rt::GetSnapshot();
            const std::string cur = taishen::rt::ComposeInfo();
            printf("STEP12 page[%d] eat=%d eatTest=%d compose=%d page=%u cands=%d "
                   "committed_len=%zu cur=[%s] remain=[%s] pref=[%s]\n",
                   i, (int)eat, (int)eatTest, (int)snap.inCompose,
                   (unsigned)snap.currentPage, snap.CandidateCount(),
                   r.committed.size(), cur.c_str(), snap.composeRemaining.c_str(),
                   snap.composePrefix.c_str());
        }
        {
            std::string first;
            taishen::rt::GetCandidateAt(0, first);
            const int firstChars =
                MultiByteToWideChar(CP_UTF8, 0, first.c_str(), -1, nullptr, 0) - 1;
            const auto snap = taishen::rt::GetSnapshot();
            printf("STEP12 compose first=[%s] chars=%d compose=%d\n", first.c_str(),
                   firstChars, (int)snap.inCompose);
            if (!snap.inCompose) {
                printf("STEP12 FAIL: expected compose mode after 3 pages\n");
                return 1;
            }
            if (firstChars != 1) {
                printf("STEP12 FAIL: compose first candidate must be single char, "
                       "got [%s]\n", first.c_str());
                return 1;
            }
            taishen::KeyEventResult r;
            const bool eat = taishen::HandleKeyDown('1', 0, r);
            const auto afterPick = taishen::rt::GetSnapshot();
            printf("STEP12 pick1 eat=%d compose=%d committed_len=%zu remain=[%s]\n",
                   (int)eat, (int)afterPick.inCompose, r.committed.size(),
                   afterPick.composeRemaining.c_str());
            if (!eat || r.committed.size() != 1) {
                printf("STEP12 FAIL: picking first candidate should commit one char\n");
                return 1;
            }
            if (!afterPick.inCompose) {
                printf("STEP12 FAIL: picking first char must keep compose alive "
                       "(this is the 12-digit root cause), compose=%d\n",
                       (int)afterPick.inCompose);
                return 1;
            }
        }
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
                       (int)eat, (int)eatTest, (int)taishen::rt::GetSnapshot().inCompose);
                if (!eat || !eatTest) {
                    printf("STEP12 FAIL: %s must be eaten while composing\n", d.name);
                    return 1;
                }
            }
        }
        printf("STEP12 pinyin_has_digit=%d leaked=%d\n", (int)pinyinHasDigit(), (int)leaked);
        if (leaked) {
            printf("STEP12 FAIL: digit leaked during compose paging\n");
            return 1;
        }
        printf("STEP12 OK compose first is single char, digits swallowed\n");
    }

    // STEP14：S2.1 拼音中部插入与光标移动
    {
        taishen::rt::Reset();
        taishen::rt::SetOption(taishen::rt::kOptAsciiMode, 0);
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
        if (taishen::rt::GetSnapshot().cursor != 3) {
            printf("STEP14 FAIL: expected cursor=3, got %u\n",
                   (unsigned)taishen::rt::GetSnapshot().cursor);
            return 1;
        }
        taishen::KeyEventResult rx;
        taishen::HandleKeyDown('X', 0, rx);
        const auto s14 = taishen::rt::GetSnapshot();
        if (s14.pinyin != "nihxao" || s14.cursor != 4) {
            printf("STEP14 FAIL: expected nihxao cursor=4, got %s cursor=%u\n",
                   s14.pinyin.c_str(), (unsigned)s14.cursor);
            return 1;
        }
        taishen::KeyEventResult rh;
        taishen::HandleKeyDown(VK_HOME, 0, rh);
        if (taishen::rt::GetSnapshot().cursor != 0) {
            printf("STEP14 FAIL: VK_HOME expected cursor=0, got %u\n",
                   (unsigned)taishen::rt::GetSnapshot().cursor);
            return 1;
        }
        taishen::KeyEventResult re;
        taishen::HandleKeyDown(VK_END, 0, re);
        if (taishen::rt::GetSnapshot().cursor != 6) {
            printf("STEP14 FAIL: VK_END expected cursor=6, got %u\n",
                   (unsigned)taishen::rt::GetSnapshot().cursor);
            return 1;
        }
        SetCtrlState(true);
        taishen::KeyEventResult rcl;
        const bool eatCtrlLeft = taishen::HandleKeyDown(VK_LEFT, 0, rcl);
        SetCtrlState(false);
        const auto curAfterCtrl = taishen::rt::GetSnapshot().cursor;
        if (!eatCtrlLeft || curAfterCtrl >= 6) {
            printf("STEP14 FAIL: Ctrl+Left expected cursor < 6, got eat=%d cursor=%u\n",
                   (int)eatCtrlLeft, (unsigned)curAfterCtrl);
            return 1;
        }
        taishen::rt::Reset();
        printf("STEP14 OK mid-pinyin insert & cursor navigation\n");
    }

    // STEP15：S2.3 数字后标点半角上屏（, . :）、重入幂等性与连续场景 1.23.6. 6.2
    {
        taishen::rt::Reset();
        taishen::rt::SetOption(taishen::rt::kOptAsciiMode, 0);
        taishen::rt::SetOption(taishen::rt::kOptAsciiPunct, 0);
        taishen::ResetTestPunctState();

        auto updateTestAfterDigit = [](int effVk, int rawVk, bool shiftDown,
                                       bool ctrlDown, bool altDown) {
            bool flag = taishen::GetTestAfterDigit();
            taishen::UpdateAfterDigitOnPassthrough(
                flag, effVk, rawVk, shiftDown, ctrlDown, altDown);
            taishen::SetTestAfterDigit(flag);
        };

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
        updateTestAfterDigit('3', '3', false, false, false);
        if (!taishen::GetTestAfterDigit() ||
            !taishen::ShouldEatKey(VK_OEM_PERIOD, false, VK_OEM_PERIOD) ||
            !taishen::ShouldEatKey(VK_OEM_PERIOD, false, VK_OEM_PERIOD) ||
            !taishen::ShouldEatKey(VK_OEM_PERIOD, false, VK_OEM_PERIOD) ||
            !taishen::GetTestAfterDigit()) {
            printf("STEP15 FAIL: ShouldEatKey on period must be eaten and idempotent\n");
            return 1;
        }
        // 纯修饰键与系统/IME/合成键（Shift / 0x15 / VK_PROCESSKEY / VK_PACKET / 0 / 0xFF）不得清除状态
        updateTestAfterDigit(VK_SHIFT, VK_SHIFT, true, false, false);
        updateTestAfterDigit(0x15, 0x15, false, false, false);
        updateTestAfterDigit(VK_PROCESSKEY, VK_PROCESSKEY, false, false, false);
        updateTestAfterDigit(VK_PACKET, VK_PACKET, false, false, false);
        updateTestAfterDigit(0, 0, false, false, false);
        updateTestAfterDigit(0xFF, 0xFF, false, false, false);
        if (!taishen::GetTestAfterDigit()) {
            printf("STEP15 FAIL: modifier/synthetic vk cleared afterDigit state\n");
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
                updateTestAfterDigit(*p, *p, false, false, false);
                seqOut.push_back(static_cast<wchar_t>(*p));
            } else if (*p == ' ') {
                if (taishen::ShouldEatKey(VK_SPACE, false, VK_SPACE)) {
                    printf("STEP15 FAIL: bare space should passthrough\n");
                    return 1;
                }
                updateTestAfterDigit(VK_SPACE, VK_SPACE, false, false, false);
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
            updateTestAfterDigit('1', '1', false, false, false);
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
            updateTestAfterDigit('1', '1', false, false, false);
            taishen::KeyEventResult rn, ri;
            taishen::HandleKeyDown('N', 0, rn);
            taishen::HandleKeyDown('I', 0, ri);
            std::wstring cNiDot;
            if (!pressDotCommaColon(VK_OEM_PERIOD, false, cNiDot) ||
                cNiDot.empty() || cNiDot.back() != L'。') {
                printf("STEP15 FAIL: 1ni. expected trailing '。', got %ls\n", cNiDot.c_str());
                return 1;
            }
            taishen::rt::Reset();
        }
        // S2-3 单一真源映射校验（通过 Rust classify_ref/punct_fst.toml：仅主/小键盘小数点保半角）
        {
            taishen::rt::ClassifyConfigWire cfg{};
            auto evalAfterDigit = [&](uint32_t rawCode, bool shift, bool keypad) -> std::string {
                taishen::EditStateCache st;
                st.afterDigit = true;
                uint8_t stateBuf[taishen::kEditStateMaxBytes];
                const size_t stateLen =
                    taishen::EncodeEditStatePostcard(st, stateBuf, sizeof(stateBuf));
                uint32_t mods = 0;
                uint32_t caps = taishen::kInterpCapsLower;
                taishen::BuildInterpModsAndCaps(shift, false, false, false, keypad, false, mods, caps);
                std::vector<uint8_t> intentBytes;
                const uint8_t v = taishen::rt::ClassifySync(
                    cfg, stateBuf, stateLen, rawCode,
                    static_cast<uint16_t>(mods), static_cast<uint8_t>(caps), &intentBytes);
                taishen::DecodedKeyIntent dec;
                if (v != taishen::kKeyVerdictEatAndStep ||
                    !taishen::DecodeKeyIntentPostcard(intentBytes.data(), intentBytes.size(), dec)) {
                    return {};
                }
                return dec.TextUtf8();
            };
            if (evalAfterDigit(VK_OEM_PERIOD, false, false) != "." ||
                evalAfterDigit(VK_DECIMAL, false, true) != "." ||
                evalAfterDigit(VK_OEM_COMMA, false, false) != "\xEF\xBC\x8C" ||
                evalAfterDigit(VK_OEM_1, true, false) != "\xEF\xBC\x9A" ||
                evalAfterDigit(VK_OEM_PERIOD, true, false) != "\xE3\x80\x8B" ||
                evalAfterDigit(VK_OEM_1, false, false) != "\xEF\xBC\x9B") {
                printf("STEP15 FAIL: punct_fst after_digit mapping mismatch\n");
                return 1;
            }
        }
        // 非数字直通（例如空格）复位尾随状态，下一个 '.' 提交 '。'
        updateTestAfterDigit('9', '9', false, false, false);
        updateTestAfterDigit(VK_SPACE, VK_SPACE, false, false, false);
        std::wstring cFull;
        if (taishen::GetTestAfterDigit() ||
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
        taishen::rt::Reset();
        taishen::rt::SetOption(taishen::rt::kOptAsciiMode, 0);
        taishen::rt::SetOption(taishen::rt::kOptAsciiPunct, 0);
        taishen::ResetTestPunctState();

        auto pressKey = [&](int rawVk, bool shift, std::wstring& outText) -> bool {
            const int effVk = taishen::NormalizeKeypad(rawVk);
            SetShiftState(shift);
            const bool eat = taishen::ShouldEatKey(effVk, false, rawVk);
            if (!eat) {
                const bool effShift = shift || taishen::KeypadShiftEquivalent(rawVk);
                bool flag = taishen::GetTestAfterDigit();
                taishen::UpdateAfterDigitOnPassthrough(flag, effVk, rawVk, effShift, false, false);
                taishen::SetTestAfterDigit(flag);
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
            taishen::SetTestAfterDigit(false);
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
            taishen::rt::Shutdown();
            return 1;
        }
        // 2) 用户显式 app_cn 可覆盖内置默认英文（如把 cmd.exe 设为默认中文）
        cfg.app_cn_list.push_back(L"cmd.exe");
        if (taishen::AppStateInitialAsciiForProcess(cfg, L"cmd.exe", true)) {
            printf("STEP17 FAIL: explicit app_cn should override builtin cmd.exe ascii\n");
            taishen::rt::Shutdown();
            return 1;
        }
        // 3) app_ascii 与 app_cn 同配时 app_ascii 优先；普通应用配 app_ascii 默认英文
        cfg.app_ascii_list.push_back(L"cmd.exe");
        cfg.app_ascii_list.push_back(L"notepad.exe");
        if (!taishen::AppStateInitialAsciiForProcess(cfg, L"cmd.exe", false) ||
            !taishen::AppStateInitialAsciiForProcess(cfg, L"notepad.exe", false)) {
            printf("STEP17 FAIL: explicit app_ascii precedence wrong\n");
            taishen::rt::Shutdown();
            return 1;
        }
        printf("STEP17 OK per-app initial ascii precedence (app_ascii > app_cn > builtin > fallback)\n");
    }

    if (TestRemoteKeyPolicy() != 0) {
        taishen::rt::Shutdown();
        return 1;
    }

    printf("ALL TESTS PASSED\n");
    taishen::rt::Shutdown();
    return 0;
}
