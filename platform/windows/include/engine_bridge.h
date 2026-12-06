#ifndef TAISHEN_ENGINE_BRIDGE_H
#define TAISHEN_ENGINE_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// 候选裁决元数据（与 Rust ffi::EngineCandidateMeta 布局严格一致）
typedef struct EngineCandidateMeta {
    uint8_t tier;
    uint8_t match_level;
    uint8_t has_match_level;
    uint8_t form;
    uint32_t reasons;
    int32_t score;
    uint8_t has_score;
} EngineCandidateMeta;

/// 初始化引擎，dict_path 为系统词库路径（NULL 则回退内置词库），返回 0 成功
int engine_init(const char* dict_path);

/// 词库就绪状态：0=内置兜底/加载中，1=大词库就绪
int engine_dict_ready(void);

/// 设置用户词库路径（V0.2.2），user_path 为 NULL/空则禁用，返回 0 成功
int engine_set_user_dict_path(const char* user_path);

/// 处理按键，返回候选词数量。-1 表示未初始化
int engine_process_key(int ch);

/// 退格，返回当前候选词数量
int engine_backspace(void);

/// 获取当前拼音串，返回字符串长度（含 null 终止符）
int engine_get_pinyin_str(char* buf, int buf_len);

/// 获取组合区显示串（双拼模式已还原成全拼音节），返回含 null 的所需容量
int engine_get_preedit_str(char* buf, int buf_len);

/// 分号此刻是否该作为双拼编码键：1=是 / 0=否（缓冲为空/全拼/特殊模式返回 0）
int engine_semicolon_key_active(void);

/// 设置双拼组合区显示全拼音节：1=显示全拼 / 0=显示按键（0.1.68）
int engine_set_shuangpin_full_preedit(int enabled);

/// 获取候选词总数
int engine_get_candidate_count(void);

/// 全量候选数（跨页总数）：TSF 候选 UIElement 的 GetCount 语义
int engine_get_total_candidate_count(void);

/// 组词撤销：回退上一个已选词。返回长度含 null；无已选词返回 0
int engine_compose_undo(char* buf, int buf_len);
// 组词已选前缀（V0.6.x）：已选词汉字串，非组词返回空；返回长度含 null。
int engine_compose_prefix(char* buf, int buf_len);

/// 每页候选数：宿主算页起始索引用
int engine_get_page_size(void);

/// 按全局索引取候选（跨页）：TSF 候选 UIElement 的 GetString 语义
int engine_get_candidate_at(int index, char* buf, int buf_len);

/// 是否处于动态组词模式（V0.5）：1=是 0=否
int engine_in_compose(void);

/// 组词模式当前音节（V0.5）：候选窗显示用。返回长度含 null
int engine_compose_info(char* buf, int buf_len);

/// 组词模式剩余音节（V0.5.11）：编辑区 composition 显示用。返回长度含 null
int engine_compose_remaining(char* buf, int buf_len);

/// 音节分隔显示串（V0.5.13 音节可视化）：zhongguo → "zhong'guo"。
/// 输入全程可用（候选窗拼音区 + composition）。组词模式返回当前音节起带分隔。返回长度含 null
int engine_syllable_display(char* buf, int buf_len);

/// 获取指定候选词，返回字符串长度（含 null 终止符）
int engine_get_candidate(int index, char* buf, int buf_len);

/// 选择候选词，提交文本写入 buf，返回包含 NUL 的所需容量。
/// buf_len 不足时只写入可容纳的前缀并补 NUL；调用方应先查询容量。
int engine_select_candidate(int index, char* buf, int buf_len);

/// 以词定字（V0.2.24）：取当前页首个候选首/末字符上屏（first: 1=首 0=末），返回文本长度
int engine_take_char(int first, char* buf, int buf_len);

/// 设置候选排序模式（P0-2）：0=默认 1=单字优先 2=长词优先，返回 0 成功 / -1 未初始化
int engine_set_sort_mode(int mode);

/// 查询候选排序模式：0=默认 1=单字优先 2=长词优先 / -1 未初始化
int engine_get_sort_mode();

/// 设置智能联想开关：1=开 0=关，返回 0 成功 / -1 未初始化
int engine_set_context_assoc(int enabled);

/// 查询智能联想开关：1=开 / 0=关 / -1 未初始化
int engine_get_context_assoc();

/// 设置前缀补全开关（V0.6.x）：1=开 0=关。关闭后不再产生「只差一个音节」的补全候选
int engine_set_completion(int enabled);

/// 查询前缀补全开关：1=开 / 0=关 / -1 未初始化
int engine_get_completion();

