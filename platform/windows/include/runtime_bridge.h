#pragma once

/// Windows 服务端 / 测试侧统一运行时桥接（S1-6，对应架构 §4.1）
///
/// 全仓服务端仅声明并链接唯一 C ABI 入口 `taishen_step`，全部请求与响应经
/// `postcard_codec.h` 序列化为稳定二进制帧；薄壳 DLL（`TAISHEN_THIN_DLL=1`）严禁包含本头。

#ifdef TAISHEN_THIN_DLL
#error "TAISHEN_THIN_DLL must never include runtime_bridge.h or link taishen_step"
#endif

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

#ifdef __cplusplus
extern "C" {
#endif

/// 唯一服务端 C ABI 入口（由 `crates/runtime` staticlib 导出）。
/// `runtime == nullptr` 表示进程全局单例 `RuntimeHost::global()`；
/// 返回 `0` 成功且 `*out_ptr/*out_len` 指向调用线程本地回复缓冲区（在下一次同线程调用前有效，无需释放）。
int32_t taishen_step(
    void* runtime,
    const uint8_t* req_ptr,
    size_t req_len,
    uint8_t** out_ptr,
    size_t* out_len);

#ifdef __cplusplus
}
#endif

namespace taishen {
namespace rt {

// ─── 资源类型码（对齐 crates/runtime/src/wire.rs RES_*）───
constexpr uint8_t kResUserDict = 0;
constexpr uint8_t kResDomainDict = 1;
constexpr uint8_t kResBigram = 2;
constexpr uint8_t kResContextPrior = 3;
constexpr uint8_t kResRadical = 4;
constexpr uint8_t kResPhrase = 5;
constexpr uint8_t kResForegroundApp = 6;

// ─── 会话选项键码（对齐 crates/runtime/src/wire.rs OPT_*）───
constexpr uint8_t kOptAsciiMode = 0;
constexpr uint8_t kOptAsciiPunct = 1;
constexpr uint8_t kOptTraditional = 2;
constexpr uint8_t kOptFullWidth = 3;
constexpr uint8_t kOptFuzzy = 4;
constexpr uint8_t kOptFuzzyFlags = 5;
constexpr uint8_t kOptCorrection = 6;
constexpr uint8_t kOptMixMode = 7;
constexpr uint8_t kOptCompletion = 8;
constexpr uint8_t kOptContextAssoc = 9;
constexpr uint8_t kOptPhraseEnabled = 10;
constexpr uint8_t kOptEmoji = 11;
constexpr uint8_t kOptShuangpin = 12;
constexpr uint8_t kOptShuangpinScheme = 13;
constexpr uint8_t kOptShuangpinFullPreedit = 14;
constexpr uint8_t kOptSortMode = 15;
constexpr uint8_t kOptPageSize = 16;
constexpr uint8_t kOptSecure = 17;

// ─── 候选记忆操作码（对齐 crates/runtime/src/wire.rs MEM_OP_*）───
constexpr uint8_t kMemOpPin = 0;
constexpr uint8_t kMemOpUnpin = 1;
constexpr uint8_t kMemOpDemote = 2;
constexpr uint8_t kMemOpUndemote = 3;
constexpr uint8_t kMemOpPinScoped = 4;
constexpr uint8_t kMemOpUnpinScoped = 5;
constexpr uint8_t kMemOpDemoteScoped = 6;
constexpr uint8_t kMemOpUndemoteScoped = 7;
constexpr uint8_t kMemOpDeleteCandidate = 8;
constexpr uint8_t kMemOpIsPinned = 9;
constexpr uint8_t kMemOpIsDemoted = 10;
constexpr uint8_t kMemOpIsPinnedScoped = 11;
constexpr uint8_t kMemOpIsDemotedScoped = 12;

// ─── EditState ModeBits 掩码（对齐 crates/protocol）───
constexpr uint16_t kModeAscii = 1u << 0;
constexpr uint16_t kModeAsciiPunct = 1u << 1;
constexpr uint16_t kModeFullWidth = 1u << 2;
constexpr uint16_t kModeTraditional = 1u << 3;
constexpr uint16_t kModeVimApp = 1u << 4;
constexpr uint16_t kModeSecure = 1u << 5;

struct CandidateItem {
    std::string text;
    std::string comment;
    bool hasComment = false;
    std::string sourceName;
    uint8_t kind = 0;
    uint8_t tier = 0;
    uint8_t matchLevel = 0;
    bool hasMatchLevel = false;
    uint8_t form = 0;
    uint32_t reasons = 0;
    int32_t score = 0;
    bool hasScore = false;
    int32_t wordSource = 0;

