/// 泰深输入法 IMM32 兼容层 — 跨编译单元共享的全局运行态（V3.2）
///
/// 本头文件由 imm32_ime.cpp（导出函数 / DllMain）与 imm32_ipc.cpp
/// （状态机、配置热重载、Server IPC 桥接、消息队列）共同包含。
///
/// 状态保持全局作用域（不加命名空间）：导出函数与 DllMain 直接按原名访问，
/// 与拆分前一致；DLL 只经 .def 显式导出 IMM32 函数集，内部符号不外泄。

#pragma once

#include <windows.h>
#include <imm.h>
#include <immdev.h>

#include <deque>
#include <mutex>
#include <string>
#include <unordered_map>
#include <vector>

#include "config_reader.h"
#include "interp_host.h"
#include "render_ipc.h"
#include "tsf_keyevent.h"

namespace taishen {
class CRenderIpcClient;
}

/// DLL 模块句柄（DllMain 设置）
extern HMODULE g_hModule;

/// IME 窗口类名（ImeInquire 返回，系统为每个 HIMC 创建该类的窗口）
constexpr wchar_t kImeWndClass[] = L"TaishenImeWindow";

/// TRANSMSGLIST 待投递队列单 HIMC 上限
constexpr size_t kMaxPendingMessagesPerHimc = 256;

/// IPC 客户端（堆上单例、进程退出由 OS 回收，避免 loader lock 内析构）
extern std::mutex g_clientPtrMutex;
extern taishen::CRenderIpcClient* g_clientPtr;
taishen::CRenderIpcClient& Client();

/// 初始化锁 + 全局运行态（受 g_ipcMutex 保护）
extern std::mutex g_initMutex;
extern bool g_clientInitialized;

extern std::mutex g_ipcMutex;
extern uint64_t g_renderSessionId;
extern uint64_t g_keySeq;
extern ULONGLONG g_configStamp;
extern taishen::ImeConfig g_appCfg;
extern taishen::EditStateCache g_editState;
extern taishen::PresentationViewCache g_viewCache;
extern bool g_inlinePreedit;
extern bool g_multiRowExpanded;
extern bool g_quoteOpen;
extern bool g_dquoteOpen;

/// 组合与消息状态
extern HIMC g_activeHimc;
extern bool g_composing;
extern bool g_candidateOpen;
extern bool g_candidateNotified;

/// GCS_COMPSTR / GCS_RESULTSTR（GFxIME 通过 ImmGetCompositionString 读取）
extern std::mutex g_strMutex;
extern std::wstring g_compString;
extern std::wstring g_resultString;

/// TRANSMSGLIST 待投递队列
extern std::mutex g_messageMutex;
extern std::unordered_map<HIMC, std::deque<TRANSMSG>> g_pendingMessages;

void ClearPendingMessages(HIMC hIMC);
std::wstring GetDllDir();
std::wstring GetSelfProcessName();
/// 登录/系统会话宿主拒绝服务（BUG-2026-10-31-01）
bool IsSystemLogonHost();
void EnsureImeWndClass();
bool KeyDownInState(int vk, CONST LPBYTE lpbKeyState);
bool CapsLockInState(CONST LPBYTE lpbKeyState);
bool EnsureClientReady();
void ReloadConfigIfChangedLocked();
void SendRemoteResetCommitLocked();
void SendRemoteCommitLocked(const std::string& pinyin,
                            const std::string& word,
                            int32_t index);
void ApplyRemoteResponseLocked(const taishen::ipc::CandidateListResponse& resp);
std::wstring BuildDisplayPinyinWideLocked();
RECT GetCaretRect();
void UpdateRemoteCandidateUiLocked(const std::wstring& displayPinyin);
void SyncComposition(HIMC himc, const std::wstring& pinyin,
                     std::vector<TRANSMSG>& msgs);
void AppendCommitMessages(const std::wstring& text, std::vector<TRANSMSG>& msgs);
void SyncCandidateNotify(bool open, std::vector<TRANSMSG>& msgs);
void CommitFinalText(HIMC himc, const std::wstring& rawText,
                     std::vector<TRANSMSG>& msgs);
void ConsumePrefixForPunctLocked(std::string& outPrefixUtf8);
UINT FlushMessagesToList(HIMC hIMC, LPTRANSMSGLIST lpTransMsgList,
                         const std::vector<TRANSMSG>& msgs);