/// 落盘用户数据写入队列：force=1 立即写，force=0 按阈值写。返回待写条数 / -1 未初始化
int engine_flush_user_writes(int force);

/// 查询用户词库统计（Q2.2）：返回 0 成功 / -1 失败；db_path 为 NULL/空则使用默认路径
int engine_user_dict_stats(const char* db_path, int* out_word_count, int* out_context_count);

/// 导出用户词库为 UTF-8 TSV 文本（Q2.2）：返回导出条数 >=0 / -1 失败
int engine_export_user_dict(const char* db_path, const char* out_txt_path);

/// 导入 UTF-8 词表到用户词库（Q2.2）：返回导入条数 >=0 / -1 失败
int engine_import_user_dict(const char* db_path, const char* in_txt_path);

/// 清空用户词库与学习上下文（Q2.2）：返回 0 成功 / -1 失败
int engine_clear_user_dict(const char* db_path);

/// 词库加载状态（阶段 1 诊断）：0=未初始化 1=加载中 2=就绪
/// 3=文件不存在 4=拒绝访问 5=加载失败 6=未提供路径
int engine_dict_load_status(void);

/// 已加载的系统词条数（未就绪返回 0）。诊断用：容器内 ACL 未放行时为 0
int engine_dict_entry_count(void);

/// 查询引擎构建标识（version+git@ts），buf 为 NULL 返回所需长度，否则写入 NUL 结尾 UTF-8
int engine_build_id(char* buf, int buf_len);

/// 加载离线上下文先验表（context_prior.db）；NULL = 跳过。返回搭配对数 / -1 未初始化
int engine_set_context_prior_path(const char* path);

/// 加载 bigram 搭配表（bigram.db，拆组内打分用）；NULL = 跳过。返回搭配对数
int engine_set_bigram_path(const char* path);

/// 查询第 index 个候选的来源：1=用户词 2=专业词库 3=系统词 / -1 越界或未初始化
int engine_get_candidate_source(int index);

/// 查询当前页第 index 个候选的裁决元数据（tier/reasons/score），成功返回 0 / -1 失败
int engine_get_candidate_meta(int index, EngineCandidateMeta* out);

/// 兜底记录一次外部已上屏选词（学习 + 上下文 + 领域热度），返回 0 成功 / -1 失败
int engine_commit_word(const char* pinyin, const char* word);

/// 设置专业词库分类文件（对标微软/搜狗分类词库）：txt 每行 `词 拼音`，NULL=停用
int engine_set_domain_dict_path(const char* path);

/// 加载拆字反查词库（V0.2.25），NULL = 仅内置空表
int engine_set_radical_path(const char* path);

/// 设置候选词数量上限，返回 0 成功 / -1 未初始化
int engine_set_candidate_count(int count);

/// 设置模糊音开关（RIME 拼写变体，0.1.14），返回 0 成功 / -1 未初始化
int engine_set_fuzzy(int enabled);

/// 查询模糊音开关：1=开 / 0=关 / -1 未初始化
int engine_get_fuzzy(void);

/// 设置模糊音 9 组独立开关掩码（Q2.1），返回 0 成功 / -1 未初始化
int engine_set_fuzzy_flags(uint32_t flags);

/// 查询模糊音 9 组独立开关掩码（0..0x1FF）/ -1 未初始化
int engine_get_fuzzy_flags(void);

/// 设置双拼模式（RIME 微软双拼方案，0.1.14），返回 0 成功 / -1 未初始化
int engine_set_shuangpin(int enabled);

/// 查询双拼模式：1=开 / 0=关 / -1 未初始化
int engine_get_shuangpin(void);

/// 设置智能纠错开关（键盘相邻键容错，0.2.10），返回 0 成功 / -1 未初始化
int engine_set_correction(int enabled);

/// 查询智能纠错开关：1=开 / 0=关 / -1 未初始化
int engine_get_correction(void);

/// 设置中英混输开关（中文模式候选末尾英文候选，0.2.8），返回 0 成功 / -1 未初始化
int engine_set_mix_mode(int enabled);

/// 查询中英混输开关：1=开 / 0=关 / -1 未初始化
int engine_get_mix_mode(void);

/// 设置简繁转换开关（候选输出转繁体，0.2.11），返回 0 成功 / -1 未初始化
int engine_set_traditional(int enabled);

/// 查询简繁转换开关：1=开 / 0=关 / -1 未初始化
int engine_get_traditional(void);

/// 设置快捷短语开关（简码→短语，0.2.12），返回 0 成功 / -1 未初始化
int engine_set_phrase_enabled(int enabled);