    std::string DisplayText() const
    {
        if (hasComment && !comment.empty()) {
            return text + "\t" + comment;
        }
        return text;
    }
};

struct SessionSnapshot {
    uint64_t sessionId = 0;
    std::string pinyin;
    std::string preedit;
    std::string syllableDisplay;
    uint8_t cursor = 0;
    uint16_t currentPage = 0;
    uint16_t totalPages = 0;
    uint32_t totalCandidates = 0;
    uint8_t pageSize = 7;
    std::vector<CandidateItem> pageCandidates;
    bool inCompose = false;
    std::string composePrefix;
    std::string composeRemaining;
    uint16_t modeBits = 0;
    uint8_t inputMode = 0;
    bool isSymbolPrefix = false;
    bool semicolonActive = false;
    uint64_t viewRev = 0;
    uint64_t memoryEpoch = 0;
    std::vector<uint8_t> editStateBytes;
    /// F3：权威数字槽位半开区间 [start, end)，源自 core `grid.digit_slots`。
    /// 候选窗据此判定编号；旧 runtime 缺字段时保持 (0,0) → 回退自算。
    uint8_t digitSlotStart = 0;
    uint8_t digitSlotEnd = 0;
    /// B1/F5：权威 `EditState.punct.after_digit`（光标前是否 ASCII 数字）。
    /// 旧 runtime 缺字段时保持默认 false。
    bool afterDigit = false;
    /// B1/F5：权威 `EditState.punct.double_quote_open` / `single_quote_open`（引号奇偶）。
    /// 旧 runtime 缺字段时保持默认 false。
    bool doubleQuoteOpen = false;
    bool singleQuoteOpen = false;

