/// S2-3 标点与配对 FST 回归测试（CTest：interp + classify.bin + HandleKeyDown 全链路对拍）
///
/// 覆盖：
///   1. 10 组全角配对的开/闭与 KeyIntent::PunctPair postcard 编解码；
///   2. pair_punct 开关两态（成对输出 + caretOffset=1 vs 单开符号 + caretOffset=-1）；
///   3. 引号单点交替（pair_punct=false 时双/单引号独立奇偶切换；pair_punct=true 不翻转）；
///   4. 数字后小数点保半角（主键盘 VK_OEM_PERIOD + 小键盘 VK_DECIMAL）与其他标点全角；
///   5. after_digit 状态迁移（数字置位、标点清零、修饰键豁免、空格清零、1ni. 恢复句号）；
///   6. pre_toggle_punct (Ctrl+.) 与 chinese_fullwidth_punct 衔接；
///   7. 真实 `classify.bin` 经 `taishen_interp_load`/`taishen_interp_key` 与 `rt::ClassifySync` 逐条等价。

#include "generated_wire_tags.h"
#include "interp_host.h"
#include "runtime_bridge.h"
#include "tsf_keyevent.h"
#include "legacy_keyevent_harness.h"

#include <windows.h>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

namespace {

void SetShiftKeyState(bool down)
{
    BYTE state[256] = {0};
    GetKeyboardState(state);
    state[VK_SHIFT] = down ? 0x80 : 0x00;
    state[VK_LSHIFT] = down ? 0x80 : 0x00;
    state[VK_CONTROL] = 0x00;
    state[VK_MENU] = 0x00;
    state[VK_CAPITAL] = 0x00;
    SetKeyboardState(state);
}

bool EvalGraphAndSync(const TaishenClassifyGraph* graph,
                      const taishen::rt::ClassifyConfigWire& cfg,
                      const taishen::EditStateCache& st,
                      uint32_t rawVk,
                      bool shift,
                      bool ctrl,
                      bool keypad,
                      uint8_t& outVerdict,
                      taishen::DecodedKeyIntent& outDecoded)
{
    uint8_t stateBuf[taishen::kEditStateMaxBytes];
    const size_t stateLen = taishen::EncodeEditStatePostcard(st, stateBuf, sizeof(stateBuf));
    if (stateLen == 0) {
        return false;
    }
    uint32_t mods = 0;
    uint32_t caps = taishen::kInterpCapsLower;
    taishen::BuildInterpModsAndCaps(shift, ctrl, false, false, keypad, false, mods, caps);

    uint8_t interpIntentBuf[64] = {0};
    size_t interpIntentLen = 0;
    const uint8_t vInterp = taishen_interp_key(
        graph,
        stateBuf,
        stateLen,
        rawVk,
        mods,
        caps,
        interpIntentBuf,
        sizeof(interpIntentBuf),
        &interpIntentLen);

    std::vector<uint8_t> syncIntent;
    const uint8_t vSync = taishen::rt::ClassifySync(
        cfg,
        stateBuf,
        stateLen,
        rawVk,
        static_cast<uint16_t>(mods),
        static_cast<uint8_t>(caps),
        &syncIntent);

    if (vInterp != vSync || interpIntentLen != syncIntent.size() ||
        (interpIntentLen > 0 &&
         std::memcmp(interpIntentBuf, syncIntent.data(), interpIntentLen) != 0)) {
        printf("FAIL: interp vs ClassifySync drift on vk=0x%X shift=%d ctrl=%d kp=%d "
               "(vInterp=%u vSync=%u lenI=%zu lenS=%zu)\n",
               rawVk, shift ? 1 : 0, ctrl ? 1 : 0, keypad ? 1 : 0,
               vInterp, vSync, interpIntentLen, syncIntent.size());
        return false;
    }

    outVerdict = vInterp;
    outDecoded = taishen::DecodedKeyIntent{};
    if (interpIntentLen > 0) {
        if (!taishen::DecodeKeyIntentPostcard(interpIntentBuf, interpIntentLen, outDecoded)) {
            printf("FAIL: DecodeKeyIntentPostcard failed on vk=0x%X\n", rawVk);
            return false;
        }
    }
    return true;
}

bool ExpectPunct(const TaishenClassifyGraph* graph,
                 const taishen::rt::ClassifyConfigWire& cfg,
                 const taishen::EditStateCache& st,
                 uint32_t rawVk,
                 bool shift,
                 bool keypad,
                 const char* expectedUtf8,
                 int expectedCaretOffset,
                 const char* label)
{
    uint8_t verdict = 0;
    taishen::DecodedKeyIntent dec;
    if (!EvalGraphAndSync(graph, cfg, st, rawVk, shift, false, keypad, verdict, dec)) {
        return false;
    }
    if (verdict != taishen::kKeyVerdictEatAndStep || !dec.IsTextOutput() ||
        dec.TextUtf8() != expectedUtf8 || dec.CaretOffset() != expectedCaretOffset) {
        printf("FAIL [%s]: expected utf8='%s' caret=%d, got verdict=%u utf8='%s' caret=%d\n",
               label, expectedUtf8, expectedCaretOffset,
               verdict, dec.TextUtf8().c_str(), dec.CaretOffset());
        return false;
    }
    return true;
}

} // namespace

