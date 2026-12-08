/// Windows 服务端 / 测试侧统一运行时桥接实现（S1-6）
///
/// 全部操作均经唯一 C ABI `taishen_step` + `postcard_codec.h` 与 `crates/runtime` 通信。

#include "runtime_bridge.h"

#include <cstring>

#include "postcard_codec.h"

namespace taishen {
namespace rt {

namespace {

// ─── RuntimeRequest 枚举判别值（严格对齐 crates/runtime/src/wire.rs 0..=47）───
constexpr uint32_t kReqInitDict = 0;
constexpr uint32_t kReqShutdown = 1;
constexpr uint32_t kReqDictStatus = 2;
constexpr uint32_t kReqSetResourcePath = 3;
constexpr uint32_t kReqFlushUserWrites = 4;
constexpr uint32_t kReqGetSnapshot = 7;
constexpr uint32_t kReqGetSettings = 8;
constexpr uint32_t kReqProcessKey = 9;
constexpr uint32_t kReqBackspace = 11;
constexpr uint32_t kReqBackspaceSyllable = 12;
constexpr uint32_t kReqMoveCursor = 13;
constexpr uint32_t kReqPage = 14;
constexpr uint32_t kReqSelectCandidate = 15;
constexpr uint32_t kReqConfirm = 16;
constexpr uint32_t kReqCommitRaw = 17;
constexpr uint32_t kReqComposeUndo = 18;
constexpr uint32_t kReqReset = 19;
constexpr uint32_t kReqCommitWord = 22;
constexpr uint32_t kReqSetOption = 23;
constexpr uint32_t kReqCandidateMemoryOp = 24;
constexpr uint32_t kReqReconvert = 25;
constexpr uint32_t kReqUserDictStats = 26;
constexpr uint32_t kReqExportUserDict = 27;
constexpr uint32_t kReqImportUserDict = 28;
constexpr uint32_t kReqClearUserDict = 29;
constexpr uint32_t kReqVoiceStart = 30;
constexpr uint32_t kReqVoiceStop = 31;
constexpr uint32_t kReqVoiceResume = 32;
constexpr uint32_t kReqVoiceState = 33;
constexpr uint32_t kReqVoiceSetVadConfig = 34;
constexpr uint32_t kReqVoiceVadProcess = 35;
constexpr uint32_t kReqVoiceFlush = 36;
constexpr uint32_t kReqVoiceTranscribe = 37;
constexpr uint32_t kReqDetectTaishen = 39;
constexpr uint32_t kReqBuildClassifyGraph = 40;
constexpr uint32_t kReqEncodeEditState = 41;
constexpr uint32_t kReqEncodeExplicitEditState = 42;
constexpr uint32_t kReqClassifySync = 43;
constexpr uint32_t kReqTakeChar = 44;
constexpr uint32_t kReqVoiceInjectResult = 45;
constexpr uint32_t kReqGetCandidateAt = 46;
constexpr uint32_t kReqComposeInfo = 47;

// ─── RuntimeResponse 枚举判别值（严格对齐 crates/runtime/src/wire.rs 0..=14）───
constexpr uint32_t kRespOk = 0;
constexpr uint32_t kRespError = 1;
constexpr uint32_t kRespStep = 3;
constexpr uint32_t kRespSnapshot = 4;
constexpr uint32_t kRespSettings = 5;
constexpr uint32_t kRespDictStatus = 6;
constexpr uint32_t kRespBoolAndSnapshot = 7;
constexpr uint32_t kRespReconvert = 8;
constexpr uint32_t kRespUserDictStats = 9;
constexpr uint32_t kRespCount = 10;
constexpr uint32_t kRespInt = 11;
constexpr uint32_t kRespText = 12;
constexpr uint32_t kRespBytes = 13;
constexpr uint32_t kRespClassifySync = 14;

bool CallRaw(const postcard::Encoder& enc, const uint8_t*& outPtr, size_t& outLen)
{
    uint8_t* ptr = nullptr;
    size_t len = 0;
    const int32_t rc = taishen_step(nullptr, enc.Data(), enc.Size(), &ptr, &len);
    if (rc != 0 || ptr == nullptr || len == 0) {
        outPtr = nullptr;
        outLen = 0;
        return false;
    }
    outPtr = ptr;
    outLen = len;
    return true;
}

bool DecodeCandidateItem(postcard::Decoder& dec, CandidateItem& out)
{
    return dec.ReadString(out.text) &&
           dec.ReadOptString(out.comment, out.hasComment) &&
           dec.ReadString(out.sourceName) &&
           dec.ReadU8(out.kind) &&
           dec.ReadU8(out.tier) &&
           dec.ReadOptU8(out.matchLevel, out.hasMatchLevel) &&
           dec.ReadU8(out.form) &&
           dec.ReadU32(out.reasons) &&
           dec.ReadOptI32(out.score, out.hasScore) &&
           dec.ReadI32(out.wordSource);
}

bool DecodeSnapshot(postcard::Decoder& dec, SessionSnapshot& out)
{
    uint64_t candCount = 0;
    if (!dec.ReadU64(out.sessionId) ||
        !dec.ReadString(out.pinyin) ||
        !dec.ReadString(out.preedit) ||
        !dec.ReadString(out.syllableDisplay) ||
        !dec.ReadU8(out.cursor) ||
        !dec.ReadU16(out.currentPage) ||
        !dec.ReadU16(out.totalPages) ||
        !dec.ReadU32(out.totalCandidates) ||
        !dec.ReadU8(out.pageSize) ||
        !dec.ReadVarU64(candCount) ||
        candCount > 256) {
        return false;
    }
    out.pageCandidates.clear();
    out.pageCandidates.reserve(static_cast<size_t>(candCount));
    for (uint64_t i = 0; i < candCount; ++i) {
        CandidateItem item;
        if (!DecodeCandidateItem(dec, item)) {
            return false;
        }
        out.pageCandidates.push_back(std::move(item));
    }
    return dec.ReadBool(out.inCompose) &&
           dec.ReadString(out.composePrefix) &&
           dec.ReadString(out.composeRemaining) &&
           dec.ReadU16(out.modeBits) &&
           dec.ReadU8(out.inputMode) &&
           dec.ReadBool(out.isSymbolPrefix) &&
           dec.ReadBool(out.semicolonActive) &&
           dec.ReadU64(out.viewRev) &&
           dec.ReadU64(out.memoryEpoch) &&
           dec.ReadBytes(out.editStateBytes);
}

bool DecodeStepReply(postcard::Decoder& dec, StepReply& out)
{
    return dec.ReadOptString(out.committedText, out.hasCommitted) &&
           dec.ReadBool(out.consumed) &&
           DecodeSnapshot(dec, out.snapshot);
}

bool DecodeSettings(postcard::Decoder& dec, SessionSettings& out)
{
    return dec.ReadBool(out.asciiMode) &&
           dec.ReadBool(out.asciiPunct) &&
           dec.ReadBool(out.traditional) &&
           dec.ReadBool(out.fullWidth) &&
           dec.ReadBool(out.fuzzy) &&
           dec.ReadU32(out.fuzzyFlags) &&
           dec.ReadBool(out.correction) &&
           dec.ReadBool(out.mixMode) &&
           dec.ReadBool(out.completion) &&
           dec.ReadBool(out.contextAssoc) &&
           dec.ReadBool(out.phraseEnabled) &&
           dec.ReadBool(out.emoji) &&
           dec.ReadBool(out.shuangpin) &&
           dec.ReadU8(out.shuangpinScheme) &&
           dec.ReadBool(out.shuangpinFullPreedit) &&
           dec.ReadU8(out.sortMode) &&
           dec.ReadU8(out.pageSize);
}

void EncodeClassifyConfig(postcard::Encoder& enc, const ClassifyConfigWire& cfg)
{
    enc.WriteBool(cfg.keyToggleAsciiCtrlSpace);
    enc.WriteU8(cfg.keyToggleAsciiShift);
    enc.WriteU8(cfg.keyToggleFullwidth);
    enc.WriteU8(cfg.keyTogglePunct);
    enc.WriteU8(cfg.keyToggleTraditional);
    enc.WriteBool(cfg.pageCommaPeriod);
    enc.WriteBool(cfg.pageMinusEqual);
    enc.WriteBool(cfg.pageBrackets);
    enc.WriteBool(cfg.pageNumpad);
    enc.WriteBool(cfg.pairPunct);
}

StepReply CallExpectStep(const postcard::Encoder& enc)
{
    StepReply reply;
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return reply;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (!dec.ReadVariant(tag) || tag != kRespStep) {
        return reply;
    }
    DecodeStepReply(dec, reply);
    return reply;
}

SessionSnapshot CallExpectSnapshot(const postcard::Encoder& enc)
{
    SessionSnapshot snap;
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return snap;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (!dec.ReadVariant(tag) || tag != kRespSnapshot) {
        return snap;
    }
    DecodeSnapshot(dec, snap);
    return snap;
}

int32_t CallExpectOkOrError(const postcard::Encoder& enc)
{
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return -1;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (!dec.ReadVariant(tag)) {
        return -1;
    }
    if (tag == kRespOk) {
        return 0;
    }
    if (tag == kRespError) {
        int32_t code = -1;
        std::string msg;
        if (dec.ReadI32(code)) {
            dec.ReadString(msg);
            return code;
        }
    }
    return -1;
}

int32_t CallExpectInt(const postcard::Encoder& enc, int32_t fallback = -1)
{
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return fallback;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    int32_t val = fallback;
    if (dec.ReadVariant(tag) && tag == kRespInt && dec.ReadI32(val)) {
        return val;
    }
    return fallback;
}

int64_t CallExpectCount(const postcard::Encoder& enc)
{
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return -1;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    uint64_t count = 0;
    if (dec.ReadVariant(tag) && tag == kRespCount && dec.ReadU64(count)) {
        return static_cast<int64_t>(count);
    }
    return -1;
}

} // namespace

bool InitDict(const char* dictPath, bool blocking)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqInitDict);
    enc.WriteOptCStr(dictPath);
    enc.WriteBool(blocking);
    return CallExpectOkOrError(enc) == 0;
}