    bool IsAscii() const { return (modeBits & kModeAscii) != 0; }
    bool IsAsciiPunct() const { return (modeBits & kModeAsciiPunct) != 0; }
    bool IsFullWidth() const { return (modeBits & kModeFullWidth) != 0; }
    bool IsTraditional() const { return (modeBits & kModeTraditional) != 0; }
    int CandidateCount() const { return static_cast<int>(pageCandidates.size()); }
};

struct StepReply {
    std::string committedText;
    bool hasCommitted = false;
    bool consumed = false;
    SessionSnapshot snapshot;
    /// S4-2c-2a：postcard 编码的 `Vec<SpecFrame>`；空 = 本次回复无投机帧
    std::vector<uint8_t> speculative;
    /// S4-2c-2a：投机帧所属会话纪元（DLL 调 `taishen_interp_spec_match` 需要）
    uint32_t specEpoch = 0;
    /// S4-2c-2a：权威 `EditState` 哈希（同上）
    uint64_t stateHash = 0;
    /// B1/F5：宿主提交事务的光标相对偏移（字素簇）。配对符 `-1` = 上屏后左移 1 字，
    /// 普通/双字符标点 `0` = 留在末尾。旧 runtime 缺字段时保持默认 0（不移动光标）。
    int16_t caretDelta = 0;
};

struct SessionSettings {
    bool asciiMode = false;
    bool asciiPunct = false;
    bool traditional = false;
    bool fullWidth = false;
    bool fuzzy = false;
    uint32_t fuzzyFlags = 0;
    bool correction = true;
    bool mixMode = true;
    bool completion = true;
    bool contextAssoc = true;
    bool phraseEnabled = true;
    bool emoji = false;
    bool shuangpin = false;
    uint8_t shuangpinScheme = 0;
    bool shuangpinFullPreedit = true;
    uint8_t sortMode = 0;
    uint8_t pageSize = 7;
};

struct DictStatus {
    bool ready = false;
    int32_t loadStatus = 0;
    uint64_t entryCount = 0;
    std::string buildId;
};

struct ClassifyConfigWire {
    bool keyToggleAsciiCtrlSpace = true;
    uint8_t keyToggleAsciiShift = 1;
    uint8_t keyToggleFullwidth = 1;
    uint8_t keyTogglePunct = 1;
    uint8_t keyToggleTraditional = 'F';
    bool pageCommaPeriod = false;
    bool pageMinusEqual = true;
    bool pageBrackets = false;
    bool pageNumpad = false;
    bool pairPunct = true;
    bool shuangpin = false;
};

struct ExplicitEditStateWire {
    std::string bufferUtf8;
    uint8_t cursor = 0;
    uint16_t modeBits = 0;
    uint8_t special = 0;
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
};

// ─── 生命周期与词库管理 ───
uint32_t QueryProtocolVersion();
bool InitDict(const char* dictPath, bool blocking = false);
void Shutdown();
DictStatus QueryDictStatus();
int64_t SetResourcePath(uint8_t kind, const char* path);
bool FlushUserWrites(bool force);

// ─── 会话查询与步进（默认 sessionId=0）───
SessionSnapshot GetSnapshot(uint64_t sid = 0);
SessionSettings GetSettings(uint64_t sid = 0);
StepReply ProcessKey(uint32_t ch, uint64_t sid = 0);
/// F4a：直接步进完整 `InputEvent`（postcard 编码字节，原样透传 `RuntimeRequest::StepEvent` 变体 10）。
/// `eventBytes` 为 `protocol::InputEvent` 的完整 postcard 序列化（含变体判别值）。
StepReply StepEvent(const std::vector<uint8_t>& eventBytes, uint64_t sid = 0);
/// F4a 便捷封装：`InputEvent::Key { Char(codePoint) }` 步进（与 `ProcessKey` 对拍用）。
StepReply StepEventChar(uint32_t codePoint, uint64_t sid = 0);
StepReply Backspace(uint64_t sid = 0);
StepReply BackspaceSyllable(uint64_t sid = 0);
StepReply MoveCursor(int32_t delta, uint64_t sid = 0);
StepReply Page(int32_t delta, uint64_t sid = 0);
StepReply SelectCandidate(uint8_t pageIndex, uint64_t sid = 0);
StepReply Confirm(uint64_t sid = 0);
StepReply CommitRaw(uint64_t sid = 0);
StepReply ComposeUndo(uint64_t sid = 0);
StepReply Reset(uint64_t sid = 0);
StepReply TakeChar(bool first, uint64_t sid = 0);
/// S4-2c-2a：宿主回报已消费投机帧（`RuntimeRequest::ReportConsumed` 变体 49）。
/// `intentBytes` 为 postcard 编码的 `KeyIntent` 字节流，server 原样透传、零重算。
/// 返回 runtime 裁决后的完整 `StepReply`（`consumed == false` 即未命中）；
/// 调用方**必须**用其 `snapshot` / `committedText` / 投机三元组组装回包——
/// 宿主只有拿到回包才知道命中后上屏了什么，缺回包等于丢键。
StepReply ReportConsumed(uint64_t baseHash, const std::vector<uint8_t>& intentBytes, uint64_t sid = 0);
SessionSnapshot CommitWord(const std::string& pinyin, const std::string& word, uint64_t sid = 0);
SessionSnapshot SetOption(uint8_t key, uint32_t value, uint64_t sid = 0);
bool SetShuangpinScheme(const char* schemeId, uint64_t sid = 0);
bool GetCandidateAt(uint32_t globalIndex, std::string& outText, uint64_t sid = 0);
std::string ComposeInfo(uint64_t sid = 0);

// ─── 候选记忆（置顶/降权/删除）───
bool CandidateMemoryOp(
    uint8_t op,
    const char* pinyin,
    const char* word,
    uint8_t pageIndex,
    SessionSnapshot* outSnap = nullptr,
    uint64_t sid = 0);

// ─── 再转换与用户词库 I/O ───
bool Reconvert(
    const std::string& text,
    uint8_t maxCount,
    std::string& outPinyin,
    std::vector<std::string>& outCandidates);
bool UserDictStats(const char* explicitDb, uint64_t& outWords, uint64_t& outContexts);
int64_t ExportUserDict(const char* explicitDb, const char* outPath);
int64_t ImportUserDict(const char* explicitDb, const char* inPath);
bool ClearUserDict(const char* explicitDb);

// ─── 语音（N12 强回环，非回环返回 -12）───
int32_t VoiceStart(const char* serverUrl, const char* language);
bool VoiceStop();
bool VoiceResume();
int32_t VoiceState();
int32_t VoiceSetVadConfig(float threshold, float silenceSec, float minSpeechSec);
int32_t VoiceVadProcess(const float* samples, size_t count);
int32_t VoiceFlush();
int32_t VoiceTranscribe(const uint8_t* wav, size_t wavLen, std::string& outText);
bool VoiceInjectResult(const char* text, SessionSnapshot* outSnap = nullptr, uint64_t sid = 0);
int32_t DetectTaishen(const char* taishenBin, int32_t port);

// ─── classify.bin 编译、EditState 权威编码与同步 IPC classify 回退 ───
// `isaVersion` 指定目标 ISA：当前 ISA 用完整规则；N-1（ISA_VERSION-1）图规则 20 退化为仅 special。
bool BuildClassifyGraph(const ClassifyConfigWire& cfg, uint16_t isaVersion, std::vector<uint8_t>& outBytes);
bool EncodeEditState(uint64_t sid, std::vector<uint8_t>& outBytes);
bool EncodeExplicitEditState(const ExplicitEditStateWire& state, std::vector<uint8_t>& outBytes);
uint8_t ClassifySync(
    const ClassifyConfigWire& cfg,
    const uint8_t* statePtr,
    size_t stateLen,
    uint32_t code,
    uint16_t mods,
    uint8_t caps,
    std::vector<uint8_t>* outIntent = nullptr);

} // namespace rt
} // namespace taishen
