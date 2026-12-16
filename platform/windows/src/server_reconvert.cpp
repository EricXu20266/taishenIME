/// taishen_server 服务端再转换（Q3.1 `ITfFnReconversion`）IPC 处理器实现

#include "server_reconvert.h"

#include <vector>

#include "debug_log.h"
#include "render_ipc.h"
#include "runtime_bridge.h"

namespace taishen {

bool HandleServerReconvert(HANDLE hPipe,
                           const std::string& payload,
                           ULONG clientPid,
                           uint32_t connVersion,
                           DWORD writeTimeoutMs)
{
    ipc::ReconvertRequest req;
    if (!ipc::DecodeReconvertRequest(payload, req)) {
        ForceLog("taishen_server: invalid reconvert payload clientPid=" +
                 std::to_string(clientPid));
        return false;
    }
    if (req.hostPid != 0 && req.hostPid != clientPid) {
        ForceLog("taishen_server: hostPid mismatch on reconvert claimed=" +
                 std::to_string(req.hostPid) + " actual=" + std::to_string(clientPid));
        return false;
    }

    ipc::ReconvertResponse resp;
    if (rt::QueryDictStatus().ready && !req.text.empty()) {
        const uint8_t maxCount = static_cast<uint8_t>(
            req.maxCount > 0 ? (req.maxCount > 255 ? 255 : req.maxCount) : 5);
        std::string py;
        std::vector<std::string> cands;
        if (rt::Reconvert(req.text, maxCount, py, cands)) {
            resp.ok = true;
            resp.pinyin = std::move(py);
            resp.candidates = std::move(cands);
        }
    }

    return ipc::WritePipeFrameTimed(
        hPipe, ipc::EncodeReconvertResponse(resp, connVersion), writeTimeoutMs);
}

} // namespace taishen
