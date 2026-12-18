/// 宿主侧冻结解释器（`crates/interp`）C FFI 绑定、`EditStateCache` 与 postcard/Base64 零依赖编解码。
///
/// 对应 `docs/ARCHITECTURE-OMNIPLATFORM.md` §3.4 / §3.10 / §4.1 及 `IMPLEMENTATION-PLAN-OMNIPLATFORM.md` S0.5-5 / S0.5-6。
/// 全部 C FFI 签名严格锁定为 3 入口（`taishen_interp_load` / `taishen_interp_key` / `taishen_interp_spec_match`）。

#pragma once

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

#include "generated_key_intent_tags.h"

#ifdef __cplusplus
extern "C" {
#endif

struct TaishenClassifyGraph;

/// 校验 ISA 版本、内容哈希与无回跳 DAG，安装到进程内唯一活跃槽位并返回只读句柄；失败返回 nullptr。
const TaishenClassifyGraph* taishen_interp_load(const uint8_t* graph_ptr, size_t graph_len);

/// 吞键判定 + 意图翻译（零堆分配）。返回值：0 = Pass，1 = Eat，2 = EatAndStep。
uint8_t taishen_interp_key(const TaishenClassifyGraph* graph,
                           const uint8_t* state_ptr,
                           size_t state_len,
                           uint32_t code,
                           uint32_t mods,
                           uint32_t caps,
                           uint8_t* intent_out,
                           size_t intent_cap,
                           size_t* intent_len);

/// 投机帧查找入口（S4-2 落地，当前恒返回 -1）。
int32_t taishen_interp_spec_match(const uint8_t* frames_ptr,
                                  size_t frames_len,
                                  uint64_t state_hash,
                                  uint32_t epoch,
                                  const uint8_t* intent_ptr,
                                  size_t intent_len);

#ifdef __cplusplus
}
#endif

namespace taishen {

/// 宿主侧冻结解释器支持的 ISA 版本号（与 `crates/schema/protocol.toml` isa_version 对齐）
constexpr uint16_t kSupportedInterpIsa = 2;

/// `protocol::EditState` 编码长度上限（N4：≤ 2048 字节）
constexpr size_t kEditStateMaxBytes = 2048;
constexpr size_t kEditStateBufferCap = 128;

/// `protocol::ModeBits` 位掩码
constexpr uint16_t kModeBitAscii = 1u << 0;
constexpr uint16_t kModeBitAsciiPunct = 1u << 1;
constexpr uint16_t kModeBitFullWidth = 1u << 2;
constexpr uint16_t kModeBitTraditional = 1u << 3;
constexpr uint16_t kModeBitVimApp = 1u << 4;
constexpr uint16_t kModeBitSecure = 1u << 5;

/// `protocol::Mods` 位掩码（v1.4.1 K3：全部修饰键与小键盘位显式传入）
constexpr uint32_t kInterpModShift = 1u << 0;
constexpr uint32_t kInterpModCtrl = 1u << 1;
constexpr uint32_t kInterpModAlt = 1u << 2;
constexpr uint32_t kInterpModSuper = 1u << 3;
constexpr uint32_t kInterpModKeypad = 1u << 4;

/// `protocol::CapsMode` 编码
constexpr uint32_t kInterpCapsLower = 0;
constexpr uint32_t kInterpCapsShiftUpper = 1;
constexpr uint32_t kInterpCapsLock = 2;

/// `protocol::KeyVerdict` 编码
constexpr uint8_t kKeyVerdictPass = 0;
constexpr uint8_t kKeyVerdictEat = 1;
constexpr uint8_t kKeyVerdictEatAndStep = 2;

/// `protocol::SpecialMode` 编码
constexpr uint8_t kSpecialModeNone = 0;
constexpr uint8_t kSpecialModeCalculator = 1;
constexpr uint8_t kSpecialModeNumberUpper = 2;
constexpr uint8_t kSpecialModeUnicode = 3;

/// 按当前键盘修饰键快照构造冻结解释器输入位掩码（与 `protocol::Mods`/`CapsMode` 逐位对齐）
inline void BuildInterpModsAndCaps(bool shiftDown,
                                   bool ctrlDown,
                                   bool altDown,
                                   bool superDown,
                                   bool keypad,
                                   bool capsLock,
                                   uint32_t& outMods,
                                   uint32_t& outCaps)
{
    outMods = (shiftDown ? kInterpModShift : 0u) |
              (ctrlDown ? kInterpModCtrl : 0u) |
              (altDown ? kInterpModAlt : 0u) |
              (superDown ? kInterpModSuper : 0u) |
              (keypad ? kInterpModKeypad : 0u);
    // E1：对齐 macOS taishen_input_letter 的 shifted != caps_lock 口径——
    // CapsLock+Shift 同按时 Shift 抵消 CapsLock 产出小写；仅两者不同才大写。
    if (capsLock != shiftDown) {
        outCaps = capsLock ? kInterpCapsLock : kInterpCapsShiftUpper;
    } else {
        outCaps = kInterpCapsLower;
    }
}

/// DLL 侧极薄 `EditState` 缓存（替代旧远程镜像中的吞键语义字段，S0.5-5）。
///
/// 严格只缓存 `protocol::EditState` 字段及服务端推送的权威 postcard 字节流，不含任何吞键判定逻辑。
struct EditStateCache {
    std::string bufferUtf8;
    uint8_t cursor = 0;
    uint16_t modeBits = 0;
    uint8_t special = kSpecialModeNone;
    bool semicolonActive = false;
    bool inCompose = false;
    uint8_t pageLen = 0;
    bool doubleQuoteOpen = false;
    bool singleQuoteOpen = false;
    bool afterDigit = false;
    uint16_t pageCursor = 0;
    uint64_t memoryEpoch = 0;
    uint64_t viewRev = 0;
    uint64_t lastTsMs = 0;
    std::vector<uint8_t> serverPostcardBytes;

