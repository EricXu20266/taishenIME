/// TSF 组合管理 — 实现
///
/// 对应 SPEC: docs/modules/composition/SPEC.md
/// 组合流程：
///   StartComposition → ITfContextComposition::StartComposition(光标位置, sink)
///   UpdateComposition → 组合 range 的 SetText(拼音串)
///   CommitComposition → 组合 range 的 SetText(汉字) + EndComposition
///
/// V0.4.x 配对符号光标定位：SendInput VK_LEFT
///   Scintilla 的 TSF 实现在编辑会话后锁死所有 range 位移
///   （ShiftEnd/ShiftStart 全部 shifted=0，15 次方案实证），
///   SetSelection 返回 OK 但被忽略。最终用 SendInput 模拟
///   左箭头键——走 Windows 原生输入层，与 TSF 完全解耦。

#include "tsf_composition.h"
#include "debug_log.h"
#include "display_attributes.h"
#include "tsf_keyevent.h"

#include <vector>

namespace taishen {

/// 行内组合串能力探测结果（声明见 tsf_composition.h）。
/// 初值 true：普通应用默认视作行内可用，探到读不回时翻成 false。
bool g_inlineCompositionReadable = true;

// UTF-8 → 宽字符串
std::wstring CTsfComposition::Utf8ToWide(const std::string& utf8)
{
    if (utf8.empty()) {
        return std::wstring();
    }
    const int len = MultiByteToWideChar(CP_UTF8, 0, utf8.c_str(),
                                        static_cast<int>(utf8.size()),
                                        nullptr, 0);
    if (len <= 0) {
        return std::wstring();
    }
    std::wstring result(static_cast<size_t>(len), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, utf8.c_str(),
                        static_cast<int>(utf8.size()), &result[0], len);
    return result;
}

// ---------------------------------------------------------------------------
// 构造/析构
// ---------------------------------------------------------------------------
CTsfComposition::CTsfComposition()
    : m_cRef(1), m_pComposition(nullptr)
{
}

CTsfComposition::~CTsfComposition()
{
}

// ---------------------------------------------------------------------------
// IUnknown
// ---------------------------------------------------------------------------
STDMETHODIMP CTsfComposition::QueryInterface(REFIID riid, void** ppvObj)
{
    if (ppvObj == nullptr) {
        return E_POINTER;
    }
    *ppvObj = nullptr;
    if (IsEqualIID(riid, IID_IUnknown) ||
        IsEqualIID(riid, IID_ITfCompositionSink)) {
        *ppvObj = static_cast<ITfCompositionSink*>(this);
    } else {
        return E_NOINTERFACE;
    }
    AddRef();
    return S_OK;
}

STDMETHODIMP_(ULONG) CTsfComposition::AddRef()
{
    return InterlockedIncrement(&m_cRef);
}

STDMETHODIMP_(ULONG) CTsfComposition::Release()
{
    const ULONG ref = InterlockedDecrement(&m_cRef);
    if (ref == 0) {
        delete this;
    }
    return ref;
}

// ---------------------------------------------------------------------------
// ITfCompositionSink — 组合被外部结束（应用撤销等）
// ---------------------------------------------------------------------------
STDMETHODIMP CTsfComposition::OnCompositionTerminated(
    TfEditCookie /*ec*/, ITfComposition* /*pComposition*/)
{
    m_pComposition = nullptr;
    return S_OK;
}

// ---------------------------------------------------------------------------
// 组合操作
// ---------------------------------------------------------------------------

HRESULT CTsfComposition::StartComposition(TfEditCookie ec, ITfContext* pic,
                                          const std::string& pinyin)
{
    if (pic == nullptr) {
        return E_POINTER;
    }

    if (m_pComposition != nullptr) {
        m_pComposition->EndComposition(ec);
        m_pComposition = nullptr;
    }

    TF_SELECTION selection = {};
    ULONG fetched = 0;
    HRESULT hr = pic->GetSelection(ec, TF_DEFAULT_SELECTION, 1,
                                   &selection, &fetched);
    if (FAILED(hr) || fetched == 0 || selection.range == nullptr) {
        return E_FAIL;
    }

    ITfContextComposition* pContextComp = nullptr;
    hr = pic->QueryInterface(IID_ITfContextComposition,
                             reinterpret_cast<void**>(&pContextComp));
    if (SUCCEEDED(hr) && pContextComp != nullptr) {
        hr = pContextComp->StartComposition(ec, selection.range,
                                            this, &m_pComposition);
        pContextComp->Release();
        if (SUCCEEDED(hr) && m_pComposition != nullptr) {
            const std::wstring text = Utf8ToWide(pinyin);
            hr = selection.range->SetText(ec, 0, text.c_str(),
                                          static_cast<LONG>(text.size()));
            // 起始帧没有已选前缀：整段按「待选拼音」着色
            if (SUCCEEDED(hr)) {
                taishen::ApplyCompositionDisplayAttributes(
                    ec, pic, selection.range, 0,
                    static_cast<LONG>(text.size()));
                // 能力探测：与 ReplaceCompositionText 同源。
                // 原来只在 Update 探测，首键走 Start 的宿主探针永不执行，
                // g_inlineCompositionReadable 恒 true → 候选窗拼音行被隐藏。
                if (!text.empty()) {
                    wchar_t probe[64] = {0};
                    ULONG got = 0;
                    const HRESULT hrRead =
                        selection.range->GetText(ec, 0, probe, 63, &got);
                    g_inlineCompositionReadable = (SUCCEEDED(hrRead) && got > 0);
                }
            }
        }
    }

    if (selection.range != nullptr) {
        selection.range->Release();
    }
    // V0.6.x 诊断：Wow 等宿主经 msctfime 桥接时 StartComposition 可能直接失败，
    // 失败会导致组合串全程不存在（用户表现为「输入框里看不到拼音」）
    taishen::DebugLog("StartComposition: len=" + std::to_string(pinyin.size()) +
                      (SUCCEEDED(hr) ? " hr=OK" : " hr=FAIL") +
                      (m_pComposition != nullptr ? " comp=Y" : " comp=N"));
    return hr;
}

HRESULT CTsfComposition::UpdateComposition(TfEditCookie ec, ITfContext* pic,
                                           const std::string& pinyin,
                                           LONG convertedChars,
                                           int cursorChars)
{
    if (m_pComposition == nullptr) {
        return StartComposition(ec, pic, pinyin);
    }
    return ReplaceCompositionText(ec, pic, Utf8ToWide(pinyin), convertedChars, true, cursorChars);
}

namespace {

/// 在有效读锁/读写锁内探测宿主文档当前光标前 1 个字符是否为 ASCII 数字（0-9）。
/// 选区非空（用户选中了一段文本准备替换）时不视作「紧跟数字后输入」。
bool IsCharBeforeCaretAsciiDigit(TfEditCookie ec, ITfContext* pic)
{
    if (pic == nullptr) {
        return false;
    }
    TF_SELECTION sel = {};
    ULONG fetched = 0;
    if (FAILED(pic->GetSelection(ec, TF_DEFAULT_SELECTION, 1, &sel, &fetched)) ||
        fetched == 0 || sel.range == nullptr) {
        return false;
    }
    bool isDigit = false;
    BOOL selEmpty = FALSE;
    if (SUCCEEDED(sel.range->IsEmpty(ec, &selEmpty)) && selEmpty) {
        ITfRange* pProbe = nullptr;
        if (SUCCEEDED(sel.range->Clone(&pProbe)) && pProbe != nullptr) {
            LONG shifted = 0;
            if (SUCCEEDED(pProbe->Collapse(ec, TF_ANCHOR_START)) &&
                SUCCEEDED(pProbe->ShiftStart(ec, -1, &shifted, nullptr)) &&
                shifted == -1) {
                wchar_t ch[2] = {0};
                ULONG got = 0;
                if (SUCCEEDED(pProbe->GetText(ec, 0, ch, 1, &got)) && got == 1) {
                    isDigit = (ch[0] >= L'0' && ch[0] <= L'9');
                }
            }
            pProbe->Release();
        }
    }
    sel.range->Release();
    return isDigit;
}

} // namespace

HRESULT CTsfComposition::CommitComposition(TfEditCookie ec, ITfContext* pic,
                                           const std::string& text,
                                           int caretOffset,
                                           const std::string& digitFollowText,
                                           bool fullWidth)
{
    std::string effectiveText = text;
    if (!digitFollowText.empty() && m_pComposition == nullptr &&
        IsCharBeforeCaretAsciiDigit(ec, pic)) {
        effectiveText = digitFollowText;
    }
    // 0.1.49 全/半角：全角模式把 ASCII 提交文本转全角（中文原样）
    const std::string outText =
        fullWidth
            ? taishen::WideToUtf8(taishen::ToFullWidth(Utf8ToWide(effectiveText)))
            : effectiveText;
    if (m_pComposition == nullptr) {
        if (outText.empty()) {
            return S_OK;
        }
        // V0.4.x 配对符号：无活跃拼音 → 直接 SetText（不走组合）
        if (caretOffset >= 0) {
            std::wstring wtext = Utf8ToWide(outText);
            TF_SELECTION sel = {};
            ULONG fetched = 0;
            HRESULT hr = pic->GetSelection(ec, TF_DEFAULT_SELECTION,
                                           1, &sel, &fetched);
            if (FAILED(hr) || fetched == 0 || sel.range == nullptr) {
                return E_FAIL;
            }
            hr = sel.range->SetText(ec, 0, wtext.c_str(),
                                    static_cast<LONG>(wtext.size()));
            sel.range->Release();
            if (SUCCEEDED(hr)) {
                SendLeftArrow(caretOffset, true);
            }
            taishen::DebugLog("CommitComposition(direct): text=" + effectiveText +
                              " caretOffset=" + std::to_string(caretOffset) +
                              " hr=" + (SUCCEEDED(hr) ? "OK" : "FAIL"));
            return hr;
        }

        // 普通路径：先建组合再提交
        HRESULT hrStart = StartComposition(ec, pic, "");
        if (FAILED(hrStart)) {
            return hrStart;
        }
    }

    // 0.1.71 先取组合 range 的副本：结束组合后还要把文档选区折叠到文本末尾。
    // 部分宿主（含经 msctfime 桥接的游戏聊天框）在 EndComposition 后不主动
    // 移动文档选区，组合 range 仍被当作选区 → 上屏文字保持选中，再输入即替换。
    ITfRange* pCommitRange = nullptr;
    if (m_pComposition != nullptr) {
        if (FAILED(m_pComposition->GetRange(&pCommitRange))) {
            pCommitRange = nullptr;
        }
    }

    // 替换组合文本 → 结束组合
    // 上屏文本不写分段属性：它马上进文档，不该再挂未转换标记
    HRESULT hr = ReplaceCompositionText(ec, pic, Utf8ToWide(outText), 0, false);
    if (m_pComposition != nullptr) {
        m_pComposition->EndComposition(ec);
        m_pComposition = nullptr;
    }
    if (SUCCEEDED(hr)) {
        CollapseSelectionToEnd(ec, pic, pCommitRange);
    }
    if (pCommitRange != nullptr) {
        pCommitRange->Release();
    }

    // V0.4.x 配对符号光标定位：SendInput VK_LEFT
    if (caretOffset >= 0 && SUCCEEDED(hr)) {
        SendLeftArrow(caretOffset, true);
    }

    taishen::DebugLog("CommitComposition: text=" + effectiveText +
                      " caretOffset=" + std::to_string(caretOffset) +
                      " hr=" + (SUCCEEDED(hr) ? "OK" : "FAIL"));
    return hr;
}

// ---------------------------------------------------------------------------
// SendLeftArrow — V0.4.x 配对符号光标定位
// 15 次方案实证：Scintilla 编辑会话后锁死所有 TSF range 位移。
// SendInput 走 Windows 原生输入层，Shift 按下时临时释放再恢复。
// ---------------------------------------------------------------------------
void CTsfComposition::SendLeftArrow(int count, bool handleShift)
{
    if (count <= 0) {
        return;
    }

    const bool shiftHeld = handleShift &&
        (GetAsyncKeyState(VK_SHIFT) & 0x8000) != 0;
    const size_t eventCount = static_cast<size_t>(count) * 2U +
                              (shiftHeld ? 2U : 0U);
    std::vector<INPUT> inputs(eventCount);
    size_t n = 0;
    if (shiftHeld) {
        inputs[n].type = INPUT_KEYBOARD;
        inputs[n].ki.wVk = VK_SHIFT;
        inputs[n].ki.dwFlags = KEYEVENTF_KEYUP;
        inputs[n].ki.dwExtraInfo = kSynthesizedExtraInfo;
        ++n;
    }
    for (int i = 0; i < count; ++i) {
        inputs[n].type = INPUT_KEYBOARD;
        inputs[n].ki.wVk = VK_LEFT;
        inputs[n].ki.dwExtraInfo = kSynthesizedExtraInfo;
        ++n;
        inputs[n].type = INPUT_KEYBOARD;
        inputs[n].ki.wVk = VK_LEFT;
        inputs[n].ki.dwFlags = KEYEVENTF_KEYUP;
        inputs[n].ki.dwExtraInfo = kSynthesizedExtraInfo;
        ++n;
    }
    if (shiftHeld) {
        inputs[n].type = INPUT_KEYBOARD;
        inputs[n].ki.wVk = VK_SHIFT;
        inputs[n].ki.dwExtraInfo = kSynthesizedExtraInfo;
        ++n;
    }
    const UINT sent = SendInput(static_cast<UINT>(n), inputs.data(), sizeof(INPUT));
    taishen::DebugLog("SendLeftArrow: count=" + std::to_string(count) +
                      " shiftHeld=" + (shiftHeld ? "Y" : "N") +
                      " sent=" + std::to_string(sent));
}

// ---------------------------------------------------------------------------
// ReplaceCompositionText
// ---------------------------------------------------------------------------
HRESULT CTsfComposition::ReplaceCompositionText(TfEditCookie ec,
                                                ITfContext* pic,
                                                const std::wstring& text,
                                                LONG convertedChars,
                                                bool applyAttributes,
                                                int cursorChars)
{
    if (pic == nullptr || m_pComposition == nullptr) {
        return E_POINTER;
    }

    ITfRange* pRange = nullptr;
    HRESULT hr = m_pComposition->GetRange(&pRange);
    if (FAILED(hr) || pRange == nullptr) {
        return hr;
    }

    hr = pRange->SetText(ec, 0, text.c_str(), static_cast<LONG>(text.size()));

    // 分段显示属性：已选汉字与剩余拼音在宿主里用两种样式呈现
    // 必须在 Collapse 之前应用——此时 range 仍覆盖刚写入的整段文本。
    // Commit 路径（applyAttributes=false）：即将进文档的文字不写组合属性，
    // 否则 TF_ATTR_INPUT 会跟着上屏，EndComposition 后也没人清。
    if (SUCCEEDED(hr) && applyAttributes) {
        taishen::ApplyCompositionDisplayAttributes(ec, pic, pRange,
                                                   convertedChars,
                                                   static_cast<LONG>(text.size()));
    }

    // V0.6.x 能力探测：写入后立刻回读，判断宿主是否真的接收了组合串。
    // 读不回文本的宿主（自绘引擎的游戏聊天框）需要候选窗补画拼音行。
    // 空串（ESC 撤销 / Commit 清空）不代表读不回，跳过——否则一次 ESC
    // 就把 g_inlineCompositionReadable 误置 false（审计 P2）。
    if (SUCCEEDED(hr) && !text.empty()) {
        wchar_t probe[64] = {0};
        ULONG got = 0;
        const HRESULT hrRead = pRange->GetText(ec, 0, probe, 63, &got);
        g_inlineCompositionReadable = (SUCCEEDED(hrRead) && got > 0);
    }

    // S2.2：用户移动拼音光标后同步文档内组合光标位置；-1 或 >= 长度时留在末尾
    ITfRange* pCaret = nullptr;
    if (SUCCEEDED(hr) && applyAttributes && cursorChars >= 0 &&
        cursorChars < static_cast<int>(text.size())) {
        if (SUCCEEDED(pRange->Clone(&pCaret)) && pCaret != nullptr) {
            LONG shifted = 0;
            if (SUCCEEDED(pCaret->Collapse(ec, TF_ANCHOR_START)) &&
                (cursorChars == 0 ||
                 SUCCEEDED(pCaret->ShiftEnd(ec, static_cast<LONG>(cursorChars),
                                            &shifted, nullptr))) &&
                SUCCEEDED(pCaret->Collapse(ec, TF_ANCHOR_END))) {
                // 延迟到 m_pComposition->ShiftEnd 之后再调用 SetSelection
            } else {
                pCaret->Release();
                pCaret = nullptr;
            }
        }
    }

    if (SUCCEEDED(hr)) {
        pRange->Collapse(ec, TF_ANCHOR_END);
        m_pComposition->ShiftEnd(ec, pRange);
        pRange->Release();
        pRange = nullptr;
        if (pCaret != nullptr) {
            TF_SELECTION sel = {};
            sel.range = pCaret;
            sel.style.ase = TF_AE_NONE;
            sel.style.fInterimChar = FALSE;
            pic->SetSelection(ec, 1, &sel);
            pCaret->Release();
            pCaret = nullptr;
        }
    }
    if (pCaret != nullptr) {
        pCaret->Release();
    }

    if (pRange != nullptr) {
        pRange->Release();
    }
    taishen::DebugLog("ReplaceCompositionText: len=" + std::to_string(text.size()) +
                      (SUCCEEDED(hr) ? " hr=OK" : " hr=FAIL") +
                      (g_inlineCompositionReadable ? " readback=Y" : " readback=N"));
    return hr;
}

// ---------------------------------------------------------------------------
// CollapseSelectionToEnd — 上屏后把文档选区折叠到文本末尾
// 组合已结束时，把 range 克隆一份 collapse 到 TF_ANCHOR_END，再 SetSelection。
// 宿主（尤其经 msctfime 转发的游戏 UI）若自身不移动选区，组合 range 会继续
// 覆盖上屏文字，表现为「文字被选中，继续输入即替换」。
// ---------------------------------------------------------------------------
void CTsfComposition::CollapseSelectionToEnd(TfEditCookie ec, ITfContext* pic,
                                             ITfRange* pRange)
{
    if (pic == nullptr || pRange == nullptr) {
        return;
    }
    ITfRange* pCaret = nullptr;
    if (FAILED(pRange->Clone(&pCaret)) || pCaret == nullptr) {
        return;
    }
    if (SUCCEEDED(pCaret->Collapse(ec, TF_ANCHOR_END))) {
        TF_SELECTION sel = {};
        sel.range = pCaret;
        sel.style.ase = TF_AE_NONE;
        sel.style.fInterimChar = FALSE;
        const HRESULT hrSel = pic->SetSelection(ec, 1, &sel);
        taishen::DebugLog(std::string("CommitComposition: collapse selection hr=") +
                          (SUCCEEDED(hrSel) ? "OK" : "FAIL"));
    }
    pCaret->Release();
}

} // namespace taishen