/// 查询快捷短语开关：1=开 / 0=关 / -1 未初始化
int engine_get_phrase_enabled(void);

/// 加载外部短语文件（0.2.12，每行 code=text，# 注释），NULL = 仅内置
int engine_set_phrase_path(const char* path);

/// 设置英文模式，返回 0 成功 / -1 未初始化
int engine_set_ascii_mode(int enabled);

/// 查询英文模式：1=英文 / 0=中文 / -1 未初始化
int engine_get_ascii_mode(void);

/// 设置中英标点开关（P0-2）：1=英文标点透传 / 0=中文标点全角化
int engine_set_ascii_punct(int enabled);

/// 查询中英标点开关：1=英文标点 / 0=中文标点 / -1 未初始化
int engine_get_ascii_punct(void);

/// 设置 Emoji 开关（P2-5）：1=开 / 0=关
int engine_set_emoji(int enabled);

/// 查询 Emoji 开关：1=开 / 0=关 / -1 未初始化
int engine_get_emoji(void);

/// 查询当前输入模式（P1-4）：0=拼音 1=计算器c 2=数字大写R 3=Unicode U 4=符号v 5=拆字u
int engine_input_mode(void);
/// v 前缀即时反馈态判定（0.2.32）：1=v 前缀（拼音串恰为 v）0=否 -1=未初始化
int engine_is_symbol_prefix(void);
/// 设置双拼方案（P2-7）：mspy/flypy/sogou/zrm/ziguang/jiajia。返回 1 成功 / 0 未知。
int engine_set_shuangpin_scheme(const char* id);

/// P2-1 删除光标前一个音节（Ctrl+BackSpace）。返回当前页候选数。
int engine_backspace_syllable(void);

/// P2-1 / S2.1 移动拼音光标：±1 音节边界（Tab/Ctrl+左右），±2 逐字符（左右），-3/3 首尾（Home/End）。返回新位置。
int engine_move_cursor(int delta);

/// P2-1 查询光标位置（pinyin_buf 字符索引）。
int engine_get_cursor(void);

/// P2-1 删除当前页指定候选（Ctrl+Delete）：从用户词库移除并重查。
int engine_delete_candidate(int index);

/// V0.5.7 置顶候选（词级）：word 加入 pin_words，候选里出现即置顶。
/// 返回 1=新增 0=已在置顶集合 -1=失败。
int engine_pin_word(const char* word);

/// V0.5.7 取消置顶（词级）：word 从 pin_words 移除。
/// 返回 1=确实移除 0=原本未置顶 -1=失败。
int engine_unpin_word(const char* word);

/// V0.5.7 降权候选（Eric 决策：删除=降权压出前 2 屏）：word 加入 demoted_words。
/// 返回 1=新增 0=已降权 -1=失败。
int engine_demote_word(const char* word);

/// V0.5.7 恢复候选：word 从 demoted_words 移除，回到原排序位置。
/// 返回 1=确实恢复 0=原本未降权 -1=失败。
int engine_undemote_word(const char* word);

/// V0.5.7 是否已置顶（词级，菜单动态显示）：1=是 0=否 -1=失败。
int engine_is_pinned(const char* word);

/// V0.5.7 是否已降权（菜单动态显示）：1=是 0=否 -1=失败。
int engine_is_demoted(const char* word);

/// Phase 4 编码级提降权（pinyin 为 NULL/空串时自动使用当前活跃编码键，不跨读音误伤）。
int engine_pin_word_scoped(const char* pinyin, const char* word);
int engine_unpin_word_scoped(const char* pinyin, const char* word);
int engine_demote_word_scoped(const char* pinyin, const char* word);
int engine_undemote_word_scoped(const char* pinyin, const char* word);
int engine_is_pinned_scoped(const char* pinyin, const char* word);
int engine_is_demoted_scoped(const char* pinyin, const char* word);

/// 清空引擎状态
void engine_reset(void);

// ── V0.5 语音输入 FFI（SPEC docs/modules/voice-input/SPEC.md 4.1）──

/// 启动语音输入。server_url: whisper-server URL（NULL=自管路径）；language: zh/auto（NULL=zh）
/// 返回 0=成功 / -1=引擎未初始化
int engine_voice_start(const char* server_url, const char* language);

/// 配置 VAD 参数（config.ini voice_vad_* 注入引擎）。返回 0=成功 / -1=未初始化 / -2=参数越界
int engine_voice_set_vad_config(float threshold, float silence_sec, float min_speech_sec);

/// 恢复识别（转写失败后调用，错误态 → Listening）。返回 0=成功 / -1=未初始化
int engine_voice_resume(void);