void Shutdown()
{
    postcard::Encoder enc(8);
    enc.WriteVariant(kReqShutdown);
    CallExpectOkOrError(enc);
}

DictStatus QueryDictStatus()
{
    DictStatus st;
    postcard::Encoder enc(8);
    enc.WriteVariant(kReqDictStatus);
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return st;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (dec.ReadVariant(tag) && tag == kRespDictStatus) {
        dec.ReadBool(st.ready);
        dec.ReadI32(st.loadStatus);
        dec.ReadU64(st.entryCount);
        dec.ReadString(st.buildId);
    }
    return st;
}

int64_t SetResourcePath(uint8_t kind, const char* path)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqSetResourcePath);
    enc.WriteU8(kind);
    enc.WriteOptCStr(path);
    return CallExpectCount(enc);
}

bool FlushUserWrites(bool force)
{
    postcard::Encoder enc(8);
    enc.WriteVariant(kReqFlushUserWrites);
    enc.WriteBool(force);
    return CallExpectOkOrError(enc) == 0;
}

SessionSnapshot GetSnapshot(uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqGetSnapshot);
    enc.WriteU64(sid);
    return CallExpectSnapshot(enc);
}

SessionSettings GetSettings(uint64_t sid)
{
    SessionSettings s;
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqGetSettings);
    enc.WriteU64(sid);
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return s;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (dec.ReadVariant(tag) && tag == kRespSettings) {
        DecodeSettings(dec, s);
    }
    return s;
}