    bool IsAscii() const { return (modeBits & kModeBitAscii) != 0; }
    void SetAscii(bool on) { SetModeBit(kModeBitAscii, on); }

    bool IsAsciiPunct() const { return (modeBits & kModeBitAsciiPunct) != 0; }
    void SetAsciiPunct(bool on) { SetModeBit(kModeBitAsciiPunct, on); }

    bool IsFullWidth() const { return (modeBits & kModeBitFullWidth) != 0; }
    void SetFullWidth(bool on) { SetModeBit(kModeBitFullWidth, on); }

    bool IsTraditional() const { return (modeBits & kModeBitTraditional) != 0; }
    void SetTraditional(bool on) { SetModeBit(kModeBitTraditional, on); }

    bool IsVimApp() const { return (modeBits & kModeBitVimApp) != 0; }
    void SetVimApp(bool on) { SetModeBit(kModeBitVimApp, on); }

    bool IsSecure() const { return (modeBits & kModeBitSecure) != 0; }
    void SetSecure(bool on) { SetModeBit(kModeBitSecure, on); }

    bool HasBuffer() const { return !bufferUtf8.empty(); }

    void ClearComposition()
    {
        bufferUtf8.clear();
        cursor = 0;
        special = kSpecialModeNone;
        semicolonActive = false;
        inCompose = false;
        pageLen = 0;
        pageCursor = 0;
    }

private:
    void SetModeBit(uint16_t bit, bool on)
    {
        if (on) {
            modeBits |= bit;
        } else {
            modeBits &= static_cast<uint16_t>(~bit);
        }
    }
};

namespace detail {

inline bool WritePostcardVarintU64(uint64_t v, uint8_t* out, size_t cap, size_t& pos)
{
    do {
        if (pos >= cap) {
            return false;
        }
        uint8_t byte = static_cast<uint8_t>(v & 0x7Fu);
        v >>= 7;
        if (v != 0) {
            byte |= 0x80u;
        }
        out[pos++] = byte;
    } while (v != 0);
    return true;
}

inline bool WritePostcardByte(uint8_t b, uint8_t* out, size_t cap, size_t& pos)
{
    if (pos >= cap) {
        return false;
    }
    out[pos++] = b;
    return true;
}

inline bool ReadPostcardVarintU64(const uint8_t* data, size_t len, size_t& pos, uint64_t& out)
{
    out = 0;
    unsigned shift = 0;
    while (pos < len && shift < 64u) {
        const uint8_t b = data[pos++];
        out |= static_cast<uint64_t>(b & 0x7Fu) << shift;
        if ((b & 0x80u) == 0) {
            return true;
        }
        shift += 7u;
    }
    return false;
}

inline bool ReadPostcardCharUtf8(const uint8_t* data,
                                 size_t len,
                                 size_t& pos,
                                 char outUtf8[8],
                                 uint8_t& outLen)
{
    uint64_t byteLen = 0;
    if (!ReadPostcardVarintU64(data, len, pos, byteLen) || byteLen == 0 || byteLen > 4 ||
        pos + static_cast<size_t>(byteLen) > len) {
        return false;
    }
    outLen = static_cast<uint8_t>(byteLen);
    std::memcpy(outUtf8, data + pos, outLen);
    outUtf8[outLen] = '\0';
    pos += outLen;
    return true;
}

inline size_t Utf8CharSpan(const std::string& s, size_t idx)
{
    if (idx >= s.size()) {
        return 0;
    }
    const unsigned char lead = static_cast<unsigned char>(s[idx]);
    size_t len = 1;
    if (lead < 0x80u) {
        len = 1;
    } else if ((lead & 0xE0u) == 0xC0u) {
        len = 2;
    } else if ((lead & 0xF0u) == 0xE0u) {
        len = 3;
    } else if ((lead & 0xF8u) == 0xF0u) {
        len = 4;
    }
    if (idx + len > s.size()) {
        return 1;
    }
    return len;
}

} // namespace detail

/// 将 `EditStateCache` 零堆分配编码为 `protocol::EditState` postcard 线格式（返回写入字节数，失败返回 0）。
///
/// 字段顺序严格对应 `crates/protocol/src/lib.rs::EditState`：
///   buffer(Vec<char,128>) | cursor(u8) | compose_stack(Vec<u8,16>) | mode(u16 varint) |
///   special(enum varint) | semicolon_active(bool) | in_compose(bool) | page_len(u8) |
///   punct(3 bool) | rolling_cjk(Vec<char,32>) | page_cursor(u16 varint) |
///   memory_epoch(u64 varint) | view_rev(u64 varint) | last_ts_ms(u64 varint)
inline size_t EncodeEditStatePostcard(const EditStateCache& st, uint8_t* out, size_t cap)
{
    if (out == nullptr || cap == 0) {
        return 0;
    }
    size_t pos = 0;

    // 1. buffer: heapless::Vec<char, 128>
    size_t charCount = 0;
    for (size_t i = 0; i < st.bufferUtf8.size() && charCount < kEditStateBufferCap;) {
        i += detail::Utf8CharSpan(st.bufferUtf8, i);
        ++charCount;
    }
    if (!detail::WritePostcardVarintU64(charCount, out, cap, pos)) {
        return 0;
    }
    size_t emitted = 0;
    for (size_t i = 0; i < st.bufferUtf8.size() && emitted < charCount;) {
        const size_t span = detail::Utf8CharSpan(st.bufferUtf8, i);
        if (!detail::WritePostcardVarintU64(span, out, cap, pos)) {
            return 0;
        }
        if (pos + span > cap) {
            return 0;
        }
        std::memcpy(out + pos, st.bufferUtf8.data() + i, span);
        pos += span;
        i += span;
        ++emitted;
    }

    // 2. cursor: u8（上限钳位到 charCount）
    const uint8_t clampedCursor =
        static_cast<uint8_t>((std::min)(static_cast<size_t>(st.cursor), charCount));
    if (!detail::WritePostcardByte(clampedCursor, out, cap, pos)) {
        return 0;
    }

    // 3. compose_stack: heapless::Vec<u8, 16>（当前 S0.5 置空，α 投影不读取）
    if (!detail::WritePostcardVarintU64(0, out, cap, pos)) {
        return 0;
    }

    // 4. mode: ModeBits(u16)
    if (!detail::WritePostcardVarintU64(st.modeBits, out, cap, pos)) {
        return 0;
    }

    // 5. special: SpecialMode (0..=3)
    const uint8_t clampedSpecial = (st.special <= kSpecialModeUnicode) ? st.special : kSpecialModeNone;
    if (!detail::WritePostcardVarintU64(clampedSpecial, out, cap, pos)) {
        return 0;
    }

    // 6. semicolon_active, in_compose, page_len
    const uint8_t clampedPageLen = (st.pageLen <= 10) ? st.pageLen : 10;
    if (!detail::WritePostcardByte(st.semicolonActive ? 1u : 0u, out, cap, pos) ||
        !detail::WritePostcardByte(st.inCompose ? 1u : 0u, out, cap, pos) ||
        !detail::WritePostcardByte(clampedPageLen, out, cap, pos)) {
        return 0;
    }

    // 7. punct: PunctState { double_quote_open, single_quote_open, after_digit }
    if (!detail::WritePostcardByte(st.doubleQuoteOpen ? 1u : 0u, out, cap, pos) ||
        !detail::WritePostcardByte(st.singleQuoteOpen ? 1u : 0u, out, cap, pos) ||
        !detail::WritePostcardByte(st.afterDigit ? 1u : 0u, out, cap, pos)) {
        return 0;
    }

    // 8. rolling_cjk: heapless::Vec<char, 32>（当前 S0.5 置空，α 投影不读取）
    if (!detail::WritePostcardVarintU64(0, out, cap, pos)) {
        return 0;
    }

    // 9. page_cursor, memory_epoch, view_rev, last_ts_ms
    if (!detail::WritePostcardVarintU64(st.pageCursor, out, cap, pos) ||
        !detail::WritePostcardVarintU64(st.memoryEpoch, out, cap, pos) ||
        !detail::WritePostcardVarintU64(st.viewRev, out, cap, pos) ||
        !detail::WritePostcardVarintU64(st.lastTsMs, out, cap, pos)) {
        return 0;
    }

    return pos;
}

/// 标准 RFC 4648 Base64 编码（零外部依赖，用于 IPC v4 传输 `classify.bin` 与 `EditState` postcard）
inline std::string Base64Encode(const uint8_t* data, size_t len)
{
    static constexpr char kTable[] =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    if (data == nullptr || len == 0) {
        return std::string();
    }
    std::string out;
    out.reserve(((len + 2) / 3) * 4);
    size_t i = 0;
    while (i + 3 <= len) {
        const uint32_t v = (static_cast<uint32_t>(data[i]) << 16) |
                           (static_cast<uint32_t>(data[i + 1]) << 8) |
                           static_cast<uint32_t>(data[i + 2]);
        out.push_back(kTable[(v >> 18) & 0x3Fu]);
        out.push_back(kTable[(v >> 12) & 0x3Fu]);
        out.push_back(kTable[(v >> 6) & 0x3Fu]);
        out.push_back(kTable[v & 0x3Fu]);
        i += 3;
    }
    const size_t rem = len - i;
    if (rem == 1) {
        const uint32_t v = static_cast<uint32_t>(data[i]) << 16;
        out.push_back(kTable[(v >> 18) & 0x3Fu]);
        out.push_back(kTable[(v >> 12) & 0x3Fu]);
        out.push_back('=');
        out.push_back('=');
    } else if (rem == 2) {
        const uint32_t v = (static_cast<uint32_t>(data[i]) << 16) |
                           (static_cast<uint32_t>(data[i + 1]) << 8);
        out.push_back(kTable[(v >> 18) & 0x3Fu]);
        out.push_back(kTable[(v >> 12) & 0x3Fu]);
        out.push_back(kTable[(v >> 6) & 0x3Fu]);
        out.push_back('=');
    }
    return out;
}

/// 标准 RFC 4648 Base64 解码（严格校验非法字符与长度，失败返回 false）
inline bool Base64Decode(const std::string& b64, std::vector<uint8_t>& out)
{
    out.clear();
    if (b64.empty()) {
        return true;
    }
    if ((b64.size() % 4) != 0) {
        return false;
    }
    auto valOf = [](unsigned char c) -> int {
        if (c >= 'A' && c <= 'Z') return c - 'A';
        if (c >= 'a' && c <= 'z') return c - 'a' + 26;
        if (c >= '0' && c <= '9') return c - '0' + 52;
        if (c == '+') return 62;
        if (c == '/') return 63;
        return -1;
    };
    out.reserve((b64.size() / 4) * 3);
    for (size_t i = 0; i < b64.size(); i += 4) {
        const int a = valOf(static_cast<unsigned char>(b64[i]));
        const int b = valOf(static_cast<unsigned char>(b64[i + 1]));
        if (a < 0 || b < 0) {
            out.clear();
            return false;
        }
        const bool padC = (b64[i + 2] == '=');
        const bool padD = (b64[i + 3] == '=');
        if ((padC || padD) && (i + 4 != b64.size())) {
            out.clear();
            return false;
        }
        if (padC && !padD) {
            out.clear();
            return false;
        }
        const int c = padC ? 0 : valOf(static_cast<unsigned char>(b64[i + 2]));
        const int d = padD ? 0 : valOf(static_cast<unsigned char>(b64[i + 3]));
        if ((!padC && c < 0) || (!padD && d < 0)) {
            out.clear();
            return false;
        }
        const uint32_t v = (static_cast<uint32_t>(a) << 18) |
                           (static_cast<uint32_t>(b) << 12) |
                           (static_cast<uint32_t>(c) << 6) |
                           static_cast<uint32_t>(d);
        out.push_back(static_cast<uint8_t>((v >> 16) & 0xFFu));
        if (!padC) {
            out.push_back(static_cast<uint8_t>((v >> 8) & 0xFFu));
        }
        if (!padD) {
            out.push_back(static_cast<uint8_t>(v & 0xFFu));
        }
    }
    return true;
}

/// 十六进制编码 16 字节内容哈希（小写 32 字符，对应 `Provenance.classify_graph`）
inline std::string HexEncode16(const uint8_t* bytes16)
{
    static constexpr char kHex[] = "0123456789abcdef";
    std::string out(32, '0');
    for (size_t i = 0; i < 16; ++i) {
        out[i * 2] = kHex[(bytes16[i] >> 4) & 0xFu];
        out[i * 2 + 1] = kHex[bytes16[i] & 0xFu];
    }
    return out;
}

/// 从原始 TSCG 头快速解析 `isa_version`（仅用于诊断与不支持 ISA 识别，权威校验仍由 `taishen_interp_load` 完成）
inline uint16_t PeekTscgIsaVersion(const uint8_t* data, size_t len)
{
    if (data == nullptr || len < 6) {
        return 0;
    }
    if (data[0] != 'T' || data[1] != 'S' || data[2] != 'C' || data[3] != 'G') {
        return 0;
    }
    return static_cast<uint16_t>(data[4]) | (static_cast<uint16_t>(data[5]) << 8);
}

/// 从 `taishen_interp_key` / `ClassifySync` 返回的 postcard 意图字节流零堆分配解码结果（S2-3）。
struct DecodedKeyIntent {
    enum class Kind : uint8_t {
        None = 0,
        Char,
        PunctPair,
        Other,
    };
    Kind kind = Kind::None;
    uint32_t variant = 0;
    char openUtf8[8] = {0};
    uint8_t openLen = 0;
    char closeUtf8[8] = {0};
    uint8_t closeLen = 0;
    int8_t caretDelta = 0;

