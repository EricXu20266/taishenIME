#pragma once

/// 泰深输入法 — Postcard v1 二进制编解码器（纯 C++17，供 `taishen_step` 单一 FFI 线协议使用）
///
/// 与 Rust `postcard = "1"` 线格式逐字节一致：
///   - `bool` / `u8` / `i8`：单字节直存
///   - `u16` / `u32` / `u64` / 长度 / 枚举判别值：无符号 LEB128 varint
///   - `i16` / `i32` / `i64`：ZigZag + 无符号 LEB128 varint
///   - `f32` / `f64`：小端 IEEE-754 原始字节
///   - `Option<T>`：`0x00` (None) / `0x01` + T (Some)
///   - `String` / `Vec<u8>` / `Vec<T>`：varint 长度 + 连续载荷

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

namespace taishen {
namespace postcard {

class Encoder {
public:
    explicit Encoder(size_t reserveBytes = 64)
    {
        m_buf.reserve(reserveBytes);
    }

    const std::vector<uint8_t>& Bytes() const { return m_buf; }
    const uint8_t* Data() const { return m_buf.data(); }
    size_t Size() const { return m_buf.size(); }

    void WriteBool(bool v)
    {
        m_buf.push_back(v ? 1u : 0u);
    }

    void WriteU8(uint8_t v)
    {
        m_buf.push_back(v);
    }

    void WriteVarU64(uint64_t v)
    {
        while (v >= 0x80u) {
            m_buf.push_back(static_cast<uint8_t>((v & 0x7Fu) | 0x80u));
            v >>= 7u;
        }
        m_buf.push_back(static_cast<uint8_t>(v));
    }

    void WriteU16(uint16_t v) { WriteVarU64(v); }
    void WriteU32(uint32_t v) { WriteVarU64(v); }
    void WriteU64(uint64_t v) { WriteVarU64(v); }
    void WriteVariant(uint32_t idx) { WriteVarU64(idx); }

    void WriteI16(int16_t v)
    {
        const uint32_t zz = (v >= 0)
            ? (static_cast<uint32_t>(v) << 1u)
            : ((static_cast<uint32_t>(-(v + 1)) << 1u) | 1u);
        WriteVarU64(zz);
    }

    void WriteI32(int32_t v)
    {
        const uint32_t zz = (v >= 0)
            ? (static_cast<uint32_t>(v) << 1u)
            : ((static_cast<uint32_t>(-(v + 1)) << 1u) | 1u);
        WriteVarU64(zz);
    }

    void WriteI64(int64_t v)
    {
        const uint64_t zz = (v >= 0)
            ? (static_cast<uint64_t>(v) << 1u)
            : ((static_cast<uint64_t>(-(v + 1)) << 1u) | 1u);
        WriteVarU64(zz);
    }

    void WriteF32(float v)
    {
        uint32_t bits = 0;
        std::memcpy(&bits, &v, sizeof(bits));
        m_buf.push_back(static_cast<uint8_t>(bits & 0xFFu));
        m_buf.push_back(static_cast<uint8_t>((bits >> 8u) & 0xFFu));
        m_buf.push_back(static_cast<uint8_t>((bits >> 16u) & 0xFFu));
        m_buf.push_back(static_cast<uint8_t>((bits >> 24u) & 0xFFu));
    }

    void WriteString(const std::string& s)
    {
        WriteVarU64(static_cast<uint64_t>(s.size()));
        if (!s.empty()) {
            const auto* p = reinterpret_cast<const uint8_t*>(s.data());
            m_buf.insert(m_buf.end(), p, p + s.size());
        }
    }

    void WriteCStr(const char* s)
    {
        if (s == nullptr || s[0] == '\0') {
            WriteVarU64(0);
            return;
        }
        const size_t n = std::strlen(s);
        WriteVarU64(static_cast<uint64_t>(n));
        const auto* p = reinterpret_cast<const uint8_t*>(s);
        m_buf.insert(m_buf.end(), p, p + n);
    }