StepReply ProcessKey(uint32_t ch, uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqProcessKey);
    enc.WriteU64(sid);
    enc.WriteU32(ch);
    return CallExpectStep(enc);
}

StepReply Backspace(uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqBackspace);
    enc.WriteU64(sid);
    return CallExpectStep(enc);
}

StepReply BackspaceSyllable(uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqBackspaceSyllable);
    enc.WriteU64(sid);
    return CallExpectStep(enc);
}

StepReply MoveCursor(int32_t delta, uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqMoveCursor);
    enc.WriteU64(sid);
    enc.WriteI32(delta);
    return CallExpectStep(enc);
}

StepReply Page(int32_t delta, uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqPage);
    enc.WriteU64(sid);
    enc.WriteI32(delta);
    return CallExpectStep(enc);
}

StepReply SelectCandidate(uint8_t pageIndex, uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqSelectCandidate);
    enc.WriteU64(sid);
    enc.WriteU8(pageIndex);
    return CallExpectStep(enc);
}

StepReply Confirm(uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqConfirm);
    enc.WriteU64(sid);
    return CallExpectStep(enc);
}

StepReply CommitRaw(uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqCommitRaw);
    enc.WriteU64(sid);
    return CallExpectStep(enc);
}

StepReply ComposeUndo(uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqComposeUndo);
    enc.WriteU64(sid);
    return CallExpectStep(enc);
}

