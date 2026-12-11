/// S4-2c-2b（WP-Q8b）：宿主侧投机帧缓存 — 纯头文件内联类。
///
/// 缓存 server 最近一次回包下发的投机三元组（frames postcard 字节 / stateHash / epoch），
/// 按键时先经 `taishen_interp_spec_match` 查询：命中则宿主发 HostConsumed 回报，
/// server 端零重算。硬约束：
///   1. 未命中必须无损回退——帧为空、stateHash 为 0、intent 为空、FFI 返回 -1
///      任一情况都返回 -1，调用方落回原 KeyInput 路径（投机的唯一收益是省 server 端计算）；
///   2. 单会话缓存：sessionId 变化时旧帧一律作废，防止跨会话用旧帧命中；
///   3. 永不抛异常、永不越界：Match 直接转 FFI，FFI 契约本身 fail-safe。

#pragma once

#include <cstddef>
#include <cstdint>
#include <utility>
#include <vector>

#include "interp_host.h" // taishen_interp_spec_match FFI 声明（全仓 FFI=4 之一）

namespace taishen {

/// S4-2c-2b：宿主侧投机帧缓存（单会话；sessionId 变化即作废）。
class SpecFramesCache {
public:
    /// 用最近一次回包的投机三元组更新缓存；sessionId 与已缓存不同时先作废旧帧。
    void Update(std::vector<uint8_t> frames,
                uint64_t stateHash,
                uint32_t epoch,
                uint64_t sessionId)
    {
        if (sessionId != m_sessionId) {
            Reset();
        }
        m_sessionId = sessionId;
        m_frames = std::move(frames);
        m_stateHash = stateHash;
        m_epoch = epoch;
    }

    /// 命中返回 >=0 的帧下标；不可命中一律返回 -1（永不抛异常、永不越界）。
    int32_t Match(const uint8_t* intentPtr, size_t intentLen) const
    {
        if (m_frames.empty() || m_stateHash == 0 || intentPtr == nullptr || intentLen == 0) {
            return -1;
        }
        return taishen_interp_spec_match(m_frames.data(),
                                         m_frames.size(),
                                         m_stateHash,
                                         m_epoch,
                                         intentPtr,
                                         intentLen);
    }

    /// 清空缓存（回退到「无投机」态；sessionId 归零，下次 Update 视为新会话）。
    void Reset()
    {
        m_frames.clear();
        m_stateHash = 0;
        m_epoch = 0;
        m_sessionId = 0;
    }

    bool Empty() const { return m_frames.empty(); }

private:
    std::vector<uint8_t> m_frames;
    uint64_t m_stateHash = 0;
    uint32_t m_epoch = 0;
    uint64_t m_sessionId = 0;
};

} // namespace taishen