    /// postcard `char` 线格式：varint(UTF-8 字节长 1–4) + UTF-8 字节。
    /// 与 Rust postcard `serialize_char` 逐字节一致（对拍 `ReadPostcardCharUtf8`）。
    void WriteChar(uint32_t codePoint)
    {
        char utf8[4] = {0};
        size_t n = 0;
        if (codePoint < 0x80u) {
            utf8[0] = static_cast<char>(codePoint);
            n = 1;
        } else if (codePoint < 0x800u) {
            utf8[0] = static_cast<char>(0xC0u | (codePoint >> 6));
            utf8[1] = static_cast<char>(0x80u | (codePoint & 0x3Fu));
            n = 2;
        } else if (codePoint < 0x10000u) {
            utf8[0] = static_cast<char>(0xE0u | (codePoint >> 12));
            utf8[1] = static_cast<char>(0x80u | ((codePoint >> 6) & 0x3Fu));
            utf8[2] = static_cast<char>(0x80u | (codePoint & 0x3Fu));
            n = 3;
        } else {
            utf8[0] = static_cast<char>(0xF0u | (codePoint >> 18));
            utf8[1] = static_cast<char>(0x80u | ((codePoint >> 12) & 0x3Fu));
            utf8[2] = static_cast<char>(0x80u | ((codePoint >> 6) & 0x3Fu));
            utf8[3] = static_cast<char>(0x80u | (codePoint & 0x3Fu));
            n = 4;
        }
        WriteVarU64(n);
        m_buf.insert(m_buf.end(), utf8, utf8 + n);
    }

    void WriteOptCStr(const char* s)
    {
        if (s == nullptr || s[0] == '\0') {
            WriteU8(0);
            return;
        }
        WriteU8(1);
        WriteCStr(s);
    }

    void WriteOptString(const std::string& s, bool present)
    {
        if (!present) {
            WriteU8(0);
            return;
        }
        WriteU8(1);
        WriteString(s);
    }

    void WriteBytes(const uint8_t* ptr, size_t len)
    {
        WriteVarU64(static_cast<uint64_t>(len));
        if (len > 0 && ptr != nullptr) {
            m_buf.insert(m_buf.end(), ptr, ptr + len);
        }
    }

    /// 原样追加字节（不带长度前缀）。用于内联枚举等「字节流本身即线格式」的字段拼接
    /// （如 `RuntimeRequest::ReportConsumed` 的 `intent: KeyIntent`）。
    void AppendRaw(const uint8_t* ptr, size_t len)
    {
        if (len > 0 && ptr != nullptr) {
            m_buf.insert(m_buf.end(), ptr, ptr + len);
        }
    }

    void WriteF32Slice(const float* samples, size_t count)
    {
        WriteVarU64(static_cast<uint64_t>(count));
        if (count > 0 && samples != nullptr) {
            m_buf.reserve(m_buf.size() + count * sizeof(float));
            for (size_t i = 0; i < count; ++i) {
                WriteF32(samples[i]);
            }
        }
    }

private:
    std::vector<uint8_t> m_buf;
};

class Decoder {
public:
    Decoder(const uint8_t* ptr, size_t len)
        : m_ptr(ptr), m_len(len), m_pos(0)
    {
    }

    size_t Remaining() const { return (m_pos <= m_len) ? (m_len - m_pos) : 0; }

    bool ReadU8(uint8_t& out)
    {
        if (m_pos >= m_len || m_ptr == nullptr) {
            return false;
        }
        out = m_ptr[m_pos++];
        return true;
    }

    bool ReadBool(bool& out)
    {
        uint8_t b = 0;
        if (!ReadU8(b) || b > 1u) {
            return false;
        }
        out = (b != 0u);
        return true;
    }