StepReply Reset(uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqReset);
    enc.WriteU64(sid);
    return CallExpectStep(enc);
}

StepReply TakeChar(bool first, uint64_t sid)
{
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqTakeChar);
    enc.WriteU64(sid);
    enc.WriteBool(first);
    return CallExpectStep(enc);
}

SessionSnapshot CommitWord(const std::string& pinyin, const std::string& word, uint64_t sid)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqCommitWord);
    enc.WriteU64(sid);
    enc.WriteString(pinyin);
    enc.WriteString(word);
    return CallExpectSnapshot(enc);
}

SessionSnapshot SetOption(uint8_t key, uint32_t value, uint64_t sid)
{
    postcard::Encoder enc(24);
    enc.WriteVariant(kReqSetOption);
    enc.WriteU64(sid);
    enc.WriteU8(key);
    enc.WriteU32(value);
    return CallExpectSnapshot(enc);
}

bool SetShuangpinScheme(const char* schemeId, uint64_t sid)
{
    if (schemeId == nullptr) {
        return false;
    }
    uint32_t code = 0;
    if (std::strcmp(schemeId, "mspy") == 0) {
        code = 0;
    } else if (std::strcmp(schemeId, "flypy") == 0) {
        code = 1;
    } else if (std::strcmp(schemeId, "sogou") == 0) {
        code = 2;
    } else if (std::strcmp(schemeId, "zrm") == 0) {
        code = 3;
    } else if (std::strcmp(schemeId, "ziguang") == 0) {
        code = 4;
    } else if (std::strcmp(schemeId, "jiajia") == 0) {
        code = 5;
    } else {
        return false;
    }
    SetOption(kOptShuangpinScheme, code, sid);
    return true;
}

bool GetCandidateAt(uint32_t globalIndex, std::string& outText, uint64_t sid)
{
    outText.clear();
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqGetCandidateAt);
    enc.WriteU64(sid);
    enc.WriteU32(globalIndex);
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (dec.ReadVariant(tag) && tag == kRespText && dec.ReadString(outText)) {
        return !outText.empty();
    }
    return false;
}

std::string ComposeInfo(uint64_t sid)
{
    std::string out;
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqComposeInfo);
    enc.WriteU64(sid);
    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return out;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (dec.ReadVariant(tag) && tag == kRespText) {
        dec.ReadString(out);
    }
    return out;
}

bool CandidateMemoryOp(
    uint8_t op,
    const char* pinyin,
    const char* word,
    uint8_t pageIndex,
    SessionSnapshot* outSnap,
    uint64_t sid)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqCandidateMemoryOp);
    enc.WriteU64(sid);
    enc.WriteU8(op);
    enc.WriteCStr(pinyin);
    enc.WriteCStr(word);
    enc.WriteU8(pageIndex);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    bool flag = false;
    SessionSnapshot snap;
    if (dec.ReadVariant(tag) && tag == kRespBoolAndSnapshot &&
        dec.ReadBool(flag) && DecodeSnapshot(dec, snap)) {
        if (outSnap != nullptr) {
            *outSnap = std::move(snap);
        }
        return flag;
    }
    return false;
}

