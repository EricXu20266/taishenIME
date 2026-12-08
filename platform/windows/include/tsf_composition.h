/// TSF 组合管理 — 声明
///
/// 对应 SPEC: docs/modules/composition/SPEC.md
/// 覆盖 DEV-TRACKER: 0.1.7 选词上屏（候选→TSF 文本提交）
///
/// 负责在目标应用文档中创建/更新/提交 TSF 组合：
///   - StartComposition: 首个拼音字母输入时创建组合
///   - UpdateComposition: 后续拼音字母/退格时更新组合文本
///   - CommitComposition: 选词/ESC 时提交（上屏汉字）

#pragma once

#include <windows.h>
#include <msctf.h>
#include <string>

namespace taishen {

/// 泰深内部合成按键事件的特征标识（'TAIS'），用于区分用户真实物理按键
constexpr ULONG_PTR kSynthesizedExtraInfo = 0x54414953;

/// 行内组合串是否被宿主真正接收（V0.6.x 能力探测）。
/// SetText 后立刻回读 range：读得回文本说明组合串进了宿主文档；
/// 读不回（长度 0）说明宿主没接受——典型是自绘引擎的游戏聊天框。
/// 候选窗据此决定要不要补画拼音行，不按进程名特调。
extern bool g_inlineCompositionReadable;

/// TSF 组合管理类
class CTsfComposition : public ITfCompositionSink
{
public:
    CTsfComposition();
    virtual ~CTsfComposition();

    // IUnknown
    STDMETHODIMP QueryInterface(REFIID riid, void** ppvObj) override;
    STDMETHODIMP_(ULONG) AddRef() override;
    STDMETHODIMP_(ULONG) Release() override;

    // ITfCompositionSink — 组合被外部结束（应用撤销等）时回调
    STDMETHODIMP OnCompositionTerminated(TfEditCookie ec,
                                         ITfComposition* pComposition) override;

    /// 在编辑会话中启动组合（首个拼音字母输入时调用）
    /// @param ec      编辑会话 cookie（由 RequestEditSession 提供）
    /// @param pic     目标上下文
    /// @param pinyin  当前拼音串（UTF-8）
    HRESULT StartComposition(TfEditCookie ec, ITfContext* pic,
                             const std::string& pinyin);

    /// 在编辑会话中更新组合文本（后续拼音字母/退格时调用）
    /// @param convertedChars 已选前缀的宽字符数（组词态分段着色用，0 = 整段待选）
    /// @param cursorChars    组合内光标宽字符位置（S2.2，-1 = 保持末尾）
    HRESULT UpdateComposition(TfEditCookie ec, ITfContext* pic,
                              const std::string& pinyin,
                              LONG convertedChars = 0,
                              int cursorChars = -1);

    /// 在编辑会话中提交组合（选词/ESC 时调用）
    /// @param text            要上屏的文本（UTF-8，选词时为汉字，ESC 时为空=撤销）
    /// @param caretOffset     提交后光标定位偏移（配对符号=开符号后字符数）。-1 = 不处理
    /// @param digitFollowText 非空且无活跃组合时，若光标前 1 个文档字符为 ASCII 数字（0-9），
    ///                        优先提交该半角小数点（"."），防止内存标志位丢失导致 1.9 变 1。9
    HRESULT CommitComposition(TfEditCookie ec, ITfContext* pic,
                              const std::string& text,
                              int caretOffset = -1,
                              const std::string& digitFollowText = "",
                              bool fullWidth = false);

    /// 组合是否活跃
    bool IsActive() const { return m_pComposition != nullptr; }

    /// 强制结束组合（Deactivate 等清理场景）
    void Reset() { m_pComposition = nullptr; }

private:
    // UTF-8 → 宽字符串
    static std::wstring Utf8ToWide(const std::string& utf8);

    // 在编辑会话内将组合文本替换为指定内容
    // convertedChars：已选前缀的宽字符数，用于分段显示属性
    // applyAttributes：是否写入分段属性。Commit 路径必须传 false——
    //   即将进文档的文字不能再挂 TF_ATTR_INPUT（会带虚线下划线且属性残留）。
    HRESULT ReplaceCompositionText(TfEditCookie ec, ITfContext* pic,
                                   const std::wstring& text,
                                   LONG convertedChars = 0,
                                   bool applyAttributes = true,
                                   int cursorChars = -1);

    // 把文档选区折叠到上屏文本末尾（组合已结束的 range）
    // 缺这一步时，宿主在 EndComposition 后可能把组合 range 继续当作选区，
    // 表现为「上屏文字保持选中，继续输入即替换」。
    static void CollapseSelectionToEnd(TfEditCookie ec, ITfContext* pic,
                                       ITfRange* pRange);

    // V0.4.x 配对符号光标定位：SendInput VK_LEFT 模拟左箭头
    // 所有 TSF range 方案均被 Scintilla 锁死（15 次实证），
    // SendInput 走 Windows 原生输入层，完全绕过 TSF。
    static void SendLeftArrow(int count, bool handleShift);

    // IUnknown 引用计数
    LONG m_cRef;
    // 当前组合（nullptr = 无组合）
    ITfComposition* m_pComposition;
};

} // namespace taishen