    bool IsTextOutput() const
    {
        return kind == Kind::Char || kind == Kind::PunctPair;
    }

    std::string TextUtf8() const
    {
        std::string s;
        if (openLen > 0) {
            s.append(openUtf8, openLen);
        }
        if (kind == Kind::PunctPair && closeLen > 0) {
            s.append(closeUtf8, closeLen);
        }
        return s;
    }

    /// 供 TSF `CommitComposition` 使用的光标回退字符数（-1 = 不回退，1 = 左移 1 格落在配对符之间）
    int CaretOffset() const
    {
        return (kind == Kind::PunctPair && caretDelta < 0)
                   ? static_cast<int>(-caretDelta)
                   : -1;
    }
};

/// 零堆分配解码 `protocol::KeyIntent` postcard 字节流：
/// - Char(0) / CommitChar(27) / PunctPair(23) 解码为文本输出意图；
/// - 其余已知控制意图（1..kKeyIntentCount-1）归为 Kind::Other 并返回 true；
/// - 未知 tag（>= kKeyIntentCount，例如旧 DLL 遇到新 server 追加变体）显式返回 false，
///   同时在 `out.variant` 保留原始 tag 供调用方记录日志。
inline bool DecodeKeyIntentPostcard(const uint8_t* data, size_t len, DecodedKeyIntent& out)
{
    out = DecodedKeyIntent{};
    if (data == nullptr || len == 0) {
        return false;
    }
    size_t pos = 0;
    uint64_t tag = 0;
    if (!detail::ReadPostcardVarintU64(data, len, pos, tag)) {
        return false;
    }
    out.variant = static_cast<uint32_t>(tag <= 0xFFFFFFFFULL ? tag : 0xFFFFFFFFu);
    if (tag == keyintent::kTagChar) {
        if (!detail::ReadPostcardCharUtf8(data, len, pos, out.openUtf8, out.openLen)) {
            out = DecodedKeyIntent{};
            out.variant = static_cast<uint32_t>(tag);
            return false;
        }
        out.kind = DecodedKeyIntent::Kind::Char;
        return true;
    }
    if (tag == keyintent::kTagCommitChar) {
        if (!detail::ReadPostcardCharUtf8(data, len, pos, out.openUtf8, out.openLen)) {
            out = DecodedKeyIntent{};
            out.variant = static_cast<uint32_t>(tag);
            return false;
        }
        out.kind = DecodedKeyIntent::Kind::Char;
        return true;
    }
    if (tag == keyintent::kTagPunctPair) {
        if (!detail::ReadPostcardCharUtf8(data, len, pos, out.openUtf8, out.openLen) ||
            !detail::ReadPostcardCharUtf8(data, len, pos, out.closeUtf8, out.closeLen) ||
            pos >= len) {
            out = DecodedKeyIntent{};
            out.variant = static_cast<uint32_t>(tag);
            return false;
        }
        out.caretDelta = static_cast<int8_t>(data[pos++]);
        out.kind = DecodedKeyIntent::Kind::PunctPair;
        return true;
    }
    if (tag < keyintent::kKeyIntentCount) {
        out.kind = DecodedKeyIntent::Kind::Other;
        return true;
    }
    // 未知 KeyIntent tag：显式失败并保留 variant，避免故障被静默吞掉
    out.kind = DecodedKeyIntent::Kind::None;
    return false;
}

/// 根据 `interp` 解码出的标点意图同步 `EditStateCache` 中的标点子状态（严格对齐 `punct_fst.toml`）：
/// - 单字符引号 `“`/`”`/`‘`/`’` 更新对应开闭位；
/// - 配对标点 `PunctPair` 不翻转引号开闭位；
/// - 标点输出统一清空 `afterDigit = false`。
inline void UpdatePunctStateFromDecodedIntent(EditStateCache& st, const DecodedKeyIntent& intent)
{
    if (intent.kind == DecodedKeyIntent::Kind::Char && intent.openLen == 3) {
        if (std::memcmp(intent.openUtf8, "\xE2\x80\x9C", 3) == 0) {
            st.doubleQuoteOpen = true;
        } else if (std::memcmp(intent.openUtf8, "\xE2\x80\x9D", 3) == 0) {
            st.doubleQuoteOpen = false;
        } else if (std::memcmp(intent.openUtf8, "\xE2\x80\x98", 3) == 0) {
            st.singleQuoteOpen = true;
        } else if (std::memcmp(intent.openUtf8, "\xE2\x80\x99", 3) == 0) {
            st.singleQuoteOpen = false;
        }
    }
    if (intent.IsTextOutput()) {
        st.afterDigit = false;
    }
}

} // namespace taishen