bool Reconvert(
    const std::string& text,
    uint8_t maxCount,
    std::string& outPinyin,
    std::vector<std::string>& outCandidates)
{
    outPinyin.clear();
    outCandidates.clear();
    postcard::Encoder enc;
    enc.WriteVariant(kReqReconvert);
    enc.WriteString(text);
    enc.WriteU8(maxCount);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    uint64_t count = 0;
    if (!dec.ReadVariant(tag) || tag != kRespReconvert ||
        !dec.ReadString(outPinyin) || !dec.ReadVarU64(count) || count > 256) {
        return false;
    }
    outCandidates.reserve(static_cast<size_t>(count));
    for (uint64_t i = 0; i < count; ++i) {
        std::string item;
        if (!dec.ReadString(item)) {
            return false;
        }
        outCandidates.push_back(std::move(item));
    }
    return !outCandidates.empty();
}

bool UserDictStats(const char* explicitDb, uint64_t& outWords, uint64_t& outContexts)
{
    outWords = 0;
    outContexts = 0;
    postcard::Encoder enc;
    enc.WriteVariant(kReqUserDictStats);
    enc.WriteOptCStr(explicitDb);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    return dec.ReadVariant(tag) && tag == kRespUserDictStats &&
           dec.ReadU64(outWords) && dec.ReadU64(outContexts);
}

int64_t ExportUserDict(const char* explicitDb, const char* outPath)
{
    if (outPath == nullptr || outPath[0] == '\0') {
        return -1;
    }
    postcard::Encoder enc;
    enc.WriteVariant(kReqExportUserDict);
    enc.WriteOptCStr(explicitDb);
    enc.WriteCStr(outPath);
    return CallExpectCount(enc);
}

int64_t ImportUserDict(const char* explicitDb, const char* inPath)
{
    if (inPath == nullptr || inPath[0] == '\0') {
        return -1;
    }
    postcard::Encoder enc;
    enc.WriteVariant(kReqImportUserDict);
    enc.WriteOptCStr(explicitDb);
    enc.WriteCStr(inPath);
    return CallExpectCount(enc);
}

bool ClearUserDict(const char* explicitDb)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqClearUserDict);
    enc.WriteOptCStr(explicitDb);
    return CallExpectOkOrError(enc) == 0;
}

int32_t VoiceStart(const char* serverUrl, const char* language)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqVoiceStart);
    enc.WriteCStr(serverUrl != nullptr ? serverUrl : "");
    enc.WriteCStr(language != nullptr ? language : "zh");
    return CallExpectOkOrError(enc);
}

bool VoiceStop()
{
    postcard::Encoder enc(8);
    enc.WriteVariant(kReqVoiceStop);
    return CallExpectOkOrError(enc) == 0;
}

bool VoiceResume()
{
    postcard::Encoder enc(8);
    enc.WriteVariant(kReqVoiceResume);
    return CallExpectOkOrError(enc) == 0;
}

int32_t VoiceState()
{
    postcard::Encoder enc(8);
    enc.WriteVariant(kReqVoiceState);
    return CallExpectInt(enc, -1);
}

int32_t VoiceSetVadConfig(float threshold, float silenceSec, float minSpeechSec)
{
    postcard::Encoder enc(24);
    enc.WriteVariant(kReqVoiceSetVadConfig);
    enc.WriteF32(threshold);
    enc.WriteF32(silenceSec);
    enc.WriteF32(minSpeechSec);
    return CallExpectOkOrError(enc);
}

int32_t VoiceVadProcess(const float* samples, size_t count)
{
    if (samples == nullptr || count == 0) {
        return 0;
    }
    postcard::Encoder enc(count * sizeof(float) + 16);
    enc.WriteVariant(kReqVoiceVadProcess);
    enc.WriteF32Slice(samples, count);
    return CallExpectInt(enc, -1);
}

int32_t VoiceFlush()
{
    postcard::Encoder enc(8);
    enc.WriteVariant(kReqVoiceFlush);
    return CallExpectInt(enc, 0);
}

int32_t VoiceTranscribe(const uint8_t* wav, size_t wavLen, std::string& outText)
{
    outText.clear();
    if (wav == nullptr || wavLen == 0) {
        return -4;
    }
    postcard::Encoder enc(wavLen + 16);
    enc.WriteVariant(kReqVoiceTranscribe);
    enc.WriteBytes(wav, wavLen);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return -1;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    if (!dec.ReadVariant(tag)) {
        return -1;
    }
    if (tag == kRespText && dec.ReadString(outText)) {
        return outText.empty() ? -3 : 0;
    }
    if (tag == kRespError) {
        int32_t code = -1;
        std::string msg;
        if (dec.ReadI32(code)) {
            dec.ReadString(msg);
            return code;
        }
    }
    return -1;
}