/// 停止语音输入。返回 0=成功 / -1=未初始化
int engine_voice_stop(void);

/// 处理一帧 PCM（16kHz mono f32）。返回 0=silence 1=speech 2=pending_transcribe / -1=未初始化
int engine_vad_process(const float* samples, int sample_count);

/// 转写 WAV 音频（阻塞 HTTP，超时 120s）。
/// 返回 0=成功(result_buf) / -1=网络错误 / -2=超时 / -3=空结果 / -4=参数错误 / -5=未初始化
int engine_voice_transcribe(const unsigned char* wav_data, int wav_len,
                            char* result_buf, int result_capacity);

/// 注入语音转写结果到候选列表。返回 1=已注入 / 0=空文本 / -1=未初始化
int engine_voice_result(const char* text);

/// 获取语音状态: 0=idle 1=listening 2=transcribing 3=error / -1=未初始化
int engine_voice_state(void);

/// 冲刷 VAD 剩余语音。返回 1=有待转写段 / 0=无 / -1=未初始化
int engine_voice_flush(void);

/// 检测泰深 whisper-server。taishen_bin: ~/.taishen/bin/ 路径（NULL 跳过文件检查）；port: 端口
/// 返回 0=不可用 / 1=可用(直连) / 2=exe存在但未启动
int engine_detect_taishen(const char* taishen_bin, int port);

/// 翻页。delta: +1 下一页 / -1 上一页。返回当前页候选数
int engine_page(int delta);

/// 获取当前页码（0 起）
int engine_get_current_page(void);

/// 获取总页数
int engine_get_total_pages(void);

/// Q3.1 TSF 再转换：按选定汉字反查拼音并返回候选列表（`\n` 分隔）。
/// 返回候选条数（0 = 无有效中文或不可反查，-1 = 参数错误）。
int engine_reconvert(const char* text, int max_count,
                     char* pinyin_buf, int pinyin_buf_len,
                     char* cands_buf, int cands_buf_len);

/// 销毁引擎
void engine_destroy(void);

// ── S0.5-5 / S0.5-6 服务端运行时桥接（crates/runtime 过渡导出，S1-6 迁入独立 runtime staticlib）──

typedef struct ServerClassifyConfigC {
    uint8_t key_toggle_ascii_ctrl_space;
    uint8_t key_toggle_ascii_shift;
    uint8_t key_toggle_fullwidth;
    uint8_t key_toggle_punct;
    uint8_t key_toggle_traditional;
    uint8_t page_comma_period;
    uint8_t page_minus_equal;
    uint8_t page_brackets;
    uint8_t page_numpad;
    uint8_t pair_punct;
} ServerClassifyConfigC;

typedef struct ServerEditStateC {
    const uint8_t* buffer_utf8;
    size_t buffer_utf8_len;
    uint8_t cursor;
    uint16_t mode_bits;
    uint8_t special;
    uint8_t semicolon_active;
    uint8_t in_compose;
    uint8_t page_len;
    uint8_t double_quote_open;
    uint8_t single_quote_open;
    uint8_t after_digit;
    uint16_t page_cursor;
    uint64_t memory_epoch;
    uint64_t view_rev;
    uint64_t last_ts_ms;
} ServerEditStateC;

/// 释放由 `taishen_server_build_classify_graph` / `taishen_server_encode_edit_state` 返回的缓冲区
void taishen_server_free_bytes(uint8_t* ptr, size_t len);

/// 按当前设置编译 Windows ISA v1 `classify.bin`（TSCG），成功返回 0
int32_t taishen_server_build_classify_graph(const ServerClassifyConfigC* cfg,
                                            uint8_t** out_ptr,
                                            size_t* out_len);

/// 将 `ServerEditStateC` 编码为权威 `protocol::EditState` postcard 字节流，成功返回 0
int32_t taishen_server_encode_edit_state(const ServerEditStateC* st,
                                         uint8_t** out_ptr,
                                         size_t* out_len);

/// S0.5-6 同步 IPC classify 回退（调用 `core_engine::classify_ref`），返回 0=Pass / 1=Eat / 2=EatAndStep
uint8_t taishen_server_classify_sync(const ServerClassifyConfigC* cfg,
                                     const uint8_t* state_ptr,
                                     size_t state_len,
                                     uint32_t code,
                                     uint32_t mods,
                                     uint32_t caps,
                                     uint8_t* intent_out,
                                     size_t intent_cap,
                                     size_t* intent_len);

#ifdef __cplusplus
}
#endif

#endif // TAISHEN_ENGINE_BRIDGE_H