int main()
{
    // 初始化空词库会话以驱动 HandleKeyDown / BuildClassifyGraph
    taishen::rt::Reset();
    taishen::rt::SetOption(taishen::rt::kOptAsciiMode, 0);
    taishen::rt::SetOption(taishen::rt::kOptAsciiPunct, 0);
    taishen::ResetTestPunctState();

    taishen::rt::ClassifyConfigWire cfgPair{};
    cfgPair.pairPunct = true;
    std::vector<uint8_t> binPair;
    if (!taishen::rt::BuildClassifyGraph(cfgPair, taishen::kSupportedInterpIsa, binPair) ||
        binPair.size() >= 8192) {
        printf("FAIL: BuildClassifyGraph(pair=true) failed or exceeded 8KB (size=%zu)\n",
               binPair.size());
        return 1;
    }
    const TaishenClassifyGraph* gPair = taishen_interp_load(binPair.data(), binPair.size());
    if (gPair == nullptr) {
        printf("FAIL: taishen_interp_load(pair=true) returned null\n");
        return 1;
    }

    // 1) pair_punct = true：6 组键盘直达配对 + 闭符号 + 非配对双字符标点（——/……）+ half_shape
    {
        taishen::EditStateCache st;
        if (!ExpectPunct(gPair, cfgPair, st, '9', true, false, "\xEF\xBC\x88\xEF\xBC\x89", 1, "pair ()") ||
            !ExpectPunct(gPair, cfgPair, st, '0', true, false, "\xEF\xBC\x89", -1, "close )") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_COMMA, true, false, "\xE3\x80\x8A\xE3\x80\x8B", 1, "pair 《》") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_PERIOD, true, false, "\xE3\x80\x8B", -1, "close 》") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_4, false, false, "\xE3\x80\x90\xE3\x80\x91", 1, "pair 【】") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_6, false, false, "\xE3\x80\x91", -1, "close 】") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_4, true, false, "\xEF\xBD\x9B\xEF\xBD\x9D", 1, "pair ｛｝") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_6, true, false, "\xEF\xBD\x9D", -1, "close ｝") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_7, true, false, "\xE2\x80\x9C\xE2\x80\x9D", 1, "pair “”") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_7, false, false, "\xE2\x80\x98\xE2\x80\x99", 1, "pair ‘’") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_MINUS, true, false, "\xE2\x80\x94\xE2\x80\x94", -1, "dash ——") ||
            !ExpectPunct(gPair, cfgPair, st, '6', true, false, "\xE2\x80\xA6\xE2\x80\xA6", -1, "ellipsis ……") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_2, false, false, "/", -1, "half /") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_2, true, false, "\xEF\xBC\x9F", -1, "cn ？") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_5, false, false, "\xE3\x80\x81", -1, "cn 、") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_5, true, false, "|", -1, "half |") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_3, false, false, "\xC2\xB7", -1, "cn ·") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_3, true, false, "~", -1, "half ~") ||
            !ExpectPunct(gPair, cfgPair, st, VK_ADD, false, true, "+", -1, "keypad +") ||
            !ExpectPunct(gPair, cfgPair, st, VK_MULTIPLY, false, true, "*", -1, "keypad *")) {
            return 1;
        }

        // pair_punct = true 下成对引号不翻转 doubleQuoteOpen / singleQuoteOpen
        st.doubleQuoteOpen = true;
        st.singleQuoteOpen = true;
        st.afterDigit = true;
        uint8_t v = 0;
        taishen::DecodedKeyIntent dec;
        if (!EvalGraphAndSync(gPair, cfgPair, st, VK_OEM_7, true, false, false, v, dec)) {
            return 1;
        }
        taishen::UpdatePunctStateFromDecodedIntent(st, dec);
        if (!st.doubleQuoteOpen || !st.singleQuoteOpen || st.afterDigit) {
            printf("FAIL: pair_punct=true quote should preserve quote flags and clear afterDigit\n");
            return 1;
        }
        printf("STEP1 OK pair_punct=true keyboard pairs, dashes, half_shape & state preservation\n");
    }

    // 2) 全部 10 组并集全角配对（含 「」『』〖〗〈〉）postcard 线解码与光标回退验证
    {
        struct PairSpec {
            const char* openUtf8;
            const char* closeUtf8;
        };
        static const PairSpec kAll10Pairs[10] = {
            {"\xEF\xBC\x88", "\xEF\xBC\x89"}, // （）
            {"\xE3\x80\x8A", "\xE3\x80\x8B"}, // 《》
            {"\xE3\x80\x90", "\xE3\x80\x91"}, // 【】
            {"\xEF\xBD\x9B", "\xEF\xBD\x9D"}, // ｛｝
            {"\xE3\x80\x8C", "\xE3\x80\x8D"}, // 「」
            {"\xE3\x80\x8E", "\xE3\x80\x8F"}, // 『』
            {"\xE3\x80\x96", "\xE3\x80\x97"}, // 〖〗
            {"\xE3\x80\x88", "\xE3\x80\x89"}, // 〈〉
            {"\xE2\x80\x9C", "\xE2\x80\x9D"}, // “”
            {"\xE2\x80\x98", "\xE2\x80\x99"}, // ‘’
        };
        for (size_t i = 0; i < 10; ++i) {
            std::vector<uint8_t> wire;
            wire.push_back(static_cast<uint8_t>(taishen::keyintent::kTagPunctPair)); // tag 23
            wire.push_back(3);
            wire.insert(wire.end(), kAll10Pairs[i].openUtf8, kAll10Pairs[i].openUtf8 + 3);
            wire.push_back(3);
            wire.insert(wire.end(), kAll10Pairs[i].closeUtf8, kAll10Pairs[i].closeUtf8 + 3);
            wire.push_back(static_cast<uint8_t>(static_cast<int8_t>(-1)));

            taishen::DecodedKeyIntent dec;
            const std::string expected =
                std::string(kAll10Pairs[i].openUtf8) + kAll10Pairs[i].closeUtf8;
            if (!taishen::DecodeKeyIntentPostcard(wire.data(), wire.size(), dec) ||
                dec.kind != taishen::DecodedKeyIntent::Kind::PunctPair ||
                dec.TextUtf8() != expected || dec.CaretOffset() != 1) {
                printf("FAIL: 10-pair union wire decode mismatch at index %zu\n", i);
                return 1;
            }
        }
        printf("STEP2 OK all 10 union fullwidth pairs postcard wire decode\n");
    }

    // 3) 数字后小数点保半角 vs 其他标点全角 + after_digit 迁移
    {
        taishen::EditStateCache st;
        st.afterDigit = false;
        if (!ExpectPunct(gPair, cfgPair, st, VK_OEM_PERIOD, false, false, "\xE3\x80\x82", -1, "normal .") ||
            !ExpectPunct(gPair, cfgPair, st, VK_DECIMAL, false, true, "\xE3\x80\x82", -1, "normal numpad .")) {
            return 1;
        }
        st.afterDigit = true;
        if (!ExpectPunct(gPair, cfgPair, st, VK_OEM_PERIOD, false, false, ".", -1, "after_digit .") ||
            !ExpectPunct(gPair, cfgPair, st, VK_DECIMAL, false, true, ".", -1, "after_digit numpad .") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_COMMA, false, false, "\xEF\xBC\x8C", -1, "after_digit ,") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_1, true, false, "\xEF\xBC\x9A", -1, "after_digit :") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_1, false, false, "\xEF\xBC\x9B", -1, "after_digit ;") ||
            !ExpectPunct(gPair, cfgPair, st, '1', true, false, "\xEF\xBC\x81", -1, "after_digit !") ||
            !ExpectPunct(gPair, cfgPair, st, VK_OEM_PERIOD, true, false, "\xE3\x80\x8B", -1, "after_digit Shift+.")) {
            return 1;
        }

        // pre_toggle_punct (Ctrl+.) 与 ascii_punct 衔接
        uint8_t vToggle = 0;
        taishen::DecodedKeyIntent decToggle;
        if (!EvalGraphAndSync(gPair, cfgPair, st, VK_OEM_PERIOD, false, true, false, vToggle, decToggle) ||
            vToggle != taishen::kKeyVerdictEatAndStep ||
            decToggle.kind != taishen::DecodedKeyIntent::Kind::Other ||
            decToggle.variant != taishen::keyintent::kTagTogglePunct) {
            printf("FAIL: Ctrl+. expected TogglePunct(19), got v=%u var=%u\n",
                   vToggle, decToggle.variant);
            return 1;
        }
        st.SetAsciiPunct(true);
        uint8_t vPass = 0;
        taishen::DecodedKeyIntent decPass;
        if (!EvalGraphAndSync(gPair, cfgPair, st, VK_OEM_PERIOD, false, false, false, vPass, decPass) ||
            vPass != taishen::kKeyVerdictPass) {
            printf("FAIL: ascii_punct=true expected Pass on '.', got %u\n", vPass);
            return 1;
        }
        printf("STEP3 OK after_digit decimal vs fullwidth & Ctrl+. handoff\n");
    }

    // 4) pair_punct = false：单开符号 + 引号奇偶独立交替
    {
        taishen::rt::ClassifyConfigWire cfgSingle{};
        cfgSingle.pairPunct = false;
        std::vector<uint8_t> binSingle;
        if (!taishen::rt::BuildClassifyGraph(cfgSingle, taishen::kSupportedInterpIsa, binSingle) ||
            binSingle.size() >= 8192) {
            printf("FAIL: BuildClassifyGraph(pair=false) failed\n");
            return 1;
        }
        const TaishenClassifyGraph* gSingle =
            taishen_interp_load(binSingle.data(), binSingle.size());
        if (gSingle == nullptr) {
            printf("FAIL: taishen_interp_load(pair=false) returned null\n");
            return 1;
        }

        taishen::EditStateCache st;
        if (!ExpectPunct(gSingle, cfgSingle, st, '9', true, false, "\xEF\xBC\x88", -1, "single (") ||
            !ExpectPunct(gSingle, cfgSingle, st, VK_OEM_COMMA, true, false, "\xE3\x80\x8A", -1, "single 《") ||
            !ExpectPunct(gSingle, cfgSingle, st, VK_OEM_4, false, false, "\xE3\x80\x90", -1, "single 【") ||
            !ExpectPunct(gSingle, cfgSingle, st, VK_OEM_4, true, false, "\xEF\xBD\x9B", -1, "single ｛")) {
            return 1;
        }

        // 双引号 “ → ” → “ 交替（单引号保持关闭）
        const char* dqExpected[4] = {
            "\xE2\x80\x9C", "\xE2\x80\x9D", "\xE2\x80\x9C", "\xE2\x80\x9D"
        };
        for (int i = 0; i < 4; ++i) {
            uint8_t v = 0;
            taishen::DecodedKeyIntent dec;
            if (!EvalGraphAndSync(gSingle, cfgSingle, st, VK_OEM_7, true, false, false, v, dec) ||
                v != taishen::kKeyVerdictEatAndStep || dec.TextUtf8() != dqExpected[i] ||
                dec.CaretOffset() != -1) {
                printf("FAIL: double quote toggle step %d\n", i);
                return 1;
            }
            taishen::UpdatePunctStateFromDecodedIntent(st, dec);
            const bool expectOpen = (i % 2 == 0);
            if (st.doubleQuoteOpen != expectOpen || st.singleQuoteOpen) {
                printf("FAIL: double quote parity mismatch at step %d\n", i);
                return 1;
            }
        }

        // 单引号 ‘ → ’ → ‘ 交替（双引号保持关闭）
        const char* sqExpected[4] = {
            "\xE2\x80\x98", "\xE2\x80\x99", "\xE2\x80\x98", "\xE2\x80\x99"
        };
        for (int i = 0; i < 4; ++i) {
            uint8_t v = 0;
            taishen::DecodedKeyIntent dec;
            if (!EvalGraphAndSync(gSingle, cfgSingle, st, VK_OEM_7, false, false, false, v, dec) ||
                v != taishen::kKeyVerdictEatAndStep || dec.TextUtf8() != sqExpected[i] ||
                dec.CaretOffset() != -1) {
                printf("FAIL: single quote toggle step %d\n", i);
                return 1;
            }
            taishen::UpdatePunctStateFromDecodedIntent(st, dec);
            const bool expectOpen = (i % 2 == 0);
            if (st.singleQuoteOpen != expectOpen || st.doubleQuoteOpen) {
                printf("FAIL: single quote parity mismatch at step %d\n", i);
                return 1;
            }
        }
        printf("STEP4 OK pair_punct=false single open & quote open/close parity toggling\n");
    }

    // 5) HandleKeyDown 端到端链路验证（pair_punct 开/关 + 引号交替 + 数字小数点迁移）
    {
        taishen::rt::Reset();
        taishen::ResetTestPunctState();
        taishen::SetTestPairPunct(true);

        SetShiftKeyState(true);
        taishen::KeyEventResult r1;
        if (!taishen::HandleKeyDown(VK_OEM_7, 0, r1, VK_OEM_7) ||
            r1.committed != L"\x201C\x201D" || r1.caret_offset != 1) {
            printf("FAIL: HandleKeyDown pair quote expected “” caret=1\n");
            SetShiftKeyState(false);
            return 1;
        }
        taishen::SetTestPairPunct(false);
        taishen::KeyEventResult r2, r3;
        if (!taishen::HandleKeyDown(VK_OEM_7, 0, r2, VK_OEM_7) ||
            r2.committed != L"\x201C" || r2.caret_offset != -1 ||
            !taishen::HandleKeyDown(VK_OEM_7, 0, r3, VK_OEM_7) ||
            r3.committed != L"\x201D" || r3.caret_offset != -1) {
            printf("FAIL: HandleKeyDown single quote toggle expected “ then ”\n");
            SetShiftKeyState(false);
            return 1;
        }
        SetShiftKeyState(false);

        bool afterDigit = false;
        taishen::UpdateAfterDigitOnPassthrough(afterDigit, '5', '5', false, false, false);
        taishen::SetTestAfterDigit(afterDigit);
        taishen::KeyEventResult rDot1, rDot2;
        if (!taishen::HandleKeyDown(VK_OEM_PERIOD, 0, rDot1, VK_OEM_PERIOD) ||
            rDot1.committed != L"." || taishen::GetTestAfterDigit() ||
            !taishen::HandleKeyDown(VK_OEM_PERIOD, 0, rDot2, VK_OEM_PERIOD) ||
            rDot2.committed != L"\x3002") {
            printf("FAIL: HandleKeyDown after_digit '.' -> '。' transition failed\n");
            return 1;
        }
        printf("STEP5 OK HandleKeyDown end-to-end punctuation & quote/after_digit state\n");
    }

    // 6) S6-1：wire 协议版本查询 & 未知 KeyIntent tag 显式失败验证
    {
        const uint32_t rtProto = taishen::rt::QueryProtocolVersion();
        if (rtProto != taishen::wire::kProtocolVersion) {
            printf("FAIL: rt::QueryProtocolVersion()=%u != kProtocolVersion=%u\n",
                   rtProto, taishen::wire::kProtocolVersion);
            return 1;
        }
        for (uint8_t badTag : {static_cast<uint8_t>(taishen::keyintent::kKeyIntentCount),
                               static_cast<uint8_t>(99)}) {
            const uint8_t wireBytes[1] = {badTag};
            taishen::DecodedKeyIntent badDec;
            if (taishen::DecodeKeyIntentPostcard(wireBytes, sizeof(wireBytes), badDec) ||
                badDec.kind != taishen::DecodedKeyIntent::Kind::None ||
                badDec.variant != static_cast<uint32_t>(badTag)) {
                printf("FAIL: unknown KeyIntent tag=%u should return false & preserve variant "
                       "(got kind=%u var=%u)\n",
                       static_cast<unsigned>(badTag),
                       static_cast<unsigned>(badDec.kind),
                       badDec.variant);
                return 1;
            }
        }
        printf("STEP6 OK wire QueryProtocolVersion & unknown KeyIntent tag explicit failure\n");
    }

    // 7) A2 回归：ni 有候选（pageLen=5）时 ,/./?/! 仍须全角吞键（d698029 全局守卫曾判 Pass 穿透），
    //    -/= 按 pageMinusEqual（默认 true）翻页，Shift+- 输出 —— 不被翻页抢走。
    {
        // STEP4 装载过 pair=false 图，interp 单活跃槽位已切到 gSingle，gPair 句柄过期；
        // taishen_interp_key 对过期句柄 fail-safe 返回 Pass，故此处重载 pair 图恢复活跃槽位。
        const TaishenClassifyGraph* gPairActive =
            taishen_interp_load(binPair.data(), binPair.size());
        if (gPairActive == nullptr) {
            printf("FAIL: STEP7 reload pair graph failed\n");
            return 1;
        }
        taishen::EditStateCache st;
        st.bufferUtf8 = "ni";
        st.cursor = 2;
        st.pageLen = 5;
        if (!ExpectPunct(gPairActive, cfgPair, st, VK_OEM_COMMA, false, false, "\xEF\xBC\x8C", -1, "page ,") ||
            !ExpectPunct(gPairActive, cfgPair, st, VK_OEM_PERIOD, false, false, "\xE3\x80\x82", -1, "page .") ||
            !ExpectPunct(gPairActive, cfgPair, st, VK_OEM_2, true, false, "\xEF\xBC\x9F", -1, "page ?") ||
            !ExpectPunct(gPairActive, cfgPair, st, '1', true, false, "\xEF\xBC\x81", -1, "page !") ||
            !ExpectPunct(gPairActive, cfgPair, st, VK_OEM_MINUS, true, false, "\xE2\x80\x94\xE2\x80\x94", -1,
                         "page Shift+- ——")) {
            return 1;
        }
        uint8_t vMinus = 0;
        taishen::DecodedKeyIntent decMinus;
        if (!EvalGraphAndSync(gPairActive, cfgPair, st, VK_OEM_MINUS, false, false, false, vMinus, decMinus) ||
            vMinus != taishen::kKeyVerdictEatAndStep ||
            decMinus.kind != taishen::DecodedKeyIntent::Kind::Other ||
            decMinus.variant != taishen::keyintent::kTagPagePrev) {
            printf("FAIL: '-' with candidates expected PagePrev(8), got v=%u kind=%u var=%u\n",
                   vMinus, static_cast<unsigned>(decMinus.kind), decMinus.variant);
            return 1;
        }
        uint8_t vEqual = 0;
        taishen::DecodedKeyIntent decEqual;
        if (!EvalGraphAndSync(gPairActive, cfgPair, st, VK_OEM_PLUS, false, false, false, vEqual, decEqual) ||
            vEqual != taishen::kKeyVerdictEatAndStep ||
            decEqual.kind != taishen::DecodedKeyIntent::Kind::Other ||
            decEqual.variant != taishen::keyintent::kTagPageNext) {
            printf("FAIL: '=' with candidates expected PageNext(9), got v=%u kind=%u var=%u\n",
                   vEqual, static_cast<unsigned>(decEqual.kind), decEqual.variant);
            return 1;
        }
        printf("STEP7 OK page candidates: ,/./?/! fullwidth & -/= page & Shift+- dash\n");
    }

    printf("ALL PUNCTUATION TESTS PASSED\n");
    return 0;
}