    bool ReadVarU64(uint64_t& out)
    {
        out = 0;
        uint32_t shift = 0;
        for (int i = 0; i < 10; ++i) {
            uint8_t b = 0;
            if (!ReadU8(b)) {
                return false;
            }
            if (i == 9 && b > 1u) {
                return false;
            }
            out |= static_cast<uint64_t>(b & 0x7Fu) << shift;
            if ((b & 0x80u) == 0u) {
                return true;
            }
            shift += 7u;
        }
        return false;
    }

    bool ReadU16(uint16_t& out)
    {
        uint64_t v = 0;
        if (!ReadVarU64(v) || v > 0xFFFFu) {
            return false;
        }
        out = static_cast<uint16_t>(v);
        return true;
    }

    bool ReadU32(uint32_t& out)
    {
        uint64_t v = 0;
        if (!ReadVarU64(v) || v > 0xFFFFFFFFu) {
            return false;
        }
        out = static_cast<uint32_t>(v);
        return true;
    }

    bool ReadU64(uint64_t& out) { return ReadVarU64(out); }
    bool ReadVariant(uint32_t& out) { return ReadU32(out); }

    bool ReadI16(int16_t& out)
    {
        uint64_t v = 0;
        if (!ReadVarU64(v) || v > 0xFFFFu) {
            return false;
        }
        const uint32_t zz = static_cast<uint32_t>(v);
        out = static_cast<int16_t>((zz >> 1u) ^ (0u - (zz & 1u)));
        return true;
    }

    bool ReadI32(int32_t& out)
    {
        uint64_t v = 0;
        if (!ReadVarU64(v) || v > 0xFFFFFFFFu) {
            return false;
        }
        const uint32_t zz = static_cast<uint32_t>(v);
        out = static_cast<int32_t>((zz >> 1u) ^ (0u - (zz & 1u)));
        return true;
    }

    bool ReadI64(int64_t& out)
    {
        uint64_t zz = 0;
        if (!ReadVarU64(zz)) {
            return false;
        }
        out = static_cast<int64_t>((zz >> 1u) ^ (0ULL - (zz & 1ULL)));
        return true;
    }

    bool ReadString(std::string& out)
    {
        uint64_t n = 0;
        if (!ReadVarU64(n) || n > Remaining()) {
            return false;
        }
        out.assign(reinterpret_cast<const char*>(m_ptr + m_pos), static_cast<size_t>(n));
        m_pos += static_cast<size_t>(n);
        return true;
    }

    bool ReadOptString(std::string& out, bool& hasValue)
    {
        uint8_t tag = 0;
        if (!ReadU8(tag) || tag > 1u) {
            return false;
        }
        hasValue = (tag == 1u);
        if (!hasValue) {
            out.clear();
            return true;
        }
        return ReadString(out);
    }

    bool ReadBytes(std::vector<uint8_t>& out)
    {
        uint64_t n = 0;
        if (!ReadVarU64(n) || n > Remaining()) {
            return false;
        }
        out.assign(m_ptr + m_pos, m_ptr + m_pos + static_cast<size_t>(n));
        m_pos += static_cast<size_t>(n);
        return true;
    }

    bool ReadOptU8(uint8_t& out, bool& hasValue)
    {
        uint8_t tag = 0;
        if (!ReadU8(tag) || tag > 1u) {
            return false;
        }
        hasValue = (tag == 1u);
        if (!hasValue) {
            out = 0;
            return true;
        }
        return ReadU8(out);
    }

    bool ReadOptI32(int32_t& out, bool& hasValue)
    {
        uint8_t tag = 0;
        if (!ReadU8(tag) || tag > 1u) {
            return false;
        }
        hasValue = (tag == 1u);
        if (!hasValue) {
            out = 0;
            return true;
        }
        return ReadI32(out);
    }

private:
    const uint8_t* m_ptr;
    size_t m_len;
    size_t m_pos;
};

} // namespace postcard
} // namespace taishen
