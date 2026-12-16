/// F4a StepEvent 能力对拍测试
///
/// 验证两件事：
///   1. `rt::StepEventChar` / `rt::StepEvent`（InputEvent::Key{Char} 路径）与
///      `rt::ProcessKey`（ch 直传路径）行为一致——ProcessKey 内部即
///      `step_event(Key{Char(ch)})`，两条 C++ 编码路径必须收敛到同一结果。
///   2. `postcard::Encoder::WriteChar` 输出与 postcard `char` 线格式
///      （varint UTF-8 字节长 + UTF-8 字节）逐字节一致。
///
/// 不改行为，只加能力（F4a）；F4b 的 server intent 消费依赖本测试锁定的格式。

#include <cstdio>
#include <cstring>
#include <vector>

#include "generated_input_event_tags.h"
#include "generated_key_intent_tags.h"
#include "postcard_codec.h"
#include "runtime_bridge.h"

namespace {

int g_fails = 0;

void Check(bool ok, const char* msg)
{
    if (!ok) {
        std::printf("[FAIL] %s\n", msg);
        ++g_fails;
    }
}

bool SnapshotsEqual(const taishen::rt::SessionSnapshot& a,
                    const taishen::rt::SessionSnapshot& b)
{
    return a.pinyin == b.pinyin &&
           a.preedit == b.preedit &&
           a.pageCandidates.size() == b.pageCandidates.size() &&
           (a.pageCandidates.empty() ||
            a.pageCandidates[0].text == b.pageCandidates[0].text);
}

/// 手工构造 InputEvent::Key { Char(codePoint) } 的 postcard 字节
std::vector<uint8_t> EncodeKeyChar(uint32_t codePoint)
{
    taishen::postcard::Encoder enc(8);
    enc.WriteVariant(taishen::inputevent::kTagKey);
    enc.WriteVariant(taishen::keyintent::kTagChar);
    enc.WriteChar(codePoint);
    return enc.Bytes();
}

} // namespace

int main()
{
    // ── 1. WriteChar 编码单元验证（纯字节，无需 runtime）──
    {
        taishen::postcard::Encoder enc(8);
        enc.WriteChar('n');     // ASCII: [0x01, 0x6E]
        enc.WriteChar(0x4E2Du); // U+4E2D「中」: [0x03, 0xE4, 0xB8, 0xAD]
        const std::vector<uint8_t>& b = enc.Bytes();
        const uint8_t expect[] = {0x01, 0x6E, 0x03, 0xE4, 0xB8, 0xAD};
        Check(b.size() == sizeof(expect) &&
                  std::memcmp(b.data(), expect, sizeof(expect)) == 0,
              "WriteChar: ASCII + 3-byte UTF-8 byte-exact");
    }

    // ── 2. runtime 对拍（需词库）──
    if (!taishen::rt::InitDict(nullptr, true)) {
        std::printf("[FAIL] rt::InitDict failed\n");
        return 1;
    }

    // 2a. 单字符：ProcessKey('n') vs StepEventChar('n')
    taishen::rt::Reset();
    const auto a = taishen::rt::ProcessKey('n');
    taishen::rt::Reset();
    const auto b = taishen::rt::StepEventChar('n');
    Check(SnapshotsEqual(a.snapshot, b.snapshot), "single 'n': ProcessKey == StepEventChar");
    Check(!a.snapshot.pinyin.empty(), "single 'n': pinyin non-empty");

    // 2b. 多字符序列 "zhong"：逐键对拍
    taishen::rt::SessionSnapshot snapA;
    taishen::rt::SessionSnapshot snapB;
    taishen::rt::Reset();
    for (const char* p = "zhong"; *p; ++p) {
        snapA = taishen::rt::ProcessKey(static_cast<uint32_t>(*p)).snapshot;
    }
    taishen::rt::Reset();
    for (const char* p = "zhong"; *p; ++p) {
        snapB = taishen::rt::StepEventChar(static_cast<uint32_t>(*p)).snapshot;
    }
    Check(SnapshotsEqual(snapA, snapB), "seq 'zhong': ProcessKey == StepEventChar");
    Check(!snapB.pinyin.empty(), "seq 'zhong': pinyin non-empty");

    // 2c. 手工字节 vs StepEventChar：AppendRaw 透传路径一致
    taishen::rt::Reset();
    const auto c = taishen::rt::StepEvent(EncodeKeyChar('z'));
    taishen::rt::Reset();
    const auto d = taishen::rt::StepEventChar('z');
    Check(SnapshotsEqual(c.snapshot, d.snapshot), "manual bytes == StepEventChar 'z'");

    taishen::rt::Shutdown();

    if (g_fails == 0) {
        std::printf("PASS: test_step_event (F4a StepEvent capability)\n");
        return 0;
    }
    std::printf("FAIL: %d check(s) failed\n", g_fails);
    return 1;
}