bool VoiceInjectResult(const char* text, SessionSnapshot* outSnap, uint64_t sid)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqVoiceInjectResult);
    enc.WriteU64(sid);
    enc.WriteCStr(text);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    bool flag = false;
    SessionSnapshot snap;
    if (dec.ReadVariant(tag) && tag == kRespBoolAndSnapshot &&
        dec.ReadBool(flag) && DecodeSnapshot(dec, snap)) {
        if (outSnap != nullptr) {
            *outSnap = std::move(snap);
        }
        return flag;
    }
    return false;
}

int32_t DetectTaishen(const char* taishenBin, int32_t port)
{
    postcard::Encoder enc;
    enc.WriteVariant(kReqDetectTaishen);
    enc.WriteOptCStr(taishenBin);
    enc.WriteI32(port);
    return CallExpectInt(enc, 0);
}

bool BuildClassifyGraph(const ClassifyConfigWire& cfg, std::vector<uint8_t>& outBytes)
{
    outBytes.clear();
    postcard::Encoder enc(32);
    enc.WriteVariant(kReqBuildClassifyGraph);
    EncodeClassifyConfig(enc, cfg);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    return dec.ReadVariant(tag) && tag == kRespBytes && dec.ReadBytes(outBytes);
}

bool EncodeEditState(uint64_t sid, std::vector<uint8_t>& outBytes)
{
    outBytes.clear();
    postcard::Encoder enc(16);
    enc.WriteVariant(kReqEncodeEditState);
    enc.WriteU64(sid);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    return dec.ReadVariant(tag) && tag == kRespBytes && dec.ReadBytes(outBytes);
}

bool EncodeExplicitEditState(const ExplicitEditStateWire& state, std::vector<uint8_t>& outBytes)
{
    outBytes.clear();
    postcard::Encoder enc(128);
    enc.WriteVariant(kReqEncodeExplicitEditState);
    enc.WriteString(state.bufferUtf8);
    enc.WriteU8(state.cursor);
    enc.WriteU16(state.modeBits);
    enc.WriteU8(state.special);
    enc.WriteBool(state.semicolonActive);
    enc.WriteBool(state.inCompose);
    enc.WriteU8(state.pageLen);
    enc.WriteBool(state.doubleQuoteOpen);
    enc.WriteBool(state.singleQuoteOpen);
    enc.WriteBool(state.afterDigit);
    enc.WriteU16(state.pageCursor);
    enc.WriteU64(state.memoryEpoch);
    enc.WriteU64(state.viewRev);
    enc.WriteU64(state.lastTsMs);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return false;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    return dec.ReadVariant(tag) && tag == kRespBytes && dec.ReadBytes(outBytes);
}

uint8_t ClassifySync(
    const ClassifyConfigWire& cfg,
    const uint8_t* statePtr,
    size_t stateLen,
    uint32_t code,
    uint16_t mods,
    uint8_t caps,
    std::vector<uint8_t>* outIntent)
{
    if (outIntent != nullptr) {
        outIntent->clear();
    }
    postcard::Encoder enc(stateLen + 64);
    enc.WriteVariant(kReqClassifySync);
    EncodeClassifyConfig(enc, cfg);
    enc.WriteBytes(statePtr, stateLen);
    enc.WriteU32(code);
    enc.WriteU16(mods);
    enc.WriteU8(caps);

    const uint8_t* ptr = nullptr;
    size_t len = 0;
    if (!CallRaw(enc, ptr, len)) {
        return 0;
    }
    postcard::Decoder dec(ptr, len);
    uint32_t tag = 0;
    uint8_t verdict = 0;
    std::vector<uint8_t> intent;
    if (dec.ReadVariant(tag) && tag == kRespClassifySync &&
        dec.ReadU8(verdict) && dec.ReadBytes(intent)) {
        if (outIntent != nullptr) {
            *outIntent = std::move(intent);
        }
        return verdict;
    }
    return 0;
}

} // namespace rt
} // namespace taishen
