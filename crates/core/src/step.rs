//! 唯一确定性状态转移内核（`core::step`，S1-5）。
//!
//! 架构约束：
//! - **A1 / N3**：纯 `#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零 `HashMap/HashSet`、
//!   零浮点、零墙钟/线程/文件系统/网络调用；
//! - **K4**：`EditState.buffer` 容量 128 溢出时确定性自动上屏已确定最前段（组词栈首段，
//!   或首选候选覆盖的最长前缀），通过 `HostTransaction` 原子提交并腾出空间接受新键；
//! - **N5**：全部候选排序使用 `LogProb = i32` + `RankKey { score, len, entry_id }` 全序；
//! - **N6**：填充 `Provenance { lexicon, memory, decode, .. }` 与确定性 `state_hash`；
//! - **N7**：`step_key` 与 `classify_ref` 同源，先裁决吞键再查词库，verdict 与词库完全无关；
//! - **N9**：组合内 `memory_epoch` 钉住不漂移，仅在组合边界（上屏/取消/失焦/安全态/空串起步）推进；
//! - **N10**：置顶/降权尊重 `MemoryView::is_pinned_for` / `is_demoted_for`；
//! - **N11**：`ModeBits::SECURE` 时清空输入缓冲与滚动上文、零 `MemoryDelta`、零投机帧、丢弃 `SurroundingSync`。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use dict::{LexiconSnapshot, Sha256, sha256_trunc128};
#[cfg(any(test, kani))]
use protocol::KeyVerdict;
use protocol::{
    BUFFER_CAPACITY, Badges, COMPOSE_STACK_CAPACITY, COMPOSE_TEXT_CAPACITY, CandidateItem,
    CandidateKind, CandidateOpKind, EditState, GridSpec, Hash128, HostTransaction, InputEvent,
    InputLattice, KeyIntent, MemoryDelta, ModeBits, Orientation, Preedit, PresentationModel,
    Provenance, ROLLING_CJK_CAPACITY, SpecialMode, StepOutput,
};

#[cfg(any(test, kani))]
use crate::classify::{ClassifyConfig, ClassifyKeyEvent, classify_ref_impl};
use crate::memory::{CandidateDiag, DecodeOptions, MemoryView, StepMetadata};
use crate::pinyin::split_first_syllable;
use crate::pipeline::{
    DecodeConfig, PipelineCandidate, decode_pinyin_candidates,
    decode_pinyin_candidates_with_compose, decode_shuangpin_via_channel, diag_tier,
    meta_tier_for_source, split_compose_syllables_for, split_syllables_lenient_str,
};
use crate::ranking::{Form, Source, reason};
use crate::shuangpin;
use crate::symbol;

/// K4 溢出最长前缀探测上限（覆盖绝大多数多音节词条并保证确定性有界耗时）。
const OVERFLOW_PREFIX_MAX_SCAN: usize = 32;

/// 候选页大小硬上限 = 9（FIX-PLAN-OMNIPLATFORM F1 / 已定决策 2）：
/// 数字键 1..9 绑定槽 0..8，`0` 键只吞不选（映射槽 9 恒越界 → 无操作）。
/// 与 runtime `host.rs` 三处 `clamp(1, 9)` 及 `DecodeOptions` 默认 7 对齐，消除审计 P1-6 两端不一致。
#[inline]
fn effective_page_size(opts: &DecodeOptions) -> usize {
    usize::from(opts.page_size.clamp(1, 9))
}

/// 计算 `EditState` 的确定性 64 位状态哈希（域分离 SHA-256 截断前 8 字节，零 `RandomState`）。
///
/// 字段喂入序唯一真源为 `protocol::EditState::feed_hash`（C3：消除 core/runtime 双副本漂移源），
/// 本函数仅为 4 行薄封装；对照单测锁死与 feed_hash 单源逐字节一致。
pub fn edit_state_hash(state: &EditState) -> u64 {
    let mut h = Sha256::new();
    state.feed_hash(|b| h.update(b));
    let digest = h.finalize();
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

/// 返回 `core::step` 解码管线的确定性版本哈希（填入 `Provenance.decode`）。
fn core_decode_hash() -> Hash128 {
    sha256_trunc128(b"taishen.core.step.decode.v1")
}

/// 同源按键裁决 + 状态转移入口（N7：`classify_ref` ≡ `step_key.verdict`）。
///
/// 严格先仅凭 `(cfg, state, key_event)` 调用 [`classify_ref_impl`] 得出 `(verdict, intent)`，
/// 绝不在吞键裁决前访问 `dict` 或 `memory`；仅当 `verdict == EatAndStep` 且存在 `intent` 时
/// 调用 [`step`] 计算下一步状态。
#[cfg(any(test, kani))]
pub(crate) fn step_key(
    cfg: &ClassifyConfig,
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    key_event: ClassifyKeyEvent,
) -> (KeyVerdict, Option<StepOutput>) {
    let (verdict, intent) = classify_ref_impl(cfg, state, key_event);
    match (verdict, intent) {
        (KeyVerdict::EatAndStep, Some(intent)) => {
            let out = step(dict, memory, state, InputEvent::Key { intent });
            (verdict, Some(out))
        }
        _ => (verdict, None),
    }
}

/// 唯一确定性状态转移入口（C4 / §3.8 / §3.10）。
pub fn step(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    event: InputEvent,
) -> StepOutput {
    let mut next = state.clone();
    // 防御性钳制输入光标与组词边界，保证状态转移永不越界。
    let initial_buf_len = next.buffer.len() as u8;
    if next.cursor > initial_buf_len {
        next.cursor = initial_buf_len;
    }
    if next.in_compose {
        let raw_frozen: usize = next.compose_stack.iter().map(|&n| usize::from(n)).sum();
        if raw_frozen > next.buffer.len() {
            next.in_compose = false;
            clear_compose_state(&mut next);
        } else if usize::from(next.cursor) < raw_frozen {
            next.cursor = raw_frozen as u8;
        }
    }

    let mut host_tx: Option<HostTransaction> = None;
    let mut memory_deltas: Vec<MemoryDelta> = Vec::new();
    let mut epoch_bump: u32 = 0;
    let mut bump_view_rev = true;
    let mut composition_boundary = false;

    let opts = memory.decode_options();
    let page_size = effective_page_size(&opts);
    let was_empty = state.buffer.is_empty();
    let is_secure = state.mode.contains(ModeBits::SECURE);

    // 组合起步（空缓冲收到新输入前）对齐最新 memory_epoch；组合进行中保持钉住（N9）。
    if was_empty {
        next.memory_epoch = memory.epoch();
    }

    match event {
        InputEvent::Tick { at_ms } => {
            next.last_ts_ms = at_ms;
            bump_view_rev = false;
            epoch_bump = 1;
        }
        InputEvent::Focus { .. } => {
            let had_buf = !next.buffer.is_empty();
            clear_transient_buffer(&mut next);
            next.rolling_cjk.clear();
            composition_boundary = true;
            epoch_bump = 1;
            if had_buf {
                host_tx = Some(HostTransaction {
                    delete_before_caret: 0,
                    commit_text: None,
                    preedit: Some(Preedit {
                        text: String::new(),
                        caret_grapheme: 0,
                    }),
                    caret_delta: 0,
                });
            }
        }
        InputEvent::ContextUpdate(sig) => {
            next.mode.set(ModeBits::SECURE, sig.secure);
            epoch_bump = 1;
            if sig.secure {
                let had_buf = !next.buffer.is_empty();
                clear_transient_buffer(&mut next);
                next.rolling_cjk.clear();
                composition_boundary = true;
                if had_buf {
                    host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: None,
                        preedit: Some(Preedit {
                            text: String::new(),
                            caret_grapheme: 0,
                        }),
                        caret_delta: 0,
                    });
                }
            }
        }
        InputEvent::SurroundingSync { before, after: _ } => {
            if is_secure {
                // N11：安全输入框严禁保留周围文本
                bump_view_rev = false;
            } else {
                // F6：标点/引号奇偶/after_digit 与句末清滚动全部收敛到 core 统一维护
                update_punct_from_text(&mut next.punct, &before);
                sync_rolling_cjk_from_surrounding(&mut next, &before);
            }
        }
        InputEvent::PreeditTap {
            rev,
            grapheme_index,
        } => {
            if rev != state.view_rev || is_secure {
                bump_view_rev = false;
            } else {
                let min_cur = compose_frozen_chars(&next);
                let clamped = usize::from(grapheme_index).clamp(min_cur, next.buffer.len()) as u8;
                next.cursor = clamped;
                if !next.buffer.is_empty() {
                    host_tx = Some(current_preedit_tx(dict, memory, &next, &opts));
                }
            }
        }
        InputEvent::CandidateOp { rev, index, op } => {
            if rev != state.view_rev || is_secure {
                // 过期修订号或安全框一律丢弃（§3.1 / N11）
                bump_view_rev = false;
            } else {
                let cands = query_candidates(dict, memory, &next, &opts);
                let page_start = usize::from(next.page_cursor) * page_size;
                let abs_idx = page_start.saturating_add(usize::from(index));
                if let Some(cand) = cands.get(abs_idx) {
                    match op {
                        CandidateOpKind::Click => {
                            apply_candidate_selection(
                                dict,
                                memory,
                                &mut next,
                                &opts,
                                cand,
                                &mut host_tx,
                                &mut memory_deltas,
                                &mut composition_boundary,
                            );
                        }
                        CandidateOpKind::Pin => {
                            memory_deltas.push(MemoryDelta::PinWord {
                                word: cand.text.clone(),
                            });
                        }
                        CandidateOpKind::Demote => {
                            memory_deltas.push(MemoryDelta::DemoteWord {
                                word: cand.text.clone(),
                            });
                        }
                        CandidateOpKind::Delete => {
                            memory_deltas.push(MemoryDelta::DeleteUserWord {
                                word: cand.text.clone(),
                            });
                        }
                    }
                }
            }
        }
        InputEvent::GlobalCandidateSelect { rev, index } => {
            if rev != state.view_rev || is_secure {
                bump_view_rev = false;
            } else {
                // F6：跨页全局槽位由 core 原生定位（不依赖 page_cursor 预改写）
                let cands = query_candidates(dict, memory, &next, &opts);
                if let Ok(abs_idx) = usize::try_from(index)
                    && let Some(cand) = cands.get(abs_idx)
                {
                    apply_candidate_selection(
                        dict,
                        memory,
                        &mut next,
                        &opts,
                        cand,
                        &mut host_tx,
                        &mut memory_deltas,
                        &mut composition_boundary,
                    );
                }
            }
        }
        InputEvent::CommitWord { pinyin: _, word } => {
            if is_secure {
                bump_view_rev = false;
            } else if !next.buffer.is_empty() || next.in_compose {
                // F6：组合中调用直接拒绝（不改状态、不学习、不上屏）
                bump_view_rev = false;
            } else if word.is_empty() {
                next.punct.after_digit = false;
            } else {
                // F6：滚动上文/标点更新与学习增量全部由 core 统一维护（与 SurroundingSync 同源）
                let prev = trailing_cjk_context_word(&next.rolling_cjk);
                append_rolling_cjk(&mut next, &word);
                update_punct_from_text(&mut next.punct, &word);
                if !next.mode.contains(ModeBits::ASCII) {
                    memory_deltas.push(MemoryDelta::LearnWord {
                        word: word.clone(),
                        weight: 1,
                    });
                    if let Some(dom_id) = dict.word_domain(&word)
                        && let Ok(domain) = u8::try_from(dom_id)
                    {
                        memory_deltas.push(MemoryDelta::RecordDomainHit {
                            domain,
                            word: word.clone(),
                        });
                    }
                    if !prev.is_empty() && prev != word {
                        memory_deltas.push(MemoryDelta::LearnContextPair {
                            prev,
                            next: word.clone(),
                        });
                    }
                }
            }
        }
        InputEvent::LatticeInput(lattice) => {
            if is_secure {
                bump_view_rev = false;
            } else {
                let text = flatten_lattice(&lattice);
                if !text.is_empty() {
                    // F6：语音/格输入注入为待确认候选（不直接上屏）。文本落在 buffer
                    // （进 edit_state_hash 与 EventLog 回放），候选由 query_candidates 以
                    // Source::Voice 单条产出，统一走 view.items。
                    clear_transient_buffer(&mut next);
                    for ch in text.chars() {
                        if next.buffer.len() >= BUFFER_CAPACITY {
                            break;
                        }
                        let _ = next.buffer.push(ch);
                    }
                    next.cursor = next.buffer.len() as u8;
                    next.lattice_active = true;
                    next.in_compose = false;
                }
            }
        }
        InputEvent::Touch { .. } => {
            bump_view_rev = false;
        }
        InputEvent::Key { intent } => {
            if is_secure {
                // N11 纵深守卫：安全态下绝不累积、绝不学习、绝不产生候选
                let had_buf = !next.buffer.is_empty();
                clear_transient_buffer(&mut next);
                next.rolling_cjk.clear();
                composition_boundary = true;
                if had_buf {
                    host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: None,
                        preedit: Some(Preedit {
                            text: String::new(),
                            caret_grapheme: 0,
                        }),
                        caret_delta: 0,
                    });
                }
            } else if matches!(intent, KeyIntent::Char(';'))
                && opts.shuangpin_mode
                && !next.semicolon_active
            {
                // F6：双拼模式下不可插入的半角分号保持旧 `can_insert_key` 忽略口径
                // （真实分类路径的分号由 semicolon_active → Char(';') 或全角 '；' 表达）
                bump_view_rev = false;
            } else {
                handle_key_intent(
                    dict,
                    memory,
                    &mut next,
                    &opts,
                    intent,
                    &mut host_tx,
                    &mut memory_deltas,
                    &mut composition_boundary,
                );
            }
        }
        _ => {
            // `#[non_exhaustive]` 向前兼容：未知未来事件保持当前状态不变。
            bump_view_rev = false;
        }
    }

    // 重算特殊模式标志、双拼分号位并更新组合边界 epoch（N9）
    // F6：语音候选态（buffer 暂存中文文本）必须保持 SpecialMode::None，
    // 否则以 c/R/U 开头的文本会误触发 classify 规则 9 的计算器/数字模式。
    next.special = if next.lattice_active {
        SpecialMode::None
    } else {
        detect_special_mode(&next.buffer)
    };
    // F1：符号前缀态派生（buffer 首字符为 v，大小写不敏感）。存储字段供权威会话态使用；
    // classify_ref 的 AlphaView 与图 VAR 0x20 均从 buffer 独立派生（不读此字段，保 ClassifySync 解码态权威）。
    next.symbol_prefix = !next.lattice_active
        && next
            .buffer
            .first()
            .is_some_and(|ch| ch.eq_ignore_ascii_case(&'v'));
    // TD-5：特殊模式前缀态派生（buffer 单字符 R/U/c，大小写敏感）。存储字段供权威会话态使用；
    // classify_ref 的 AlphaView 与图 VAR 0x21 均从 buffer 独立派生（不读此字段，保 ClassifySync 解码态权威）。
    next.special_prefix = !next.lattice_active
        && next.buffer.len() == 1
        && next
            .buffer
            .first()
            .is_some_and(|ch| matches!(ch, 'R' | 'U' | 'c'));
    if next.buffer.is_empty() {
        next.lattice_active = false;
        next.in_compose = false;
        clear_compose_state(&mut next);
        next.semicolon_active = false;
        next.page_cursor = 0;
        next.cursor = 0;
        if composition_boundary || !was_empty {
            next.memory_epoch = memory.epoch();
        }
    } else {
        let scheme = shuangpin::scheme_by_index(opts.shuangpin_scheme);
        next.semicolon_active = !next.lattice_active
            && opts.shuangpin_mode
            && !next.mode.contains(ModeBits::ASCII)
            && scheme.uses_semicolon()
            && next.special == SpecialMode::None;
        if composition_boundary {
            next.memory_epoch = memory.epoch();
        }
    }

    // N11 硬保险：安全模式下彻底清空一切记忆增量
    if next.mode.contains(ModeBits::SECURE) {
        memory_deltas.clear();
    }

    // 重新计算当前候选并构建一维逻辑页 PresentationModel（§3.6）
    let all_cands = if next.mode.contains(ModeBits::SECURE) || next.buffer.is_empty() {
        Vec::new()
    } else {
        query_candidates(dict, memory, &next, &opts)
    };

    let total_pages = if all_cands.is_empty() {
        0usize
    } else {
        all_cands.len().div_ceil(page_size)
    };
    if total_pages == 0 {
        next.page_cursor = 0;
    } else {
        let max_page = (total_pages - 1).min(usize::from(u16::MAX)) as u16;
        if next.page_cursor > max_page {
            next.page_cursor = max_page;
        }
    }

    let page_start = usize::from(next.page_cursor) * page_size;
    let page_end = page_start.saturating_add(page_size).min(all_cands.len());
    let page_slice = if page_start < page_end {
        &all_cands[page_start..page_end]
    } else {
        &[]
    };

    next.page_len = page_slice.len().min(9) as u8;
    if bump_view_rev {
        next.view_rev = state.view_rev.saturating_add(1);
    }

    // Why: 数字键标签只绑定一维逻辑页槽位（§3.6），槽外候选严禁回绕编号。
    // F1：页上限固定 9，槽 0..8 标 "1.".."9."；无第 10 槽（`0` 键只吞不选）。
    let digit_slots = 0..usize::from(next.page_len);
    let items: Vec<CandidateItem> = page_slice
        .iter()
        .enumerate()
        .map(|(i, c)| CandidateItem {
            text: c.text.clone(),
            comment: c.comment.clone(),
            label: if digit_slots.contains(&i) {
                format!("{}.", i + 1)
            } else {
                String::new()
            },
            kind: c.kind,
        })
        .collect();

    let preedit = build_current_preedit(dict, memory, &next, &opts);

    if memory.wants_step_metadata() {
        let meta = build_step_metadata(
            dict,
            memory,
            &next,
            &opts,
            preedit.as_ref(),
            all_cands,
            total_pages,
        );
        memory.observe_step(&meta);
    }

    let view = PresentationModel {
        revision: next.view_rev,
        preedit,
        items,
        highlight: 0,
        grid: GridSpec {
            orientation: Orientation::Horizontal,
            expanded: false,
            page_size: page_size.min(usize::from(u8::MAX)) as u8,
            page_index: next.page_cursor,
            digit_slots,
        },
        badges: Badges {
            ascii: next.mode.contains(ModeBits::ASCII),
            traditional: next.mode.contains(ModeBits::TRADITIONAL),
            full_width: next.mode.contains(ModeBits::FULL_WIDTH),
            ascii_punct: next.mode.contains(ModeBits::ASCII_PUNCT),
        },
        inline_prediction: None,
    };

    let state_hash = edit_state_hash(&next);
    let provenance = Provenance {
        lexicon: dict.content_hash128(),
        memory: memory.content_hash128(),
        classify_graph: [0u8; 16],
        decode: core_decode_hash(),
        models: [0u8; 16],
        config: opts.config_hash128(),
    };

    StepOutput {
        host_tx,
        view,
        memory: memory_deltas,
        next_state: next,
        state_hash,
        epoch: epoch_bump,
        provenance,
        speculative: Vec::new(),
    }
}

/// 处理单个 `KeyIntent` 状态转移（含 K4 溢出语义）。
#[allow(clippy::too_many_arguments)]
fn handle_key_intent(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    opts: &DecodeOptions,
    intent: KeyIntent,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    let page_size = effective_page_size(opts);
    if state.lattice_active {
        // F6：语音候选态下退格/删除整条候选取代逐字删；字符键先退出语音态再按正常输入处理
        match intent {
            KeyIntent::Backspace | KeyIntent::BackspaceSyllable | KeyIntent::Delete => {
                let had_buf = !state.buffer.is_empty();
                clear_transient_buffer(state);
                if had_buf {
                    *host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: None,
                        preedit: Some(Preedit {
                            text: String::new(),
                            caret_grapheme: 0,
                        }),
                        caret_delta: 0,
                    });
                }
                return;
            }
            KeyIntent::Char(_) | KeyIntent::CommitChar(_) => {
                clear_transient_buffer(state);
            }
            _ => {}
        }
    }
    match intent {
        KeyIntent::Char(ch) => {
            handle_char_key(
                dict,
                memory,
                state,
                opts,
                ch,
                host_tx,
                memory_deltas,
                composition_boundary,
            );
        }
        KeyIntent::CommitChar(ch) => {
            handle_commit_char_key(
                dict,
                memory,
                state,
                opts,
                ch,
                host_tx,
                memory_deltas,
                composition_boundary,
            );
        }
        KeyIntent::PunctPair {
            open,
            close,
            caret_delta,
        } => {
            handle_punct_pair_key(
                dict,
                memory,
                state,
                opts,
                open,
                close,
                caret_delta,
                host_tx,
                memory_deltas,
                composition_boundary,
            );
        }
        KeyIntent::Backspace => {
            if state.in_compose && !state.compose_stack.is_empty() {
                pop_compose_segment(state);
                if state.compose_stack.is_empty() {
                    state.in_compose = false;
                    clear_compose_state(state);
                }
                state.cursor = state.buffer.len() as u8;
                state.page_cursor = 0;
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            } else if state.cursor > 0 && !state.buffer.is_empty() {
                let remove_idx = usize::from(state.cursor - 1);
                remove_buffer_char(state, remove_idx);
                state.cursor -= 1;
                state.in_compose = false;
                clear_compose_state(state);
                state.page_cursor = 0;
                if state.buffer.is_empty() {
                    *composition_boundary = true;
                }
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        // F4c 第二刀：Ctrl+Backspace 按拼音音节边界原子删除一个音节。
        // 逻辑对齐 runtime host.backspace_syllable：组词态/光标在首 → 普通退格；
        // 单音节且光标在末尾 → 清空缓冲；否则逐字符退到上一音节边界。
        KeyIntent::BackspaceSyllable => {
            if state.in_compose || state.cursor == 0 || state.buffer.is_empty() {
                handle_key_intent(
                    dict,
                    memory,
                    state,
                    opts,
                    KeyIntent::Backspace,
                    host_tx,
                    memory_deltas,
                    composition_boundary,
                );
            } else {
                let (_, bounds) =
                    compute_syllable_display_and_boundaries(dict, memory, state, opts);
                let cursor = usize::from(state.cursor);
                let buf_len = state.buffer.len();
                let target = bounds
                    .iter()
                    .map(|&b| usize::from(b))
                    .filter(|&b| b < cursor)
                    .max()
                    .unwrap_or(0);
                if target == 0 && cursor == buf_len {
                    clear_transient_buffer(state);
                    *composition_boundary = true;
                } else {
                    let steps = cursor.saturating_sub(target).max(1);
                    for _ in 0..steps {
                        if state.cursor == 0 || state.buffer.is_empty() {
                            break;
                        }
                        let remove_idx = usize::from(state.cursor - 1);
                        remove_buffer_char(state, remove_idx);
                        state.cursor -= 1;
                    }
                    state.in_compose = false;
                    clear_compose_state(state);
                    state.page_cursor = 0;
                    if state.buffer.is_empty() {
                        *composition_boundary = true;
                    }
                }
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::Delete => {
            let min_cur = compose_frozen_chars(state);
            let idx = usize::from(state.cursor);
            if idx >= min_cur && idx < state.buffer.len() {
                remove_buffer_char(state, idx);
                if state.in_compose {
                    while !state.compose_stack.is_empty()
                        && compose_frozen_chars(state) >= state.buffer.len()
                    {
                        pop_compose_segment(state);
                    }
                    if state.compose_stack.is_empty() {
                        state.in_compose = false;
                        clear_compose_state(state);
                    }
                    let new_min = compose_frozen_chars(state);
                    state.cursor =
                        usize::from(state.cursor).clamp(new_min, state.buffer.len()) as u8;
                }
                state.page_cursor = 0;
                if state.buffer.is_empty() {
                    *composition_boundary = true;
                }
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::MoveLeft => {
            let min_cur = compose_frozen_chars(state) as u8;
            state.cursor = state.cursor.saturating_sub(1).max(min_cur);
            if !state.buffer.is_empty() {
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::MoveRight => {
            let min_cur = compose_frozen_chars(state) as u8;
            let max_cur = state.buffer.len() as u8;
            state.cursor = state.cursor.saturating_add(1).clamp(min_cur, max_cur);
            if !state.buffer.is_empty() {
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::MoveHome => {
            state.cursor = compose_frozen_chars(state) as u8;
            if !state.buffer.is_empty() {
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::MoveEnd => {
            state.cursor = state.buffer.len() as u8;
            if !state.buffer.is_empty() {
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::MoveSyllableLeft => {
            let min_cur = compose_frozen_chars(state);
            let (_, bounds) = compute_syllable_display_and_boundaries(dict, memory, state, opts);
            let cur = usize::from(state.cursor);
            let target = bounds
                .iter()
                .map(|&b| usize::from(b))
                .filter(|&b| b >= min_cur && b < cur)
                .max()
                .unwrap_or(min_cur);
            state.cursor = target as u8;
            if !state.buffer.is_empty() {
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::MoveSyllableRight => {
            let min_cur = compose_frozen_chars(state);
            let (_, bounds) = compute_syllable_display_and_boundaries(dict, memory, state, opts);
            let cur = usize::from(state.cursor).max(min_cur);
            let len = state.buffer.len();
            let target = bounds
                .iter()
                .map(|&b| usize::from(b))
                .find(|&b| b > cur)
                .unwrap_or(len)
                .clamp(min_cur, len);
            state.cursor = target as u8;
            if !state.buffer.is_empty() {
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
            }
        }
        KeyIntent::PagePrev => {
            state.page_cursor = state.page_cursor.saturating_sub(1);
        }
        KeyIntent::PageNext => {
            state.page_cursor = state.page_cursor.saturating_add(1);
        }
        KeyIntent::CandidatePrev => {
            state.page_cursor = state.page_cursor.saturating_sub(1);
        }
        KeyIntent::CandidateNext => {
            state.page_cursor = state.page_cursor.saturating_add(1);
        }
        KeyIntent::SelectDigit(d) => {
            let page_slot = if d == 0 {
                9usize
            } else {
                usize::from(d.saturating_sub(1))
            };
            select_page_candidate(
                dict,
                memory,
                state,
                opts,
                page_slot,
                host_tx,
                memory_deltas,
                composition_boundary,
            );
        }
        KeyIntent::Confirm => {
            select_page_candidate(
                dict,
                memory,
                state,
                opts,
                0,
                host_tx,
                memory_deltas,
                composition_boundary,
            );
        }
        KeyIntent::SelectEdgeLeft | KeyIntent::SelectEdgeRight => {
            let cands = query_candidates(dict, memory, state, opts);
            let page_start = usize::from(state.page_cursor) * page_size;
            if let Some(first_cand) = cands.get(page_start) {
                let picked = if intent == KeyIntent::SelectEdgeLeft {
                    first_cand.text.chars().next()
                } else {
                    first_cand.text.chars().next_back()
                };
                if let Some(ch) = picked {
                    let mut committed = String::new();
                    if state.in_compose && !state.compose_stack.is_empty() {
                        let (frozen_prefix, _) = resolve_compose_prefix(dict, memory, state, opts);
                        committed.push_str(&frozen_prefix);
                    }
                    committed.push(ch);
                    clear_transient_buffer(state);
                    append_rolling_cjk(state, &committed);
                    update_punct_from_text(&mut state.punct, &committed);
                    *composition_boundary = true;
                    *host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: Some(committed),
                        preedit: Some(Preedit {
                            text: String::new(),
                            caret_grapheme: 0,
                        }),
                        caret_delta: 0,
                    });
                }
            }
        }
        KeyIntent::DeleteCandidate => {
            let cands = query_candidates(dict, memory, state, opts);
            let page_start = usize::from(state.page_cursor) * page_size;
            if let Some(cand) = cands.get(page_start) {
                // F4c 第二刀：对齐旧 CandidateMemoryOp(kMemOpDeleteCandidate) —— 仅删除
                // 用户词（has_user_word_readings），系统词 no-op。候选列表的立即刷新由
                // runtime host.step_event 消费 DeleteUserWord 后重建视图承担。
                if memory.has_user_word_readings(&cand.text) {
                    memory_deltas.push(MemoryDelta::DeleteUserWord {
                        word: cand.text.clone(),
                    });
                }
            }
        }
        KeyIntent::CommitRaw => {
            if state.in_compose && !state.compose_stack.is_empty() {
                let (frozen_prefix, _) = resolve_compose_prefix(dict, memory, state, opts);
                if !frozen_prefix.is_empty() {
                    clear_transient_buffer(state);
                    append_rolling_cjk(state, &frozen_prefix);
                    update_punct_from_text(&mut state.punct, &frozen_prefix);
                    *composition_boundary = true;
                    *host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: Some(frozen_prefix),
                        preedit: Some(Preedit {
                            text: String::new(),
                            caret_grapheme: 0,
                        }),
                        caret_delta: 0,
                    });
                    return;
                }
            }
            if !state.buffer.is_empty() {
                let raw: String = state.buffer.iter().collect();
                clear_transient_buffer(state);
                update_punct_from_text(&mut state.punct, &raw);
                *composition_boundary = true;
                *host_tx = Some(HostTransaction {
                    delete_before_caret: 0,
                    commit_text: Some(raw),
                    preedit: Some(Preedit {
                        text: String::new(),
                        caret_grapheme: 0,
                    }),
                    caret_delta: 0,
                });
            }
        }
        KeyIntent::Cancel | KeyIntent::VimEscape => {
            let had_buf = !state.buffer.is_empty();
            clear_transient_buffer(state);
            *composition_boundary = true;
            if had_buf {
                *host_tx = Some(HostTransaction {
                    delete_before_caret: 0,
                    commit_text: None,
                    preedit: Some(Preedit {
                        text: String::new(),
                        caret_grapheme: 0,
                    }),
                    caret_delta: 0,
                });
            }
        }
        KeyIntent::ToggleAscii => {
            let next_ascii = !state.mode.contains(ModeBits::ASCII);
            state.mode.set(ModeBits::ASCII, next_ascii);
            if next_ascii {
                state.rolling_cjk.clear();
            }
        }
        KeyIntent::ToggleTraditional => {
            let next_trad = !state.mode.contains(ModeBits::TRADITIONAL);
            state.mode.set(ModeBits::TRADITIONAL, next_trad);
        }
        KeyIntent::ToggleFullWidth => {
            let next_fw = !state.mode.contains(ModeBits::FULL_WIDTH);
            state.mode.set(ModeBits::FULL_WIDTH, next_fw);
        }
        KeyIntent::TogglePunct => {
            let next_ap = !state.mode.contains(ModeBits::ASCII_PUNCT);
            state.mode.set(ModeBits::ASCII_PUNCT, next_ap);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_char_key(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    opts: &DecodeOptions,
    ch: char,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    // 英文模式：直接上屏字符，不进入拼音缓冲
    if state.mode.contains(ModeBits::ASCII) {
        let s = ch.to_string();
        update_punct_from_text(&mut state.punct, &s);
        if is_sentence_end_punct(ch) {
            state.rolling_cjk.clear();
        }
        *composition_boundary = true;
        *host_tx = Some(HostTransaction {
            delete_before_caret: 0,
            commit_text: Some(s),
            preedit: None,
            caret_delta: 0,
        });
        return;
    }

    // 判断该字符是否进入编辑缓冲
    if should_insert_into_buffer(state, opts, ch) {
        let mut overflow_commit: Option<String> = None;

        // K4 确定性缓冲区溢出语义：buffer 满（128）时原子自动上屏已确定最前段并腾出空间
        if state.buffer.len() >= BUFFER_CAPACITY {
            let committed =
                overflow_commit_leading_segment(dict, memory, state, opts, memory_deltas);
            if !committed.is_empty() {
                overflow_commit = Some(committed);
            }
        }

        // 若新字母进入且原先处于组词态（非溢出留存），退出组词态重算
        if ch.is_ascii_alphabetic() && state.in_compose && overflow_commit.is_none() {
            state.in_compose = false;
            clear_compose_state(state);
        }

        let insert_pos = usize::from(state.cursor).min(state.buffer.len());
        insert_buffer_char(state, insert_pos, ch);
        state.cursor = (insert_pos + 1) as u8;
        state.page_cursor = 0;
        // B1/F5：缓冲末字符成为光标前事实——字母入缓冲即清 after_digit，
        // 防止透传数字（如 "1"）污染后续拼音的句号判定（1+ni+. 须输出 你。）。
        state.punct.after_digit = ch.is_ascii_digit();

        *host_tx = Some(HostTransaction {
            delete_before_caret: 0,
            commit_text: overflow_commit,
            preedit: build_current_preedit(dict, memory, state, opts),
            caret_delta: 0,
        });
        return;
    }

    // 非缓冲字符（如中文标点/数字）：
    // - 缓冲为空：直接上屏该字符并维护标点 Mealy 子状态；
    // - 缓冲非空：原子提交首位候选（无候选则原串）+ 该字符，清空缓冲。
    // F6：只有 classify 在该状态下可能产出的字符才作为语义标点提交；原始 `process_key`
    // 传入的不可插入字符（如 ASCII `,`、非 ASCII 字母 `ü`）保持旧口径忽略（不误清缓冲）。
    if !is_semantic_non_buffer_char(state.special, ch) {
        return;
    }
    let mut committed = String::new();
    let had_buf = !state.buffer.is_empty();
    if state.in_compose && !state.compose_stack.is_empty() {
        // 组词态按标点：提交已选前缀 + 本标点并结束组词，不消费候选（旧版 B-22 口径）。
        let (frozen_prefix, _) = resolve_compose_prefix(dict, memory, state, opts);
        committed.push_str(&frozen_prefix);
        clear_transient_buffer(state);
        if !frozen_prefix.is_empty() {
            append_rolling_cjk(state, &frozen_prefix);
        }
    } else if had_buf {
        let cands = query_candidates(dict, memory, state, opts);
        if let Some(first) = cands.first() {
            committed.push_str(&first.text);
            emit_commit_memory_deltas(dict, state, first, memory_deltas);
            append_rolling_cjk(state, &first.text);
        } else {
            let raw: String = state.buffer.iter().collect();
            committed.push_str(&raw);
        }
        clear_transient_buffer(state);
    }
    committed.push(ch);
    update_punct_from_text(&mut state.punct, &committed);
    if is_sentence_end_punct(ch) {
        state.rolling_cjk.clear();
    }
    *composition_boundary = true;
    *host_tx = Some(HostTransaction {
        delete_before_caret: 0,
        commit_text: Some(committed),
        preedit: if had_buf {
            Some(Preedit {
                text: String::new(),
                caret_grapheme: 0,
            })
        } else {
            None
        },
        caret_delta: 0,
    });
}

/// 中文模式 Shift / CapsLock 字母直出（V0.5.10 / B-20 口径）：
/// 先上屏当前待定文本（组词态取已选前缀；普通态取首位候选并学习；无候选则丢弃未完成拼音），
/// 再直接提交该字母字符，不进入拼音缓冲。
#[allow(clippy::too_many_arguments)]
fn handle_commit_char_key(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    opts: &DecodeOptions,
    ch: char,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    let had_input = !state.buffer.is_empty() || state.in_compose;
    let mut committed = String::new();
    if state.in_compose && !state.compose_stack.is_empty() {
        let (frozen_prefix, _) = resolve_compose_prefix(dict, memory, state, opts);
        committed.push_str(&frozen_prefix);
        if !frozen_prefix.is_empty() {
            append_rolling_cjk(state, &frozen_prefix);
        }
    } else if !state.buffer.is_empty() {
        let cands = query_candidates(dict, memory, state, opts);
        if let Some(first) = cands.first() {
            committed.push_str(&first.text);
            emit_commit_memory_deltas(dict, state, first, memory_deltas);
            append_rolling_cjk(state, &first.text);
        }
    }
    clear_transient_buffer(state);
    committed.push(ch);
    update_punct_from_text(&mut state.punct, &committed);
    if is_sentence_end_punct(ch) {
        state.rolling_cjk.clear();
    }
    *composition_boundary = true;
    *host_tx = Some(HostTransaction {
        delete_before_caret: 0,
        commit_text: Some(committed),
        preedit: if had_input {
            Some(Preedit {
                text: String::new(),
                caret_grapheme: 0,
            })
        } else {
            None
        },
        caret_delta: 0,
    });
}

/// 处理双字符配对标点（如 `（）`/`《》`/`“”`，`caret_delta = -1`）与双字符标点（`——`/`……`，`caret_delta = 0`）。
///
/// 语义严格对齐 `punct_fst.toml`：
/// - 若存在活跃拼音缓冲，先原子提交首位候选（无候选则原串）再拼接 `open`+`close`；
/// - 清空 `punct.after_digit = false`，且不翻转 `double_quote_open` / `single_quote_open`；
/// - 通过 `HostTransaction.caret_delta` 向宿主下发光标回退量。
#[allow(clippy::too_many_arguments)]
fn handle_punct_pair_key(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    opts: &DecodeOptions,
    open: char,
    close: char,
    caret_delta: i8,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    let mut committed = String::new();
    let had_buf = !state.buffer.is_empty();
    if state.in_compose && !state.compose_stack.is_empty() {
        // 组词态按配对符：提交已选前缀 + 配对符并结束组词，不消费候选（旧版 B-22 口径）。
        let (frozen_prefix, _) = resolve_compose_prefix(dict, memory, state, opts);
        committed.push_str(&frozen_prefix);
        clear_transient_buffer(state);
        if !frozen_prefix.is_empty() {
            append_rolling_cjk(state, &frozen_prefix);
        }
    } else if had_buf {
        let cands = query_candidates(dict, memory, state, opts);
        if let Some(first) = cands.first() {
            committed.push_str(&first.text);
            emit_commit_memory_deltas(dict, state, first, memory_deltas);
            append_rolling_cjk(state, &first.text);
        } else {
            let raw: String = state.buffer.iter().collect();
            committed.push_str(&raw);
        }
        clear_transient_buffer(state);
    }
    committed.push(open);
    committed.push(close);
    state.punct.after_digit = false;
    if is_sentence_end_punct(open) || is_sentence_end_punct(close) {
        state.rolling_cjk.clear();
    }
    *composition_boundary = true;
    *host_tx = Some(HostTransaction {
        delete_before_caret: 0,
        commit_text: Some(committed),
        preedit: if had_buf {
            Some(Preedit {
                text: String::new(),
                caret_grapheme: 0,
            })
        } else {
            None
        },
        caret_delta: i16::from(caret_delta),
    });
}

/// 判断字符 `ch` 在当前 `EditState` 与解码配置下是否应写入 `buffer`。
fn should_insert_into_buffer(state: &EditState, opts: &DecodeOptions, ch: char) -> bool {
    if ch == ';'
        && (state.semicolon_active
            || (opts.shuangpin_mode
                && !state.buffer.is_empty()
                && shuangpin::scheme_by_index(opts.shuangpin_scheme).uses_semicolon()
                && state.special == SpecialMode::None))
    {
        return true;
    }
    if ch == '\''
        && !opts.shuangpin_mode
        && !state.in_compose
        && state.special == SpecialMode::None
        && state.cursor > 0
        && state.buffer.get(usize::from(state.cursor - 1)).copied() != Some('\'')
    {
        return true;
    }
    if ch.is_ascii_alphabetic() {
        return true;
    }
    if is_calc_continuation(&state.buffer, ch) {
        return true;
    }
    if !opts.shuangpin_mode
        && state.buffer.len() == 1
        && state.buffer[0].eq_ignore_ascii_case(&'v')
        && ch.is_ascii_digit()
    {
        return true;
    }
    if is_number_continuation(&state.buffer, ch) {
        return true;
    }
    if is_unicode_continuation(&state.buffer, ch) {
        return true;
    }
    false
}

/// K4 确定性缓冲区溢出处理：
/// 1. 若处于组词态且 `compose_stack` 非空：自动上屏首段已冻结前缀；
/// 2. 否则：寻找首选候选覆盖的最长前缀（全串优先，其次向下探测最长有候选前缀，兜底首字符），
///    提交与手动在该前缀上执行 `Confirm` 逐字一致的首选文本；
/// 3. 从 `buffer` 移除已消费前缀并平移 `cursor`，为新键腾出空间。
fn overflow_commit_leading_segment(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    opts: &DecodeOptions,
    memory_deltas: &mut Vec<MemoryDelta>,
) -> String {
    if state.buffer.is_empty() {
        return String::new();
    }

    // 分支 A：组词栈已有确定的最前一段（优先用用户选中的原样文本）
    if state.in_compose && !state.compose_stack.is_empty() {
        let seg_len = usize::from(state.compose_stack[0]).clamp(1, state.buffer.len());
        let (committed, maybe_cand) = match compose_segment_text(state, 0) {
            Some(text) => (text, None),
            None => resolve_prefix_top1(dict, memory, state, opts, &state.buffer[..seg_len]),
        };
        if let Some(cand) = maybe_cand {
            emit_commit_memory_deltas(dict, state, &cand, memory_deltas);
        } else if !committed.is_empty() {
            let synthetic = synthetic_text_candidate(state, &committed);
            emit_commit_memory_deltas(dict, state, &synthetic, memory_deltas);
        }
        append_rolling_cjk(state, &committed);
        update_punct_from_text(&mut state.punct, &committed);

        shift_left_buffer(state, seg_len);
        state.cursor = state.cursor.saturating_sub(seg_len as u8);
        remove_compose_stack_head(state);
        if state.compose_stack.is_empty() {
            state.in_compose = false;
            clear_compose_state(state);
        }
        return committed;
    }

    // 分支 B：无已冻结组词段 → 取首选候选覆盖的最长前缀
    let (consumed_len, committed, maybe_cand) =
        select_longest_covered_prefix(dict, memory, state, opts);
    if let Some(cand) = maybe_cand {
        emit_commit_memory_deltas(dict, state, &cand, memory_deltas);
    }
    append_rolling_cjk(state, &committed);
    update_punct_from_text(&mut state.punct, &committed);

    shift_left_buffer(state, consumed_len);
    state.cursor = state.cursor.saturating_sub(consumed_len as u8);
    state.in_compose = false;
    clear_compose_state(state);
    committed
}

/// 判断候选是否为纯兜底原样英文串（无词库/整句命中，仅回显输入缓冲本身）。
fn is_raw_english_fallback(cand: &PipelineCandidate, slice: &[char]) -> bool {
    if cand.source != Source::English {
        return false;
    }
    let raw: String = slice.iter().collect();
    cand.text.eq_ignore_ascii_case(&raw)
}

/// 计算部分选段候选消费的缓冲字符数（与 `step_bridge.rs::leading_bytes_matching_segment` 同口径）。
fn consumed_chars_for_partial(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
    slice: &[char],
    cand: &PipelineCandidate,
) -> Option<usize> {
    let is_partial = cand.consumed_syllables > 0
        || (cand.reasons & (reason::PREFIX_WORD | reason::PREFIX_CHAR)) != 0;
    if !is_partial || state.mode.contains(ModeBits::ASCII) {
        return None;
    }
    let raw_lower: String = slice.iter().map(|c| c.to_ascii_lowercase()).collect();
    if opts.shuangpin_mode {
        let scheme = shuangpin::scheme_by_index(opts.shuangpin_scheme);
        let lat = scheme.decode_lattice(&raw_lower)?;
        let advance = if cand.consumed_syllables > 0 {
            usize::from(cand.consumed_syllables)
        } else {
            cand.raw_word.chars().count()
        };
        if advance == 0 || advance >= lat.slots.len() {
            return None;
        }
        let matched = advance * 2;
        return (matched >= 1 && matched < slice.len()).then_some(matched);
    }
    let now_secs = (state.last_ts_ms / 1000) as i64;
    let syls = crate::pipeline::split_compose_syllables_for(dict, memory, now_secs, &raw_lower)?;
    let advance = if cand.consumed_syllables > 0 {
        usize::from(cand.consumed_syllables)
    } else {
        cand.text.chars().count()
    };
    if advance == 0 || advance >= syls.len() {
        return None;
    }
    let seg_py: String = syls[..advance].concat();
    let mut matched = 0usize;
    let mut target_chars = seg_py.chars().peekable();
    for (idx, &ch) in slice.iter().enumerate() {
        if ch == '\'' {
            continue;
        }
        let Some(&expected) = target_chars.peek() else {
            break;
        };
        if ch.to_ascii_lowercase() != expected {
            break;
        }
        target_chars.next();
        matched = idx + 1;
        if target_chars.peek().is_none() {
            break;
        }
    }
    (matched >= 1 && matched < slice.len()).then_some(matched)
}

/// 查找 `state.buffer` 中被首选候选覆盖的最长前缀长度及其提交文本。
///
/// 保证与「在仅含 `&buffer[..consumed]` 的同上下文状态上手动执行 `Confirm`」逐字一致。
fn select_longest_covered_prefix(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
) -> (usize, String, Option<PipelineCandidate>) {
    let total_len = state.buffer.len();
    // 1. 若整串有首选非兜底候选，优先按其实际消费段提交
    let full_cands = query_candidates_for_slice(dict, memory, &state.buffer, state, opts);
    if let Some(top) = full_cands.into_iter().next() {
        if let Some(consumed) =
            consumed_chars_for_partial(dict, memory, state, opts, &state.buffer, &top)
        {
            return (consumed, top.text.clone(), Some(top));
        }
        if !is_raw_english_fallback(&top, &state.buffer) {
            return (total_len, top.text.clone(), Some(top));
        }
    }

    // 2. 向下探测最长有候选前缀（优先精确/短语/简拼直接命中，其次非兜底前缀命中）
    let max_scan = total_len.saturating_sub(1).min(OVERFLOW_PREFIX_MAX_SCAN);
    let mut best_fallback: Option<(usize, PipelineCandidate)> = None;
    for prefix_len in (1..=max_scan).rev() {
        let slice = &state.buffer[..prefix_len];
        let cands = query_candidates_for_slice(dict, memory, slice, state, opts);
        if let Some(top) = cands.into_iter().next() {
            if is_raw_english_fallback(&top, slice) {
                continue;
            }
            if has_direct_match_for_slice(dict, memory, slice, state) {
                return (prefix_len, top.text.clone(), Some(top));
            }
            if best_fallback.is_none() {
                best_fallback = Some((prefix_len, top));
            }
        }
    }
    if let Some((prefix_len, top)) = best_fallback {
        return (prefix_len, top.text.clone(), Some(top));
    }

    // 3. 无词库命中（如空词库或纯随机字符）：原子上屏首字符腾出 1 格空间
    let first = state.buffer[0].to_string();
    (1, first, None)
}

fn has_direct_match_for_slice(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    slice: &[char],
    state: &EditState,
) -> bool {
    if detect_special_mode(slice) != SpecialMode::None {
        return true;
    }
    let query = normalize_query_slice(slice);
    if query.is_empty() {
        return false;
    }
    if memory.lookup_phrase(&query).is_some() {
        return true;
    }
    let mut probe = Vec::new();
    dict.lookup_common_full(&query, &mut probe);
    if !probe.is_empty() {
        return true;
    }
    dict.lookup_full(&query, &mut probe);
    if !probe.is_empty() {
        return true;
    }
    dict.lookup_domain_full(&query, &mut probe);
    if !probe.is_empty() {
        return true;
    }
    if state.mode.contains(ModeBits::TRADITIONAL) {
        dict.lookup_trad(&query, &mut probe);
        if !probe.is_empty() {
            return true;
        }
    }
    false
}

fn resolve_prefix_top1(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
    slice: &[char],
) -> (String, Option<PipelineCandidate>) {
    let cands = query_candidates_for_slice(dict, memory, slice, state, opts);
    if let Some(top) = cands.into_iter().next() {
        (top.text.clone(), Some(top))
    } else {
        (slice.iter().collect(), None)
    }
}

#[allow(clippy::too_many_arguments)]
fn select_page_candidate(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    opts: &DecodeOptions,
    page_slot: usize,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    let cands = query_candidates(dict, memory, state, opts);
    let page_size = effective_page_size(opts);
    let page_start = usize::from(state.page_cursor) * page_size;
    let page_end = page_start.saturating_add(page_size).min(cands.len());
    // Why: 数字键只能选中一维逻辑页槽位内的候选，槽外一律不响应（§3.6 digit_slots）。
    // F1：页上限 9，`SelectDigit(0)` 映射槽 9 恒越界 → 此处直接 return（吞键无操作）。
    let digit_slots = 0..page_end.saturating_sub(page_start).min(9);
    if !digit_slots.contains(&page_slot) {
        return;
    }
    let abs_idx = page_start.saturating_add(page_slot);
    if let Some(cand) = cands.get(abs_idx) {
        apply_candidate_selection(
            dict,
            memory,
            state,
            opts,
            cand,
            host_tx,
            memory_deltas,
            composition_boundary,
        );
    }
}

/// 统计 `slice` 前部匹配目标音节序列 `syls` 所消费的字符数（忽略隔音符 `'`）。
fn chars_matching_syllables(slice: &[char], syls: &[String]) -> usize {
    let seg_py: String = syls.concat();
    let mut matched = 0usize;
    let mut target_chars = seg_py.chars().peekable();
    for (idx, &ch) in slice.iter().enumerate() {
        if ch == '\'' {
            continue;
        }
        let Some(&expected) = target_chars.peek() else {
            break;
        };
        if ch.to_ascii_lowercase() != expected {
            break;
        }
        target_chars.next();
        matched = idx + 1;
        if target_chars.peek().is_none() {
            break;
        }
    }
    matched
}

/// 计算当前增量组词态的已冻结缓冲字符总数。
fn compose_frozen_chars(state: &EditState) -> usize {
    if !state.in_compose {
        return 0;
    }
    state
        .compose_stack
        .iter()
        .map(|&n| usize::from(n))
        .sum::<usize>()
        .min(state.buffer.len())
}

/// 解析已冻结组词各段对应的展示文本与最近一段文本（供预编辑串与 `prev_override` 使用）。
fn resolve_compose_prefix(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
) -> (String, Option<String>) {
    if !state.in_compose || state.compose_stack.is_empty() {
        return (String::new(), None);
    }
    if state.compose_text_lens.len() == state.compose_stack.len() && !state.compose_text.is_empty()
    {
        let prefix = state.compose_text.as_str().to_string();
        let last = compose_segment_text(state, state.compose_text_lens.len() - 1);
        return (prefix, last);
    }
    // 兼容未保存文本的状态（手工构造/旧路径）：按缓冲切片重解析 top1。
    let mut non_compose = state.clone();
    non_compose.in_compose = false;
    non_compose.compose_stack.clear();

    let mut pos = 0usize;
    let mut prefix = String::new();
    let mut last_seg: Option<String> = None;
    for &seg_len_u8 in &state.compose_stack {
        let seg_len = usize::from(seg_len_u8);
        if seg_len == 0 || pos >= state.buffer.len() {
            break;
        }
        let end = (pos + seg_len).min(state.buffer.len());
        let (text, _) =
            resolve_prefix_top1(dict, memory, &non_compose, opts, &state.buffer[pos..end]);
        prefix.push_str(&text);
        last_seg = Some(text);
        pos = end;
    }
    (prefix, last_seg)
}

/// 推导增量组词态剩余未冻结缓冲对应的音节序列（与 `Engine::compose_syllables[compose_idx..]` 同口径）。
fn compose_remaining_syllables(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
    frozen_chars: usize,
) -> Vec<String> {
    let active_slice = &state.buffer[frozen_chars..];
    if active_slice.is_empty() {
        return Vec::new();
    }
    if opts.shuangpin_mode {
        let rem_lower: String = active_slice
            .iter()
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let scheme = shuangpin::scheme_by_index(opts.shuangpin_scheme);
        if let Some(lat) = scheme.decode_lattice(&rem_lower) {
            let mut syls = lat.primary_syllables();
            if let Some(tail) = lat.tail_initial {
                syls.push(tail);
            }
            if !syls.is_empty() {
                return syls;
            }
        }
        return vec![rem_lower];
    }
    let now_secs = (state.last_ts_ms / 1000) as i64;
    let full_lower: String = state
        .buffer
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if let Some(full_syls) = split_compose_syllables_for(dict, memory, now_secs, &full_lower) {
        let mut consumed_syls = 0usize;
        let mut matched_chars = 0usize;
        let mut buf_idx = 0usize;
        for syl in &full_syls {
            let mut ok = true;
            for expected in syl.chars() {
                while buf_idx < state.buffer.len() && state.buffer[buf_idx] == '\'' {
                    buf_idx += 1;
                }
                if buf_idx < state.buffer.len()
                    && state.buffer[buf_idx].to_ascii_lowercase() == expected
                {
                    buf_idx += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            consumed_syls += 1;
            matched_chars = buf_idx;
            if matched_chars >= frozen_chars {
                break;
            }
        }
        if matched_chars == frozen_chars && consumed_syls < full_syls.len() {
            return full_syls[consumed_syls..].to_vec();
        }
    }
    let rem_lower: String = active_slice
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let lenient = split_syllables_lenient_str(&rem_lower);
    if !lenient.is_empty() {
        lenient
    } else {
        vec![rem_lower]
    }
}

fn format_shuangpin_preedit(buf: &[char], opts: &DecodeOptions) -> String {
    let raw: String = buf.iter().collect();
    let lower = raw.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let pairs_len = chars.len() / 2 * 2;
    if pairs_len == 0 {
        return raw;
    }
    let head: String = chars[..pairs_len].iter().collect();
    let tail: String = chars[pairs_len..].iter().collect();
    let scheme = shuangpin::scheme_by_index(opts.shuangpin_scheme);
    let mut out = String::new();
    match scheme.decode_lattice(&head) {
        Some(lat) => out.push_str(&lat.primary_joined()),
        None => out.push_str(&head),
    }
    if tail.len() == 1 {
        if let Some(ch) = tail.chars().next() {
            out.push_str(&shuangpin::initial_key_to_prefix(ch));
        }
    } else {
        out.push_str(&tail);
    }
    out
}

fn build_current_preedit(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
) -> Option<Preedit> {
    if state.buffer.is_empty() || state.lattice_active {
        return None;
    }
    if state.in_compose {
        let frozen_chars = compose_frozen_chars(state);
        let (frozen_prefix, _) = resolve_compose_prefix(dict, memory, state, opts);
        let remaining: String = if opts.shuangpin_mode && opts.shuangpin_full_preedit {
            format_shuangpin_preedit(&state.buffer[frozen_chars..], opts)
        } else {
            state.buffer[frozen_chars..].iter().collect()
        };
        let text = format!("{frozen_prefix}{remaining}");
        let caret = text.chars().count().min(usize::from(u16::MAX)) as u16;
        Some(Preedit {
            text,
            caret_grapheme: caret,
        })
    } else if opts.shuangpin_mode
        && opts.shuangpin_full_preedit
        && state.special == SpecialMode::None
    {
        let text = format_shuangpin_preedit(&state.buffer, opts);
        let caret = if usize::from(state.cursor) >= state.buffer.len() {
            text.chars().count().min(usize::from(u16::MAX)) as u16
        } else {
            u16::from(state.cursor)
        };
        Some(Preedit {
            text,
            caret_grapheme: caret,
        })
    } else {
        Some(Preedit {
            text: state.buffer.iter().collect(),
            caret_grapheme: u16::from(state.cursor),
        })
    }
}

fn current_preedit_tx(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
) -> HostTransaction {
    HostTransaction {
        delete_before_caret: 0,
        commit_text: None,
        preedit: build_current_preedit(dict, memory, state, opts),
        caret_delta: 0,
    }
}

/// 统一候选选中处理：支持普通全串提交、原生部分选段切入增量组词态（`in_compose`）、
/// 增量组词多段冻结推进与末段整词上屏（与 `Engine::select_candidate` 同口径）。
#[allow(clippy::too_many_arguments)]
fn apply_candidate_selection(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    opts: &DecodeOptions,
    cand: &PipelineCandidate,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    // 1. 已处于增量组词态（含翻页 3 次进入的单字优先组词空栈态）：中间段推进 compose_stack，末段合并整词一次性上屏
    if state.in_compose {
        let frozen_chars = compose_frozen_chars(state);
        let active_slice = &state.buffer[frozen_chars..];
        let rem_syls = compose_remaining_syllables(dict, memory, state, opts, frozen_chars);
        let rem_len = rem_syls.len().max(1);
        let advance = if cand.consumed_syllables > 0 {
            usize::from(cand.consumed_syllables).min(rem_len)
        } else {
            cand.raw_word.chars().count().clamp(1, rem_len)
        };
        if advance < rem_len && state.compose_stack.len() < COMPOSE_STACK_CAPACITY {
            let seg_chars = if opts.shuangpin_mode {
                (advance * 2).min(active_slice.len())
            } else {
                chars_matching_syllables(active_slice, &rem_syls[..advance])
            };
            if seg_chars >= 1
                && seg_chars < active_slice.len()
                && push_compose_segment(state, seg_chars as u8, &cand.text)
            {
                state.cursor = state.buffer.len() as u8;
                state.page_cursor = 0;
                *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
                return;
            }
        }
        let (frozen_prefix, _) = resolve_compose_prefix(dict, memory, state, opts);
        let full_text = format!("{frozen_prefix}{}", cand.text);
        let full_cand = PipelineCandidate {
            text: full_text.clone(),
            raw_word: full_text,
            comment: None,
            kind: CandidateKind::Normal,
            source: Source::Dictionary,
            tier: diag_tier::EXACT,
            match_level: None,
            form: Form::Text.rank(),
            score: None,
            learnable: !state.mode.contains(ModeBits::ASCII),
            consumed_syllables: 0,
            reasons: 0,
            score_trace: crate::pipeline::record::ScoreTrace::default(),
        };
        commit_decoded_candidate(dict, state, &full_cand, host_tx, memory_deltas);
        *composition_boundary = true;
        return;
    }

    // 2. 非组词态：检测部分选段（PREFIX_WORD / PREFIX_CHAR / consumed_syllables > 0）进入增量组词态
    let is_prefix_word = (cand.reasons & reason::PREFIX_WORD) != 0;
    let is_partial = cand.consumed_syllables > 0 || is_prefix_word;
    if is_partial && !state.mode.contains(ModeBits::ASCII) {
        let raw_lower: String = state
            .buffer
            .iter()
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if opts.shuangpin_mode {
            let scheme = shuangpin::scheme_by_index(opts.shuangpin_scheme);
            if let Some(lat) = scheme.decode_lattice(&raw_lower) {
                let advance = if cand.consumed_syllables > 0 {
                    usize::from(cand.consumed_syllables)
                } else {
                    cand.raw_word.chars().count()
                };
                if advance >= 1 && advance < lat.slots.len() {
                    let seg_chars = advance * 2;
                    if seg_chars >= 1 && seg_chars < state.buffer.len() {
                        state.in_compose = true;
                        clear_compose_state(state);
                        if push_compose_segment(state, seg_chars as u8, &cand.text) {
                            state.cursor = state.buffer.len() as u8;
                            state.page_cursor = 0;
                            *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
                            return;
                        }
                        state.in_compose = false;
                        clear_compose_state(state);
                    }
                }
            }
        } else {
            let now_secs = (state.last_ts_ms / 1000) as i64;
            if let Some(syls) = split_compose_syllables_for(dict, memory, now_secs, &raw_lower) {
                let advance = if cand.consumed_syllables > 0 {
                    usize::from(cand.consumed_syllables)
                } else {
                    cand.raw_word.chars().count()
                };
                let is_dup_redup = syls.len() == 3 && syls[0] == syls[1] && syls[1] == syls[2];
                if advance >= 1 && advance < syls.len() && !(is_prefix_word && is_dup_redup) {
                    let seg_chars = chars_matching_syllables(&state.buffer, &syls[..advance]);
                    if seg_chars >= 1 && seg_chars < state.buffer.len() {
                        state.in_compose = true;
                        clear_compose_state(state);
                        if push_compose_segment(state, seg_chars as u8, &cand.text) {
                            state.cursor = state.buffer.len() as u8;
                            state.page_cursor = 0;
                            *host_tx = Some(current_preedit_tx(dict, memory, state, opts));
                            return;
                        }
                        state.in_compose = false;
                        clear_compose_state(state);
                    }
                }
            }
        }
    }

    // 3. 普通整串提交
    commit_decoded_candidate(dict, state, cand, host_tx, memory_deltas);
    *composition_boundary = true;
}

fn commit_decoded_candidate(
    dict: &dyn LexiconSnapshot,
    state: &mut EditState,
    cand: &PipelineCandidate,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
) {
    emit_commit_memory_deltas(dict, state, cand, memory_deltas);
    append_rolling_cjk(state, &cand.text);
    update_punct_from_text(&mut state.punct, &cand.text);
    clear_transient_buffer(state);
    *host_tx = Some(HostTransaction {
        delete_before_caret: 0,
        commit_text: Some(cand.text.clone()),
        preedit: Some(Preedit {
            text: String::new(),
            caret_grapheme: 0,
        }),
        caret_delta: 0,
    });
}

fn emit_commit_memory_deltas(
    dict: &dyn LexiconSnapshot,
    state: &EditState,
    cand: &PipelineCandidate,
    memory_deltas: &mut Vec<MemoryDelta>,
) {
    if state.mode.contains(ModeBits::SECURE) || state.mode.contains(ModeBits::ASCII) {
        return;
    }
    if cand.learnable && !cand.text.is_empty() {
        memory_deltas.push(MemoryDelta::LearnWord {
            word: cand.text.clone(),
            weight: 1,
        });
    }
    if let Some(dom_id) = dict.word_domain(&cand.text)
        && let Ok(domain) = u8::try_from(dom_id)
    {
        memory_deltas.push(MemoryDelta::RecordDomainHit {
            domain,
            word: cand.text.clone(),
        });
    }
    if !state.rolling_cjk.is_empty() && cand.learnable && !cand.text.is_empty() {
        let prev = trailing_cjk_context_word(&state.rolling_cjk);
        if !prev.is_empty() && prev != cand.text {
            memory_deltas.push(MemoryDelta::LearnContextPair {
                prev,
                next: cand.text.clone(),
            });
        }
    }
}

/// 纯 `#![no_std]` 候选查询与整数全序排序（N5：`RankKey`，零 `HashMap`，零浮点）。
fn query_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
) -> Vec<PipelineCandidate> {
    if state.buffer.is_empty() || state.mode.contains(ModeBits::SECURE) {
        return Vec::new();
    }
    if state.lattice_active {
        // F6：语音候选统一来自 query_candidates → view.items（Source::Voice 单条）
        let text: String = state.buffer.iter().collect();
        return vec![PipelineCandidate {
            raw_word: text.clone(),
            text,
            comment: None,
            kind: CandidateKind::Normal,
            source: Source::Voice,
            tier: meta_tier_for_source(Source::Voice),
            match_level: None,
            form: Form::Text.rank(),
            score: None,
            learnable: true,
            consumed_syllables: 0,
            reasons: 0,
            score_trace: crate::pipeline::record::ScoreTrace::default(),
        }];
    }
    let frozen_chars = compose_frozen_chars(state);
    let active_slice = &state.buffer[frozen_chars..];
    if active_slice.is_empty() {
        return Vec::new();
    }
    if state.in_compose {
        let rem_syls = compose_remaining_syllables(dict, memory, state, opts, frozen_chars);
        let (_, last_frozen) = if frozen_chars > 0 {
            resolve_compose_prefix(dict, memory, state, opts)
        } else {
            (String::new(), None)
        };
        let cfg = DecodeConfig::from_options(opts);
        let rem_joined: Vec<char> = if opts.shuangpin_mode {
            if rem_syls.iter().all(|s| crate::pinyin::is_valid_syllable(s)) {
                rem_syls.join("'").chars().collect()
            } else {
                rem_syls.concat().chars().collect()
            }
        } else {
            active_slice.to_vec()
        };
        // 组词语义 = 逐字推进：每轮候选首位固定当前音节单字（对齐旧引擎
        // BUG-2026-11-16-02 修复口径）。冻结一段后不能退回整词优先，否则按 1
        // 会误选整词提前结束组词，后续数字透传进正文（「附带序号」）。
        let char_first = true;
        // Why: filter.rs 的单字提权条件是 `char_first && chars_empty`，组词每轮（含
        // 已有冻结段之后）都要生效，故 compose_chars_empty 随 char_first 同传 true。
        // 随之 recall_post 在组词态跳过整句召回——属有意行为（组词 = 逐字推进）。
        return decode_pinyin_candidates_with_compose(
            dict,
            memory,
            state,
            &rem_joined,
            Some(&rem_syls),
            last_frozen.as_deref(),
            char_first,
            char_first,
            &cfg,
        );
    }
    query_candidates_for_slice(dict, memory, active_slice, state, opts)
}

fn query_candidates_for_slice(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    slice: &[char],
    state: &EditState,
    opts: &DecodeOptions,
) -> Vec<PipelineCandidate> {
    if slice.is_empty() {
        return Vec::new();
    }

    // 1. 特殊输入模式（纯 `#![no_std]` 定点/查表求值，优先于双拼/全拼）
    match detect_special_mode(slice) {
        SpecialMode::Unicode => return unicode_candidates(slice),
        SpecialMode::NumberUpper => return number_upper_candidates(slice),
        SpecialMode::Calculator => return calculator_candidates(slice),
        SpecialMode::None => {}
    }

    let cfg = DecodeConfig::from_options(opts);

    // 2. 双拼模式（v/u 在双拼中是声母，不走符号/拆字模式）
    if opts.shuangpin_mode {
        return decode_shuangpin_via_channel(
            dict,
            memory,
            state,
            slice,
            opts.shuangpin_scheme,
            &cfg,
        );
    }

    // 3. v 符号模式（单 v = 热门符号直选；v+分类码 = 分类符号查询）
    if slice[0].eq_ignore_ascii_case(&'v') {
        if slice.len() == 1 {
            let mut out = Vec::new();
            out.push(PipelineCandidate {
                text: "v".to_string(),
                raw_word: "v".to_string(),
                comment: None,
                kind: CandidateKind::Symbol,
                source: Source::Mode,
                tier: meta_tier_for_source(Source::Mode),
                match_level: None,
                form: Form::Text.rank(),
                score: None,
                learnable: false,
                consumed_syllables: 0,
                reasons: 0,
                score_trace: crate::pipeline::record::ScoreTrace::default(),
            });
            for s in symbol::hot_symbols() {
                out.push(PipelineCandidate {
                    text: s.to_string(),
                    raw_word: s.to_string(),
                    comment: None,
                    kind: CandidateKind::Symbol,
                    source: Source::Mode,
                    tier: meta_tier_for_source(Source::Mode),
                    match_level: None,
                    form: Form::Text.rank(),
                    score: None,
                    learnable: false,
                    consumed_syllables: 0,
                    reasons: 0,
                    score_trace: crate::pipeline::record::ScoreTrace::default(),
                });
            }
            return out;
        }
        let category: String = slice[1..].iter().map(|c| c.to_ascii_lowercase()).collect();
        return symbol::query(&category)
            .into_iter()
            .map(|s| PipelineCandidate {
                text: s.to_string(),
                raw_word: s.to_string(),
                comment: None,
                kind: CandidateKind::Symbol,
                source: Source::Mode,
                tier: meta_tier_for_source(Source::Mode),
                match_level: None,
                form: Form::Text.rank(),
                score: None,
                learnable: false,
                consumed_syllables: 0,
                reasons: 0,
                score_trace: crate::pipeline::record::ScoreTrace::default(),
            })
            .collect();
    }

    // 4. u 拆字反查模式（小写 u + 部件拼音，非双拼）
    if slice[0] == 'u' && slice.len() > 1 && slice[1..].iter().all(|c| c.is_ascii_alphabetic()) {
        let parts: String = slice[1..].iter().map(|c| c.to_ascii_lowercase()).collect();
        let mut words = Vec::new();
        dict.lookup_radical(&parts, &mut words);
        return words
            .into_iter()
            .map(|w| PipelineCandidate {
                raw_word: w.clone(),
                text: w,
                comment: None,
                kind: CandidateKind::Normal,
                source: Source::Mode,
                tier: meta_tier_for_source(Source::Mode),
                match_level: None,
                form: Form::Text.rank(),
                score: None,
                learnable: false,
                consumed_syllables: 0,
                reasons: 0,
                score_trace: crate::pipeline::record::ScoreTrace::default(),
            })
            .collect();
    }

    // 5. 生产对齐的纯 `#![no_std]` 全链路召回 + 整句解码 + ranking v2 + 首屏保护
    decode_pinyin_candidates(dict, memory, state, slice, &cfg)
}

/// 计算单步只读遥测元数据（仅当 `memory.wants_step_metadata()` 时构造）。
fn build_step_metadata(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
    preedit: Option<&Preedit>,
    all_cands: Vec<PipelineCandidate>,
    total_pages: usize,
) -> StepMetadata {
    let pinyin: String = if state.lattice_active {
        String::new()
    } else {
        state.buffer.iter().collect()
    };
    let preedit_str = preedit.map(|p| p.text.clone()).unwrap_or_default();

    let (compose_prefix, compose_remaining) = if state.in_compose {
        let frozen_chars = compose_frozen_chars(state);
        let (prefix, _) = if frozen_chars > 0 {
            resolve_compose_prefix(dict, memory, state, opts)
        } else {
            (String::new(), None)
        };
        let rem: String = if opts.shuangpin_mode && opts.shuangpin_full_preedit {
            format_shuangpin_preedit(&state.buffer[frozen_chars..], opts)
        } else {
            state.buffer[frozen_chars..].iter().collect()
        };
        (prefix, rem)
    } else {
        (String::new(), String::new())
    };

    let (syllable_display, syllable_boundaries) = if state.lattice_active {
        (String::new(), Vec::new())
    } else {
        compute_syllable_display_and_boundaries(dict, memory, state, opts)
    };

    let input_mode = if state.lattice_active {
        0
    } else {
        match state.special {
            SpecialMode::Calculator => 1,
            SpecialMode::NumberUpper => 2,
            SpecialMode::Unicode => 3,
            SpecialMode::None => {
                if !opts.shuangpin_mode && state.buffer.len() > 1 {
                    if state.buffer[0].eq_ignore_ascii_case(&'v') {
                        4
                    } else if state.buffer[0] == 'u'
                        && state.buffer[1..].iter().all(|c| c.is_ascii_alphabetic())
                    {
                        5
                    } else {
                        0
                    }
                } else {
                    0
                }
            }
        }
    };
    let symbol_prefix = !state.lattice_active
        && !opts.shuangpin_mode
        && state.buffer.len() == 1
        && state.buffer[0].eq_ignore_ascii_case(&'v');

    let total_candidates = all_cands.len();
    let all_candidates: Vec<CandidateDiag> = all_cands
        .into_iter()
        .map(|c| CandidateDiag {
            text: c.text,
            raw_word: c.raw_word,
            comment: c.comment,
            source_name: c.source.as_str(),
            tier: c.tier,
            match_level: c.match_level,
            form: c.form,
            reasons: c.reasons,
            score: c.score,
            consumed_syllables: c.consumed_syllables,
            score_trace: c.score_trace.scored.then_some(c.score_trace),
        })
        .collect();

    let learn_pinyins = if opts.shuangpin_mode && !state.lattice_active && !state.buffer.is_empty()
    {
        shuangpin_learn_pinyins(&state.buffer, opts)
    } else {
        Vec::new()
    };

    StepMetadata {
        pinyin,
        preedit: preedit_str,
        syllable_display,
        syllable_boundaries,
        compose_prefix,
        compose_remaining,
        total_candidates,
        total_pages,
        input_mode,
        symbol_prefix,
        learn_pinyins,
        all_candidates,
    }
}

fn shuangpin_learn_pinyins(buf: &[char], opts: &DecodeOptions) -> Vec<String> {
    let lower: String = buf
        .iter()
        .filter(|c| c.is_ascii())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if lower.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = lower.chars().collect();
    let pairs_len = chars.len() / 2 * 2;
    let tail_prefix =
        (chars.len() > pairs_len).then(|| shuangpin::initial_key_to_prefix(chars[pairs_len]));
    if pairs_len == 0 {
        return tail_prefix.into_iter().collect();
    }
    let head: String = chars[..pairs_len].iter().collect();
    let scheme = shuangpin::scheme_by_index(opts.shuangpin_scheme);
    let Some(lat) = scheme.decode_lattice(&head) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (joined, _, _) in lat.expand_paths(8) {
        let mut py = joined;
        if let Some(ref tp) = tail_prefix {
            py.push_str(tp);
        }
        if !out.iter().any(|existing| existing == &py) {
            out.push(py);
        }
    }
    out
}

fn compute_syllable_display_and_boundaries(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    opts: &DecodeOptions,
) -> (String, Vec<u8>) {
    if state.buffer.is_empty() {
        return (String::new(), Vec::new());
    }
    if state.in_compose {
        let frozen_chars = compose_frozen_chars(state);
        let rem = compose_remaining_syllables(dict, memory, state, opts, frozen_chars);
        let mut bounds = vec![0u8];
        if !state.buffer.is_empty() {
            bounds.push(state.buffer.len() as u8);
        }
        return (rem.join("'"), bounds);
    }
    if opts.shuangpin_mode && opts.shuangpin_full_preedit && state.special == SpecialMode::None {
        let full = format_shuangpin_preedit(&state.buffer, opts);
        let mut parts: Vec<&str> = Vec::new();
        let mut rest: &str = &full;
        while !rest.is_empty() {
            match split_first_syllable(rest) {
                Some((syl, next)) => {
                    parts.push(syl);
                    rest = next;
                }
                None => {
                    parts.push(rest);
                    break;
                }
            }
        }
        let mut bounds = vec![0u8];
        let mut pos = 2usize;
        while pos < state.buffer.len() {
            bounds.push(pos as u8);
            pos += 2;
        }
        bounds.push(state.buffer.len() as u8);
        return (parts.join("'"), bounds);
    }

    let raw: String = state.buffer.iter().collect();
    let lower = raw.to_lowercase();
    let syls = split_syllables_lenient_str(&lower);
    let mut display = syls.join("'");
    if lower.ends_with('\'') && !display.is_empty() {
        display.push('\'');
    }

    let mut bounds = vec![0u8];
    let mut buf_pos = 0usize;
    for syl in &syls {
        for expected in syl.chars() {
            while buf_pos < state.buffer.len() && state.buffer[buf_pos] == '\'' {
                buf_pos += 1;
            }
            if buf_pos < state.buffer.len()
                && state.buffer[buf_pos].to_ascii_lowercase() == expected
            {
                buf_pos += 1;
            }
        }
        while buf_pos < state.buffer.len() && state.buffer[buf_pos] == '\'' {
            buf_pos += 1;
        }
        let b = buf_pos as u8;
        if bounds.last().copied() != Some(b) {
            bounds.push(b);
        }
    }
    let end_u8 = state.buffer.len() as u8;
    if bounds.last().copied() != Some(end_u8) {
        bounds.push(end_u8);
    }
    (display, bounds)
}

/// 识别特殊输入模式（与 `Engine::is_calc_mode`/`is_number_mode`/`is_unicode_mode` 同口径）。
pub(crate) fn detect_special_mode(buf: &[char]) -> SpecialMode {
    if buf.len() <= 1 {
        return SpecialMode::None;
    }
    if buf[0] == 'R' && buf[1..].iter().all(|c| c.is_ascii_digit() || *c == '.') {
        return SpecialMode::NumberUpper;
    }
    if buf[0] == 'U' && buf[1..].iter().all(|c| c.is_ascii_hexdigit()) {
        return SpecialMode::Unicode;
    }
    if buf[0] == 'c'
        && buf[1..].iter().any(|c| {
            c.is_ascii_digit() || matches!(*c, '+' | '-' | '*' | '/' | '(' | ')' | '%' | '^' | '.')
        })
    {
        return SpecialMode::Calculator;
    }
    SpecialMode::None
}

fn is_calc_continuation(buf: &[char], ch: char) -> bool {
    matches!(buf.first().copied(), Some('c' | '='))
        && (ch.is_ascii_digit()
            || matches!(ch, '+' | '-' | '*' | '/' | '(' | ')' | '%' | '^' | '.'))
}

fn is_number_continuation(buf: &[char], ch: char) -> bool {
    buf.first().copied() == Some('R')
        && (ch.is_ascii_digit() || ch == '.')
        && buf[1..].iter().all(|c| c.is_ascii_digit() || *c == '.')
}

fn is_unicode_continuation(buf: &[char], ch: char) -> bool {
    buf.first().copied() == Some('U')
        && ch.is_ascii_hexdigit()
        && buf[1..].iter().all(|c| c.is_ascii_hexdigit())
}

/// F6：判断非缓冲字符 `ch` 是否为当前状态下 classify 可产出的语义标点/字符。
///
/// - 非 ASCII：仅标点类符号（`!is_alphanumeric()`；汉字与 `ü` 等字母保持旧口径忽略）；
/// - ASCII：特殊模式（计算器/大写/Unicode）下放行全部；
///   否则仅放行 classify 中文标点/符号规则可能产出的 ASCII 符号（不含 `,`/`;`——
///   中文逗号由 `，` 表达，分号由 `semicolon_active` 或 `；` 表达）。
fn is_semantic_non_buffer_char(special: SpecialMode, ch: char) -> bool {
    if !ch.is_ascii() {
        return !ch.is_alphanumeric();
    }
    if special != SpecialMode::None {
        return true;
    }
    matches!(
        ch,
        '0'..='9'
            | '.'
            | '/'
            | '-'
            | '+'
            | '='
            | '*'
            | '('
            | ')'
            | '^'
            | '%'
            | '@'
            | '#'
            | '&'
            | '!'
            | '\''
            | '|'
            | '~'
    )
}

fn normalize_query_slice(slice: &[char]) -> String {
    let mut out = String::with_capacity(slice.len());
    for &ch in slice {
        if ch == '\'' {
            continue;
        }
        if ch.is_ascii_alphabetic() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn unicode_candidates(slice: &[char]) -> Vec<PipelineCandidate> {
    let hex: String = slice[1..].iter().collect();
    let Ok(cp) = u32::from_str_radix(&hex, 16) else {
        return Vec::new();
    };
    let Some(ch) = char::from_u32(cp) else {
        return Vec::new();
    };
    let text = ch.to_string();
    vec![PipelineCandidate {
        raw_word: text.clone(),
        text,
        comment: Some(format!("U+{cp:04X}")),
        kind: CandidateKind::Symbol,
        source: Source::Mode,
        tier: meta_tier_for_source(Source::Mode),
        match_level: None,
        form: Form::Text.rank(),
        score: None,
        learnable: false,
        consumed_syllables: 0,
        reasons: 0,
        score_trace: crate::pipeline::record::ScoreTrace::default(),
    }]
}

const CN_UPPER_DIGITS: [&str; 10] = ["零", "壹", "贰", "叁", "肆", "伍", "陆", "柒", "捌", "玖"];

fn section_to_cn_upper(mut num: u64) -> String {
    if num == 0 {
        return "零".to_string();
    }
    let q = num / 1000;
    num %= 1000;
    let b = num / 100;
    num %= 100;
    let s = num / 10;
    let g = num % 10;

    let mut out = String::new();
    if q > 0 {
        out.push_str(CN_UPPER_DIGITS[q as usize]);
        out.push('仟');
    }
    if b > 0 {
        out.push_str(CN_UPPER_DIGITS[b as usize]);
        out.push('佰');
    } else if q > 0 && (s > 0 || g > 0) {
        out.push('零');
    }
    if s > 0 {
        out.push_str(CN_UPPER_DIGITS[s as usize]);
        out.push('拾');
    } else if b > 0 && g > 0 {
        out.push('零');
    }
    if g > 0 {
        out.push_str(CN_UPPER_DIGITS[g as usize]);
    }
    out
}

fn int_to_cn_upper(num: u64) -> String {
    if num == 0 {
        return "零".to_string();
    }
    let yi = num / 100_000_000;
    let wan = (num % 100_000_000) / 10_000;
    let ge = num % 10_000;

    let mut parts = Vec::new();
    if yi > 0 {
        parts.push(format!("{}亿", section_to_cn_upper(yi)));
    }
    if wan > 0 {
        let s = section_to_cn_upper(wan);
        if yi > 0 && wan < 1000 {
            parts.push(format!("零{s}万"));
        } else {
            parts.push(format!("{s}万"));
        }
    }
    if ge > 0 {
        if (yi > 0 || wan > 0) && ge < 1000 {
            parts.push(format!("零{}", section_to_cn_upper(ge)));
        } else {
            parts.push(section_to_cn_upper(ge));
        }
    }
    parts.concat()
}

fn number_upper_candidates(slice: &[char]) -> Vec<PipelineCandidate> {
    let raw: String = slice[1..].iter().collect();
    let input = raw.trim();
    if input.is_empty() || !input.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Vec::new();
    }
    let mut parts = input.splitn(2, '.');
    let int_part = parts.next().unwrap_or("0");
    let dec_part = parts.next().unwrap_or("");
    let Ok(int_val) = int_part.parse::<u64>() else {
        return Vec::new();
    };
    if int_val > 999_999_999_999_999_999u64 {
        return Vec::new();
    }

    let mut texts = Vec::with_capacity(2);
    texts.push(int_to_cn_upper(int_val));
    if !dec_part.is_empty() {
        let mut dec_chars = dec_part.chars();
        let jiao = dec_chars.next().and_then(|c| c.to_digit(10)).unwrap_or(0);
        let fen = dec_chars.next().and_then(|c| c.to_digit(10)).unwrap_or(0);
        let mut amount = String::new();
        if int_val > 0 {
            amount.push_str(&int_to_cn_upper(int_val));
            amount.push('元');
        }
        if jiao > 0 {
            amount.push_str(CN_UPPER_DIGITS[jiao as usize]);
            amount.push('角');
        }
        if fen > 0 {
            amount.push_str(CN_UPPER_DIGITS[fen as usize]);
            amount.push('分');
        }
        if amount.is_empty() {
            amount.push_str("零元");
        }
        texts.push(amount);
    } else {
        texts.push(format!("{}元整", int_to_cn_upper(int_val)));
    }

    texts
        .into_iter()
        .map(|t| PipelineCandidate {
            raw_word: t.clone(),
            text: t,
            comment: None,
            kind: CandidateKind::Normal,
            source: Source::Mode,
            tier: meta_tier_for_source(Source::Mode),
            match_level: None,
            form: Form::Text.rank(),
            score: None,
            learnable: false,
            consumed_syllables: 0,
            reasons: 0,
            score_trace: crate::pipeline::record::ScoreTrace::default(),
        })
        .collect()
}

/// 纯 `#![no_std]` 定点算术求值器（标度 10_000，支持 `+ - * / % ^ ()`，零浮点、有界递归深度 ≤ 16）。
fn calculator_candidates(slice: &[char]) -> Vec<PipelineCandidate> {
    let expr: Vec<u8> = slice[1..]
        .iter()
        .filter(|c| !c.is_ascii_whitespace())
        .filter_map(|&c| u8::try_from(c as u32).ok())
        .collect();
    if expr.is_empty() {
        return Vec::new();
    }
    let mut pos = 0usize;
    let Some(val) = parse_add_sub(&expr, &mut pos, 0) else {
        return Vec::new();
    };
    if pos != expr.len() {
        return Vec::new();
    }
    let formatted = format_scaled_10000(val);
    vec![PipelineCandidate {
        raw_word: formatted.clone(),
        text: formatted,
        comment: None,
        kind: CandidateKind::Calculator,
        source: Source::Mode,
        tier: meta_tier_for_source(Source::Mode),
        match_level: None,
        form: Form::Text.rank(),
        score: None,
        learnable: false,
        consumed_syllables: 0,
        reasons: 0,
        score_trace: crate::pipeline::record::ScoreTrace::default(),
    }]
}

const CALC_SCALE: i128 = 10_000;
const CALC_MAX_DEPTH: usize = 16;

fn parse_add_sub(expr: &[u8], pos: &mut usize, depth: usize) -> Option<i128> {
    if depth > CALC_MAX_DEPTH {
        return None;
    }
    let mut lhs = parse_mul_div(expr, pos, depth + 1)?;
    while *pos < expr.len() {
        match expr[*pos] {
            b'+' => {
                *pos += 1;
                let rhs = parse_mul_div(expr, pos, depth + 1)?;
                lhs = lhs.checked_add(rhs)?;
            }
            b'-' => {
                *pos += 1;
                let rhs = parse_mul_div(expr, pos, depth + 1)?;
                lhs = lhs.checked_sub(rhs)?;
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_mul_div(expr: &[u8], pos: &mut usize, depth: usize) -> Option<i128> {
    if depth > CALC_MAX_DEPTH {
        return None;
    }
    let mut lhs = parse_power(expr, pos, depth + 1)?;
    while *pos < expr.len() {
        match expr[*pos] {
            b'*' => {
                *pos += 1;
                let rhs = parse_power(expr, pos, depth + 1)?;
                lhs = lhs.checked_mul(rhs)?.checked_div(CALC_SCALE)?;
            }
            b'/' => {
                *pos += 1;
                let rhs = parse_power(expr, pos, depth + 1)?;
                if rhs == 0 {
                    return None;
                }
                lhs = lhs.checked_mul(CALC_SCALE)?.checked_div(rhs)?;
            }
            b'%' => {
                *pos += 1;
                let rhs = parse_power(expr, pos, depth + 1)?;
                if rhs == 0 {
                    return None;
                }
                lhs = lhs.checked_rem(rhs)?;
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_power(expr: &[u8], pos: &mut usize, depth: usize) -> Option<i128> {
    if depth > CALC_MAX_DEPTH {
        return None;
    }
    let base = parse_unary(expr, pos, depth + 1)?;
    if expr.get(*pos) == Some(&b'^') {
        *pos += 1;
        let exp_scaled = parse_power(expr, pos, depth + 1)?;
        // 纯整数幂运算（仅支持整数指数 -30..=30，零浮点）
        if exp_scaled % CALC_SCALE != 0 {
            return None;
        }
        let exp = exp_scaled / CALC_SCALE;
        if !(-30..=30).contains(&exp) {
            return None;
        }
        let mut acc: i128 = CALC_SCALE;
        let abs_exp = exp.unsigned_abs();
        for _ in 0..abs_exp {
            acc = acc.checked_mul(base)?.checked_div(CALC_SCALE)?;
        }
        if exp < 0 {
            if acc == 0 {
                return None;
            }
            acc = CALC_SCALE.checked_mul(CALC_SCALE)?.checked_div(acc)?;
        }
        return Some(acc);
    }
    Some(base)
}

fn parse_unary(expr: &[u8], pos: &mut usize, depth: usize) -> Option<i128> {
    if depth > CALC_MAX_DEPTH || *pos >= expr.len() {
        return None;
    }
    match expr[*pos] {
        b'+' => {
            *pos += 1;
            parse_unary(expr, pos, depth + 1)
        }
        b'-' => {
            *pos += 1;
            parse_unary(expr, pos, depth + 1)?.checked_neg()
        }
        b'(' => {
            *pos += 1;
            let v = parse_add_sub(expr, pos, depth + 1)?;
            if expr.get(*pos) != Some(&b')') {
                return None;
            }
            *pos += 1;
            Some(v)
        }
        _ => parse_number_scaled(expr, pos),
    }
}

fn parse_number_scaled(expr: &[u8], pos: &mut usize) -> Option<i128> {
    let start = *pos;
    let mut int_part: i128 = 0;
    let mut saw_digit = false;
    while *pos < expr.len() && expr[*pos].is_ascii_digit() {
        saw_digit = true;
        int_part = int_part
            .checked_mul(10)?
            .checked_add(i128::from(expr[*pos] - b'0'))?;
        *pos += 1;
    }
    let mut frac_part: i128 = 0;
    let mut frac_div: i128 = 1;
    if expr.get(*pos) == Some(&b'.') {
        *pos += 1;
        while *pos < expr.len() && expr[*pos].is_ascii_digit() {
            saw_digit = true;
            if frac_div < CALC_SCALE {
                frac_part = frac_part * 10 + i128::from(expr[*pos] - b'0');
                frac_div *= 10;
            }
            *pos += 1;
        }
    }
    if !saw_digit || *pos == start {
        return None;
    }
    let scaled_frac = frac_part.checked_mul(CALC_SCALE / frac_div)?;
    int_part.checked_mul(CALC_SCALE)?.checked_add(scaled_frac)
}

fn format_scaled_10000(v: i128) -> String {
    let neg = v < 0;
    let abs = v.unsigned_abs();
    let int_part = abs / (CALC_SCALE as u128);
    let mut frac_part = abs % (CALC_SCALE as u128);
    if frac_part == 0 {
        return if neg {
            format!("-{int_part}")
        } else {
            format!("{int_part}")
        };
    }
    let mut width = 4usize;
    while width > 0 && frac_part.is_multiple_of(10) {
        frac_part /= 10;
        width -= 1;
    }
    if neg {
        format!("-{int_part}.{frac_part:0width$}")
    } else {
        format!("{int_part}.{frac_part:0width$}")
    }
}

fn flatten_lattice(lattice: &InputLattice) -> String {
    let mut arcs = lattice.arcs.clone();
    arcs.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.symbol.cmp(&b.symbol))
    });
    let mut out = String::new();
    let mut cur_node: u16 = 0;
    for arc in &arcs {
        if arc.from == cur_node {
            out.push_str(&arc.symbol);
            cur_node = arc.to;
        }
    }
    if out.is_empty() {
        for arc in &arcs {
            out.push_str(&arc.symbol);
        }
    }
    out
}

fn clear_transient_buffer(state: &mut EditState) {
    state.buffer.clear();
    state.cursor = 0;
    clear_compose_state(state);
    state.in_compose = false;
    state.lattice_active = false;
    state.special = SpecialMode::None;
    state.semicolon_active = false;
    state.page_cursor = 0;
    state.page_len = 0;
}

fn insert_buffer_char(state: &mut EditState, pos: usize, ch: char) {
    let buf = &mut state.buffer;
    if buf.len() >= BUFFER_CAPACITY {
        return;
    }
    let idx = pos.min(buf.len());
    let _ = buf.push(ch);
    let mut i = buf.len() - 1;
    while i > idx {
        buf.swap(i, i - 1);
        i -= 1;
    }
}

fn remove_buffer_char(state: &mut EditState, idx: usize) {
    let buf = &mut state.buffer;
    if idx >= buf.len() {
        return;
    }
    for i in idx..(buf.len() - 1) {
        buf[i] = buf[i + 1];
    }
    let _ = buf.pop();
}

fn shift_left_buffer(state: &mut EditState, count: usize) {
    let buf = &mut state.buffer;
    let n = count.min(buf.len());
    if n == 0 {
        return;
    }
    let remain = buf.len() - n;
    for i in 0..remain {
        buf[i] = buf[i + n];
    }
    buf.truncate(remain);
}

fn remove_compose_stack_head(state: &mut EditState) {
    if state.compose_stack.is_empty() {
        return;
    }
    {
        let stack = &mut state.compose_stack;
        for i in 0..(stack.len() - 1) {
            stack[i] = stack[i + 1];
        }
        let _ = stack.pop();
    }
    if state.compose_text_lens.is_empty() {
        state.compose_text.clear();
        return;
    }
    let drop_chars = usize::from(state.compose_text_lens[0]);
    {
        let lens = &mut state.compose_text_lens;
        for i in 0..(lens.len() - 1) {
            lens[i] = lens[i + 1];
        }
        let _ = lens.pop();
    }
    let kept: String = state.compose_text.chars().skip(drop_chars).collect();
    state.compose_text.clear();
    let _ = state.compose_text.push_str(&kept);
}

/// 清空组词栈与其对应的已冻结文本。
fn clear_compose_state(state: &mut EditState) {
    state.compose_stack.clear();
    state.compose_text.clear();
    state.compose_text_lens.clear();
}

/// 压入一个已冻结组词段（缓冲消耗字符数 + 用户选中候选的原始文本）。
/// 容量不足返回 false，调用方回落为整段提交（保持文本不丢）。
fn push_compose_segment(state: &mut EditState, buf_chars: u8, text: &str) -> bool {
    let chars = text.chars().count();
    if buf_chars == 0
        || chars == 0
        || chars > usize::from(u8::MAX)
        || state.compose_stack.len() >= COMPOSE_STACK_CAPACITY
        || state.compose_text.len() + text.len() > COMPOSE_TEXT_CAPACITY
    {
        return false;
    }
    if state.compose_text.push_str(text).is_err() {
        return false;
    }
    let _ = state.compose_stack.push(buf_chars);
    let _ = state.compose_text_lens.push(chars as u8);
    true
}

fn truncate_compose_text_tail(state: &mut EditState, drop_chars: usize) {
    let total_chars = state.compose_text.chars().count();
    let keep = total_chars.saturating_sub(drop_chars);
    if keep == 0 {
        state.compose_text.clear();
        return;
    }
    let kept: String = state.compose_text.chars().take(keep).collect();
    state.compose_text.clear();
    let _ = state.compose_text.push_str(&kept);
}

fn pop_compose_segment(state: &mut EditState) {
    let _ = state.compose_stack.pop();
    if let Some(chars) = state.compose_text_lens.pop() {
        truncate_compose_text_tail(state, usize::from(chars));
    } else {
        state.compose_text.clear();
    }
}

/// 取第 `seg_idx` 个已冻结组词段的原样文本；未保存文本（兼容旧状态）返回 None。
fn compose_segment_text(state: &EditState, seg_idx: usize) -> Option<String> {
    if state.compose_text_lens.len() != state.compose_stack.len()
        || seg_idx >= state.compose_text_lens.len()
    {
        return None;
    }
    let start: usize = state.compose_text_lens[..seg_idx]
        .iter()
        .map(|&n| usize::from(n))
        .sum();
    let take = usize::from(state.compose_text_lens[seg_idx]);
    let text: String = state.compose_text.chars().skip(start).take(take).collect();
    (!text.is_empty()).then_some(text)
}

fn synthetic_text_candidate(state: &EditState, text: &str) -> PipelineCandidate {
    PipelineCandidate {
        text: text.to_string(),
        raw_word: text.to_string(),
        comment: None,
        kind: CandidateKind::Normal,
        source: Source::Dictionary,
        tier: diag_tier::EXACT,
        match_level: None,
        form: Form::Text.rank(),
        score: None,
        learnable: !state.mode.contains(ModeBits::ASCII),
        consumed_syllables: 0,
        reasons: 0,
        score_trace: crate::pipeline::record::ScoreTrace::default(),
    }
}

#[inline]
fn is_cjk_hanzi(ch: char) -> bool {
    (0x4E00..=0x9FFF).contains(&(ch as u32))
}

#[inline]
fn is_sentence_end_punct(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？' | '!' | '?' | '\n' | '\r')
}

fn append_rolling_cjk(state: &mut EditState, text: &str) {
    let rolling = &mut state.rolling_cjk;
    for ch in text.chars() {
        if is_sentence_end_punct(ch) {
            rolling.clear();
        } else if is_cjk_hanzi(ch) {
            if rolling.len() >= ROLLING_CJK_CAPACITY {
                for i in 0..(rolling.len() - 1) {
                    rolling[i] = rolling[i + 1];
                }
                let _ = rolling.pop();
            }
            let _ = rolling.push(ch);
        }
    }
}

fn sync_rolling_cjk_from_surrounding(state: &mut EditState, before: &str) {
    state.rolling_cjk.clear();
    let tail = match before.rfind(is_sentence_end_punct) {
        Some(idx) => &before[idx + before[idx..].chars().next().map_or(1, char::len_utf8)..],
        None => before,
    };
    append_rolling_cjk(state, tail);
}

fn trailing_cjk_context_word(rolling: &[char]) -> String {
    let take = rolling.len().min(2);
    if take == 0 {
        return String::new();
    }
    rolling[rolling.len() - take..].iter().collect()
}

fn update_punct_from_text(punct: &mut protocol::PunctState, text: &str) {
    for ch in text.chars() {
        match ch {
            '“' => punct.double_quote_open = true,
            '”' => punct.double_quote_open = false,
            '‘' => punct.single_quote_open = true,
            '’' => punct.single_quote_open = false,
            _ => {}
        }
        punct.after_digit = ch.is_ascii_digit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{MockLexicon, MockMemory};
    use protocol::{
        AppClass, CandidateOpKind, ContextSignal, FieldKind, InputEvent, KeyIntent, MemoryDelta,
        ModeBits, PresentationModel,
    };

    fn step_fixture() -> (MockLexicon, MockMemory) {
        let mut lex = MockLexicon::new().with_full_dict_ready();
        lex.add_sys("ni", "你", 3900);
        lex.add_sys("hao", "好", 3800);
        lex.add_sys("a", "啊", 3600);
        lex.add_sys("nihao", "你好", 3800);
        lex.add_sys("zhong", "中", 3700);
        lex.add_sys("guo", "国", 3700);
        lex.add_sys("zhongguo", "中国", 3900);
        lex.add_sys("o", "哦", 3500);
        lex.add_common("nihao", "你好", 5);
        lex.add_common("zhongguo", "中国", 3);
        lex.add_common("a", "啊", 20);
        lex.add_common("o", "哦", 22);
        lex.add_trad("zhongguo", "中國", 3600);
        (lex, MockMemory::new())
    }

    /// F4c 第二刀：MoveSyllableLeft/Right 按音节边界移光标（"zhongguo" → 边界 [0,5,8]）。
    #[test]
    fn f4c_syllable_move_intents_respect_syllable_boundaries() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();
        for ch in "zhongguo".chars() {
            let _ = st.buffer.push(ch);
        }
        st.cursor = 8;

        // 左移：8 → 5 → 0 → 0（到头保持）。
        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::MoveSyllableLeft,
            },
        );
        assert_eq!(out.next_state.cursor, 5);
        let out = step(
            &lex,
            &mem,
            &out.next_state,
            InputEvent::Key {
                intent: KeyIntent::MoveSyllableLeft,
            },
        );
        assert_eq!(out.next_state.cursor, 0);
        let out = step(
            &lex,
            &mem,
            &out.next_state,
            InputEvent::Key {
                intent: KeyIntent::MoveSyllableLeft,
            },
        );
        assert_eq!(out.next_state.cursor, 0);

        // 右移：0 → 5 → 8 → 8（到尾保持）。
        st.cursor = 0;
        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::MoveSyllableRight,
            },
        );
        assert_eq!(out.next_state.cursor, 5);
        let out = step(
            &lex,
            &mem,
            &out.next_state,
            InputEvent::Key {
                intent: KeyIntent::MoveSyllableRight,
            },
        );
        assert_eq!(out.next_state.cursor, 8);
        let out = step(
            &lex,
            &mem,
            &out.next_state,
            InputEvent::Key {
                intent: KeyIntent::MoveSyllableRight,
            },
        );
        assert_eq!(out.next_state.cursor, 8);
    }

    /// F4c 第二刀：BackspaceSyllable 原子删除整音节；单音节清空缓冲；组词态退化为普通退格。
    #[test]
    fn f4c_backspace_syllable_deletes_atomically() {
        let (lex, mem) = step_fixture();

        // "zhongguo" cursor=8 → 删 "guo" → "zhong" cursor=5。
        let mut st = EditState::default();
        for ch in "zhongguo".chars() {
            let _ = st.buffer.push(ch);
        }
        st.cursor = 8;
        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::BackspaceSyllable,
            },
        );
        let raw: String = out.next_state.buffer.iter().collect();
        assert_eq!(raw, "zhong");
        assert_eq!(out.next_state.cursor, 5);

        // 单音节 "zhong" cursor=5 → 清空缓冲。
        let mut st2 = EditState::default();
        for ch in "zhong".chars() {
            let _ = st2.buffer.push(ch);
        }
        st2.cursor = 5;
        let out = step(
            &lex,
            &mem,
            &st2,
            InputEvent::Key {
                intent: KeyIntent::BackspaceSyllable,
            },
        );
        assert!(out.next_state.buffer.is_empty());
        assert_eq!(out.next_state.cursor, 0);

        // 光标在首 → 无操作（对齐 host：cursor==0 退化普通退格，无字符可删）。
        let mut st3 = EditState::default();
        for ch in "zhongguo".chars() {
            let _ = st3.buffer.push(ch);
        }
        st3.cursor = 0;
        let out = step(
            &lex,
            &mem,
            &st3,
            InputEvent::Key {
                intent: KeyIntent::BackspaceSyllable,
            },
        );
        let raw: String = out.next_state.buffer.iter().collect();
        assert_eq!(raw, "zhongguo");
        assert_eq!(out.next_state.cursor, 0);
    }

    #[test]
    fn v_symbol_prefix_and_category_mode_commit_without_learning() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();

        // 单键 `v` → ["v"] + 热门符号，候选为 Symbol/Mode
        let out_v = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Char('v'),
            },
        );
        assert!(!out_v.view.items.is_empty());
        assert_eq!(out_v.view.items[0].text, "v");
        assert!(out_v.view.items.len() >= 2);
        st = out_v.next_state;

        // 继续输入 `jt` → 箭头分类符号
        for ch in ['j', 't'] {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st = out.next_state;
            if ch == 't' {
                assert!(out.view.items.iter().any(|c| c.text == "→"));
            }
        }
        let committed = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        assert_eq!(
            committed
                .host_tx
                .as_ref()
                .and_then(|tx| tx.commit_text.as_deref()),
            Some("↑")
        );
        assert!(
            committed.memory.is_empty(),
            "符号模式上屏不得产生任何用户词学习增量"
        );
    }

    #[test]
    fn incremental_compose_enter_backspace_undo_and_final_commit() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();
        for ch in "nihaoa".chars() {
            st = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            )
            .next_state;
        }
        // 首次 Confirm 选中「你好」（消耗 2/3 音节），进入增量组词态而不上屏
        let entered = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        assert!(entered.next_state.in_compose, "部分选段后应进入 in_compose");
        assert_eq!(entered.next_state.compose_stack.as_slice(), &[5]);
        assert_eq!(
            entered
                .host_tx
                .as_ref()
                .and_then(|tx| tx.commit_text.as_deref()),
            None
        );
        assert_eq!(
            entered.view.preedit.as_ref().map(|p| p.text.as_str()),
            Some("你好a"),
            "组词组合区应显示已冻结前缀 + 剩余音节"
        );
        st = entered.next_state;

        // Backspace 弹出 compose_stack 并退出 in_compose，缓冲完好保留
        let undone = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Backspace,
            },
        );
        assert!(!undone.next_state.in_compose);
        assert!(undone.next_state.compose_stack.is_empty());
        assert_eq!(
            undone.view.preedit.as_ref().map(|p| p.text.as_str()),
            Some("nihaoa")
        );
        st = undone.next_state;

        // 再次 Confirm 进入组词，再 Confirm 选中剩余段「啊」→ 整词「你好啊」原子上屏
        let re_entered = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        assert!(re_entered.next_state.in_compose);
        st = re_entered.next_state;

        let finished = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        assert!(!finished.next_state.in_compose);
        assert!(finished.next_state.buffer.is_empty());
        assert_eq!(
            finished
                .host_tx
                .as_ref()
                .and_then(|tx| tx.commit_text.as_deref()),
            Some("你好啊")
        );
        assert!(finished.memory.iter().any(|d| matches!(
            d,
            MemoryDelta::LearnWord { word, .. } if word == "你好啊"
        )));
    }

    #[test]
    fn tick_enables_deterministic_datetime_and_zero_ts_suppresses_it() {
        let (lex, mem) = step_fixture();
        // last_ts_ms == 0 → 绝不读墙钟，不产生日期候选
        let mut cold_st = EditState::default();
        for ch in "rq".chars() {
            let out = step(
                &lex,
                &mem,
                &cold_st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            cold_st = out.next_state;
            if ch == 'q' {
                assert!(!out.view.items.iter().any(|c| c.text.contains('-')));
            }
        }

        // 注入 Tick(2024-12-06 00:00:00 UTC+8) → 稳定产出 "2024-12-06"
        let mut st = step(
            &lex,
            &mem,
            &EditState::default(),
            InputEvent::Tick {
                at_ms: 1_733_414_400_000,
            },
        )
        .next_state;
        for ch in "rq".chars() {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st = out.next_state;
            if ch == 'q' {
                assert_eq!(out.view.items[0].text, "2024-12-06");
            }
        }
    }

    #[test]
    fn secure_mode_and_stale_view_rev_guard() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();
        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Char('n'),
            },
        );
        let stale_rev = out.next_state.view_rev.saturating_sub(1);
        st = out.next_state;

        // 过期 view_rev 的 CandidateOp 必须被静默丢弃
        let ignored = step(
            &lex,
            &mem,
            &st,
            InputEvent::CandidateOp {
                rev: stale_rev,
                index: 0,
                op: CandidateOpKind::Click,
            },
        );
        assert!(ignored.host_tx.is_none());
        assert_eq!(ignored.next_state.buffer.len(), 1);

        // N11 切入安全输入框：立即清空缓冲与上文且后续零学习
        let sec = step(
            &lex,
            &mem,
            &st,
            InputEvent::ContextUpdate(ContextSignal {
                app_class: AppClass::Unknown,
                field: FieldKind::Normal,
                code_zone: false,
                secure: true,
            }),
        );
        assert!(sec.next_state.mode.contains(ModeBits::SECURE));
        assert!(sec.next_state.buffer.is_empty());
        assert!(sec.memory.is_empty());
    }

    #[test]
    fn traditional_mode_step_outputs_traditional_text() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();
        st.mode.set(ModeBits::TRADITIONAL, true);
        for ch in "zhongguo".chars() {
            st = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            )
            .next_state;
        }
        let committed = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        assert_eq!(
            committed
                .host_tx
                .as_ref()
                .and_then(|tx| tx.commit_text.as_deref()),
            Some("中國")
        );
    }

    #[test]
    fn decode_options_page_size_config_hash_and_step_metadata() {
        let (mut lex, mut mem) = step_fixture();
        lex.add_sys("ni", "泥", 2500);
        lex.add_sys("ni", "拟", 2400);
        lex.add_sys("ni", "逆", 2300);
        lex.add_sys("ni", "尼", 2200);
        lex.add_sys("ni", "腻", 2100);
        lex.add_sys("ni", "霓", 2000);

        mem.decode_opts.page_size = 3;
        mem.capture_meta = true;

        let mut st = EditState::default();
        for ch in "ni".chars() {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st = out.next_state;
            if ch == 'i' {
                assert_eq!(out.view.items.len(), 3, "page_size=3 应每页返回 3 条候选");
                assert_eq!(out.view.grid.page_size, 3);
                assert_eq!(out.view.grid.page_index, 0);
                let meta = mem
                    .last_meta
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("wants_step_metadata=true 必须产出 StepMetadata");
                assert_eq!(meta.pinyin, "ni");
                assert_eq!(meta.preedit, "ni");
                assert!(meta.total_candidates >= 6);
                assert!(meta.total_pages >= 2);
                assert!(meta.all_candidates.iter().any(|c| c.text == "你"));
            }
        }

        let default_hash = DecodeOptions::default().config_hash128();
        let custom_hash = mem.decode_opts.config_hash128();
        assert_ne!(
            default_hash, custom_hash,
            "DecodeOptions 改动必须反映到 Provenance.config"
        );
        let out_page = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::PageNext,
            },
        );
        assert_eq!(out_page.provenance.config, custom_hash);
        assert_eq!(out_page.view.items.len(), 3);
        assert_eq!(out_page.view.grid.page_index, 1);
    }

    /// C3：core 侧 `edit_state_hash` 薄封装必须与 `protocol::EditState::feed_hash` 单源逐字节一致。
    ///
    /// 构造覆盖全部哈希字段的丰富状态，与手动 feed_hash 计算对照；
    /// 与 runtime 侧对照测试（host.rs）共同锁死两份 `edit_state_hash` 输出逐字节一致。
    #[test]
    fn edit_state_hash_matches_protocol_feed_hash_single_source() {
        let mut st = EditState::default();
        for ch in ['n', 'i', 'h', 'a', 'o'] {
            let _ = st.buffer.push(ch);
        }
        st.cursor = 3;
        let _ = st.compose_stack.push(2);
        let _ = st.compose_stack.push(3);
        st.mode.set(ModeBits::ASCII_PUNCT, true);
        st.special = SpecialMode::Calculator;
        st.semicolon_active = true;
        st.in_compose = true;
        st.page_len = 5;
        st.punct.double_quote_open = true;
        st.punct.after_digit = true;
        for ch in ['你', '好'] {
            let _ = st.rolling_cjk.push(ch);
        }
        st.page_cursor = 2;
        st.memory_epoch = 7;
        st.view_rev = 9;
        st.last_ts_ms = 123_456;

        let mut h = Sha256::new();
        st.feed_hash(|b| h.update(b));
        let digest = h.finalize();
        let manual = u64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]);
        assert_eq!(
            edit_state_hash(&st),
            manual,
            "core edit_state_hash 必须与 feed_hash 单源逐字节一致"
        );
    }

    #[test]
    fn shuangpin_mode_semicolon_full_preedit_and_compose() {
        let (mut lex, mut mem) = step_fixture();
        lex.add_sys("xing", "行", 3900);
        lex.add_sys("zhongguo", "中国", 3950);

        mem.decode_opts.shuangpin_mode = true;
        mem.decode_opts.shuangpin_scheme = 0; // mspy: vs -> zhong, x; -> xing
        mem.decode_opts.shuangpin_full_preedit = true;
        mem.capture_meta = true;

        let mut st = EditState::default();
        for ch in ['v', 's'] {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st = out.next_state;
            if ch == 's' {
                assert!(
                    out.view.items.iter().any(|c| c.text == "中"),
                    "mspy 双拼 vs 应解出「中」，实际: {:?}",
                    out.view.items
                );
                assert_eq!(
                    out.view.preedit.as_ref().map(|p| p.text.as_str()),
                    Some("zhong"),
                    "shuangpin_full_preedit=true 应展示全拼展开"
                );
            }
        }

        // mspy 中 `;` 在非空缓冲时作为韵母键（x; -> xing）
        let mut st2 = EditState::default();
        for ch in ['x', ';'] {
            let out = step(
                &lex,
                &mem,
                &st2,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st2 = out.next_state;
            if ch == ';' {
                assert!(
                    out.view.items.iter().any(|c| c.text == "行"),
                    "mspy 双拼 x; 应解出「行」，实际: {:?}",
                    out.view.items
                );
                assert_eq!(
                    out.view.preedit.as_ref().map(|p| p.text.as_str()),
                    Some("xing")
                );
            }
        }
    }

    #[test]
    fn radical_financial_uppercase_and_calculator_modes() {
        let (mut lex, mem) = step_fixture();
        lex.radicals
            .insert("mumu".to_string(), vec!["林".to_string(), "森".to_string()]);

        // u 拆字模式：umumu -> 林 / 森
        let mut st = EditState::default();
        for ch in "umumu".chars() {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st = out.next_state;
            if ch == 'u' && st.buffer.len() == 5 {
                assert_eq!(out.view.items[0].text, "林");
                assert_eq!(out.view.items[1].text, "森");
            }
        }

        // R 财务大写：R1234.56 -> ["壹仟贰佰叁拾肆", "壹仟贰佰叁拾肆元伍角陆分"]
        let mut st_r = EditState::default();
        for ch in "R1234.56".chars() {
            let out = step(
                &lex,
                &mem,
                &st_r,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st_r = out.next_state;
            if ch == '6' {
                assert_eq!(out.view.items[0].text, "壹仟贰佰叁拾肆");
                assert_eq!(out.view.items[1].text, "壹仟贰佰叁拾肆元伍角陆分");
            }
        }

        // = 计算器：% 与 ^
        let mut st_calc = EditState::default();
        for ch in "=2^10".chars() {
            let out = step(
                &lex,
                &mem,
                &st_calc,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st_calc = out.next_state;
            if st_calc.buffer.len() == 5 {
                assert!(out.view.items.iter().any(|c| c.text == "1024"));
            }
        }

        let mut st_mod = EditState::default();
        for ch in "=10%3".chars() {
            let out = step(
                &lex,
                &mem,
                &st_mod,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st_mod = out.next_state;
            if st_mod.buffer.len() == 5 {
                assert!(out.view.items.iter().any(|c| c.text == "1"));
            }
        }
    }

    #[test]
    fn n11_secure_mode_leaks_zero_candidates_and_zero_score_trace() {
        let mut lex = MockLexicon::new().with_full_dict_ready();
        lex.add_sys("nihao", "你好", 5000);
        let mem = MockMemory::default();
        let mut st = EditState::default();
        st.mode.set(ModeBits::SECURE, true);
        st.buffer.extend("nihao".chars());
        let opts = DecodeOptions::default();
        let cands = query_candidates_for_slice(&lex, &mem, &st.buffer, &st, &opts);
        assert!(cands.is_empty());
        let meta = build_step_metadata(&lex, &mem, &st, &opts, None, cands, 0);
        assert_eq!(meta.all_candidates.len(), 0);
        assert_eq!(meta.total_candidates, 0);

        // 管线入口本身必须 fail-closed：不查词库、不产出候选、不产出 ScoreTrace。
        let cfg = crate::pipeline::DecodeConfig::from_options(&opts);
        let req = crate::pipeline::DecodeRequest {
            raw_input: "nihao",
            active_pinyin: "nihao",
            now_secs: 0,
            datetime_unix_secs: None,
            ascii_mode: false,
            traditional_mode: false,
            secure_mode: true,
            prev_word: None,
            neural_ctx: None,
            compose_syls: None,
            compose_char_first: false,
            compose_chars_empty: false,
            cfg: &cfg,
        };
        let model = crate::pipeline::decode(
            &crate::pipeline::channel::FullPinyinChannel,
            &lex,
            &mem,
            &req,
        );
        assert!(
            model.candidates.is_empty(),
            "SECURE 模式下管线入口不得产出任何候选"
        );
    }

    /// 构造一维网格测试词库：`word_count` 个同音合成词 + 关闭一切附加候选源，保证候选总数 == 词数。
    fn digit_grid_fixture(word_count: usize, page_size: u8) -> (MockLexicon, MockMemory) {
        let mut lex = MockLexicon::new().with_full_dict_ready();
        for i in 0..word_count {
            lex.add_sys("ni", &format!("词{i:02}"), 3000 + (word_count - i) as u32);
        }
        let mut mem = MockMemory::new();
        mem.decode_opts.page_size = page_size;
        mem.decode_opts.max_pages = 32;
        mem.decode_opts.completion_enabled = false;
        mem.decode_opts.correction_enabled = false;
        mem.decode_opts.mix_mode_enabled = false;
        mem.decode_opts.phrase_enabled = false;
        mem.decode_opts.context_enabled = false;
        mem.decode_opts.emoji_enabled = false;
        mem.decode_opts.use_builtin_phrases = false;
        mem.decode_opts.use_builtin_pins = false;
        (lex, mem)
    }

    /// 逐键敲入 `ni`，返回末态与末态视图。
    fn type_ni(
        lex: &MockLexicon,
        mem: &MockMemory,
        init: &EditState,
    ) -> (EditState, PresentationModel) {
        let mut st = init.clone();
        let mut view = None;
        for ch in "ni".chars() {
            let out = step(
                lex,
                mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st = out.next_state;
            view = Some(out.view);
        }
        (st, view.expect("ni 输入必须产出视图"))
    }

    /// 断言不变量 1/2/3：digit_slots 定义、label 非空性与槽位归属等价、槽内 label 唯一且第 10 槽为 "0."。
    fn assert_digit_grid_invariants(view: &PresentationModel, ctx: &str) {
        assert_eq!(
            view.grid.digit_slots,
            0..view.items.len().min(10),
            "{ctx}: 不变量1 digit_slots 必须等于 0..min(items.len(),10)"
        );
        let mut seen: Vec<&str> = Vec::new();
        for (i, item) in view.items.iter().enumerate() {
            let in_slots = view.grid.digit_slots.contains(&i);
            assert_eq!(
                !item.label.is_empty(),
                in_slots,
                "{ctx}: 不变量2 items[{i}] label 非空性必须与 digit_slots 归属一致"
            );
            if in_slots {
                let expected = if i == 9 {
                    String::from("0.")
                } else {
                    format!("{}.", i + 1)
                };
                assert_eq!(
                    item.label, expected,
                    "{ctx}: 不变量3 槽内 items[{i}] label 必须为 {expected}"
                );
                assert!(
                    !seen.contains(&item.label.as_str()),
                    "{ctx}: 不变量3 槽内 label 重复 {:?}",
                    item.label
                );
                seen.push(&item.label);
            }
        }
    }

    /// 断言不变量 4：数字键映射槽位在 digit_slots 内时上屏对应候选，槽外时绝不误选。
    fn assert_digit_selection(
        lex: &MockLexicon,
        mem: &MockMemory,
        st: &EditState,
        view: &PresentationModel,
        ctx: &str,
    ) {
        for d in 0..=9u8 {
            let slot = if d == 0 { 9usize } else { usize::from(d) - 1 };
            let in_slots = view.grid.digit_slots.contains(&slot);
            let out = step(
                lex,
                mem,
                st,
                InputEvent::Key {
                    intent: KeyIntent::SelectDigit(d),
                },
            );
            let commit = out.host_tx.as_ref().and_then(|t| t.commit_text.as_deref());
            if in_slots {
                assert_eq!(
                    commit,
                    Some(view.items[slot].text.as_str()),
                    "{ctx}: 不变量4 digit {d}（槽 {slot}）应上屏 items[{slot}].text"
                );
                assert!(
                    out.next_state.buffer.is_empty(),
                    "{ctx}: 不变量4 digit {d} 上屏后缓冲必须清空"
                );
            } else {
                assert!(
                    commit.is_none(),
                    "{ctx}: 不变量4 digit {d}（槽 {slot}）落在槽外，绝不上屏"
                );
                assert_eq!(
                    out.next_state.buffer, st.buffer,
                    "{ctx}: 不变量4 digit {d}（槽 {slot}）落在槽外，缓冲不得改变"
                );
            }
        }
    }

    #[test]
    fn digit_grid_invariants_across_page_sizes_and_counts() {
        // F1：候选页硬上限 9（effective_page_size clamp(1,9)），遍历合法页大小 1..=9
        for page_size in 1u8..=9 {
            for &word_count in &[0usize, 1, 5, 10, 11, 15, 25] {
                let (lex, mem) = digit_grid_fixture(word_count, page_size);
                let (st, view) = type_ni(&lex, &mem, &EditState::default());
                let ctx = format!("page_size={page_size} word_count={word_count}");
                assert_eq!(
                    view.items.len(),
                    word_count.min(page_size as usize),
                    "{ctx}: 页 0 候选数必须为 min(word_count, page_size)"
                );
                assert_digit_grid_invariants(&view, &ctx);
                assert_digit_selection(&lex, &mem, &st, &view, &ctx);

                let mut st_cur = st;
                let mut view_cur = view;
                let mut guard = 0usize;
                loop {
                    guard += 1;
                    assert!(guard <= 64, "{ctx}: 翻页次数超出预期");
                    let out = step(
                        &lex,
                        &mem,
                        &st_cur,
                        InputEvent::Key {
                            intent: KeyIntent::PageNext,
                        },
                    );
                    if out.view.grid.page_index == view_cur.grid.page_index {
                        break;
                    }
                    st_cur = out.next_state;
                    view_cur = out.view;
                    let pctx = format!("{ctx} page={}", view_cur.grid.page_index);
                    assert_digit_grid_invariants(&view_cur, &pctx);
                    assert_digit_selection(&lex, &mem, &st_cur, &view_cur, &pctx);
                }
            }
        }
    }

    #[test]
    fn digit_grid_out_of_slot_digit_never_selects_next_page() {
        // page_size=5 < 10 且页满：槽 5..9 落在 digit_slots(0..5) 之外，
        // 旧实现会回绕选中下一页首候选（abs_idx=page_start+slot 仍命中），守卫必须拦截。
        let (lex, mem) = digit_grid_fixture(25, 5);
        let (st, view) = type_ni(&lex, &mem, &EditState::default());
        assert_eq!(view.items.len(), 5);
        assert_eq!(view.grid.digit_slots, 0..5);

        for d in [6u8, 7, 8, 9, 0] {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::SelectDigit(d),
                },
            );
            assert!(
                out.host_tx
                    .as_ref()
                    .and_then(|t| t.commit_text.as_deref())
                    .is_none(),
                "digit {d} 映射槽位在 digit_slots 之外，绝不上屏"
            );
            assert_eq!(
                out.next_state.buffer, st.buffer,
                "digit {d} 槽外按键不得改变缓冲"
            );
        }

        for d in [1u8, 2, 3, 4, 5] {
            let slot = usize::from(d) - 1;
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::SelectDigit(d),
                },
            );
            assert_eq!(
                out.host_tx.as_ref().and_then(|t| t.commit_text.as_deref()),
                Some(view.items[slot].text.as_str()),
                "digit {d} 映射槽 {slot} 在 digit_slots 内，应上屏对应候选"
            );
        }
    }

    /// B1/F5：after_digit 权威决策——SurroundingSync 透传事实 + 入缓冲重置 + 标点提交。
    /// 覆盖任务单三个边界场景：
    /// - 场景 A（空缓冲 3.14）：SurroundingSync 置 after_digit 后 '.' 保半角；
    /// - 场景 B（1+ni+.）：字母入缓冲即清 after_digit，透传 '1' 不污染后续拼音句号；
    /// - 引号奇偶交替（非配对态 Mealy 子状态）。
    #[test]
    fn b1_after_digit_surrounding_sync_and_buffer_entry_reset() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();

        // 场景 A：透传数字 '3' → SurroundingSync 上报宿主事实 → after_digit=true
        let sync = step(
            &lex,
            &mem,
            &st,
            InputEvent::SurroundingSync {
                before: "3".to_string(),
                after: String::new(),
            },
        );
        assert!(sync.next_state.punct.after_digit);
        st = sync.next_state;

        // 空缓冲 '.' → 直接上屏半角 '.'（'.' vs '。' 由 classify 裁决；step 只提交）
        let dot = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Char('.'),
            },
        );
        assert_eq!(
            dot.host_tx.as_ref().and_then(|t| t.commit_text.as_deref()),
            Some(".")
        );
        assert!(
            !dot.next_state.punct.after_digit,
            "提交 '.' 后 after_digit 清零"
        );
        st = dot.next_state;

        // 场景 B：透传 '1' → SurroundingSync → after_digit=true
        let sync2 = step(
            &lex,
            &mem,
            &st,
            InputEvent::SurroundingSync {
                before: "1".to_string(),
                after: String::new(),
            },
        );
        assert!(sync2.next_state.punct.after_digit);
        st = sync2.next_state;

        // 字母 'n' 入缓冲 → after_digit 立即清零（核心断言：透传数字不污染拼音）
        let n = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Char('n'),
            },
        );
        assert!(
            !n.next_state.punct.after_digit,
            "字母入缓冲后 after_digit 必须清零"
        );
        st = n.next_state;

        let i = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Char('i'),
            },
        );
        st = i.next_state;
        assert_eq!(st.buffer.iter().collect::<String>(), "ni");

        // '.' → 先提交首选「你」再拼「。」（classify 已按 after_digit=false 裁 '。'）
        let period = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Char('。'),
            },
        );
        assert_eq!(
            period
                .host_tx
                .as_ref()
                .and_then(|t| t.commit_text.as_deref()),
            Some("你。"),
            "1+ni+. 必须提交 你。 而非 你."
        );
    }

    /// B1/F5：非配对引号奇偶交替（update_punct_from_text Mealy 子状态）。
    #[test]
    fn b1_quote_parity_alternation() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();

        // 双引号：“ → 开，” → 闭，交替
        for (ch, expect_open) in [('“', true), ('”', false), ('“', true), ('”', false)] {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            assert_eq!(
                out.host_tx.as_ref().and_then(|t| t.commit_text.as_deref()),
                Some(ch.to_string().as_str())
            );
            assert_eq!(out.next_state.punct.double_quote_open, expect_open);
            st = out.next_state;
        }

        // 单引号：‘ → 开，’ → 闭
        for (ch, expect_open) in [('‘', true), ('’', false)] {
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            assert_eq!(out.next_state.punct.single_quote_open, expect_open);
            st = out.next_state;
        }
    }

    /// F6：SurroundingSync 统一维护引号奇偶 + after_digit + 句末清滚动。
    #[test]
    fn f6_surrounding_sync_punct_quotes_after_digit_and_sentence_end() {
        let (lex, mem) = step_fixture();
        let mut st = EditState::default();

        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::SurroundingSync {
                before: "“".to_string(),
                after: String::new(),
            },
        );
        assert!(out.next_state.punct.double_quote_open);
        st = out.next_state;

        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::SurroundingSync {
                before: "”".to_string(),
                after: String::new(),
            },
        );
        assert!(!out.next_state.punct.double_quote_open);
        st = out.next_state;

        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::SurroundingSync {
                before: "3".to_string(),
                after: String::new(),
            },
        );
        assert!(out.next_state.punct.after_digit);
        st = out.next_state;

        st.rolling_cjk.clear();
        let _ = st.rolling_cjk.push('你');
        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::SurroundingSync {
                before: "。".to_string(),
                after: String::new(),
            },
        );
        assert!(!out.next_state.punct.after_digit);
        assert!(
            out.next_state.rolling_cjk.is_empty(),
            "句末标点必须清空滚动上文"
        );
    }

    /// F6：LatticeInput 注入语音候选（来自 view.items，Source::Voice），不误触发特殊模式，
    /// Confirm 统一提交文本。
    #[test]
    fn f6_lattice_voice_candidate_from_view_items_and_confirm() {
        let (lex, mem) = step_fixture();
        let lattice = InputLattice {
            arcs: vec![protocol::LatticeArc {
                from: 0,
                to: 1,
                symbol: "c1语音候选".to_string(),
                weight: 0,
            }],
        };
        let out = step(
            &lex,
            &mem,
            &EditState::default(),
            InputEvent::LatticeInput(lattice),
        );
        assert_eq!(out.view.items.len(), 1);
        assert_eq!(out.view.items[0].text, "c1语音候选");
        assert!(out.host_tx.is_none(), "注入只展示候选，不直接上屏");
        assert_eq!(
            out.next_state.special,
            SpecialMode::None,
            "语音文本首字符 c1 不得误触发计算器模式"
        );

        let picked = step(
            &lex,
            &mem,
            &out.next_state,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        assert_eq!(
            picked
                .host_tx
                .as_ref()
                .and_then(|t| t.commit_text.as_deref()),
            Some("c1语音候选")
        );
        assert!(picked.next_state.buffer.is_empty());
    }

    /// F6：CommitWord 组合中拒绝（不改状态/不上屏/不发增量），组合外更新滚动/标点并发射学习增量。
    #[test]
    fn f6_commit_word_guard_and_memory_deltas() {
        let (lex, mem) = step_fixture();

        let mut composing = EditState::default();
        for ch in "ni".chars() {
            composing = step(
                &lex,
                &mem,
                &composing,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            )
            .next_state;
        }
        let rejected = step(
            &lex,
            &mem,
            &composing,
            InputEvent::CommitWord {
                pinyin: "ni".to_string(),
                word: "你".to_string(),
            },
        );
        assert_eq!(rejected.next_state, composing, "组合中不得改动状态");
        assert!(rejected.memory.is_empty(), "组合中不得学习");
        assert!(rejected.host_tx.is_none(), "组合中不得上屏");
        assert_eq!(
            rejected.view.revision, composing.view_rev,
            "拒绝时不推进修订号"
        );

        let out = step(
            &lex,
            &mem,
            &EditState::default(),
            InputEvent::CommitWord {
                pinyin: "nihao".to_string(),
                word: "你好".to_string(),
            },
        );
        assert!(out.host_tx.is_none());
        assert_eq!(
            out.next_state.rolling_cjk.iter().collect::<String>(),
            "你好"
        );
        assert!(
            out.memory
                .iter()
                .any(|d| matches!(d, MemoryDelta::LearnWord { word, .. } if word == "你好")),
            "组合外应发射 LearnWord 增量"
        );
    }

    /// V0.5.10 / B-20：CommitChar 提交当前候选后直接上屏字母。
    #[test]
    fn commit_char_commits_pending_then_letter() {
        let (lex, mem) = step_fixture();

        // 空缓冲：直接上屏字母，不进入拼音缓冲。
        let out = step(
            &lex,
            &mem,
            &EditState::default(),
            InputEvent::Key {
                intent: KeyIntent::CommitChar('A'),
            },
        );
        let tx = out.host_tx.as_ref().expect("CommitChar 必须产生宿主事务");
        assert_eq!(tx.commit_text.as_deref(), Some("A"));
        assert!(out.next_state.buffer.is_empty());
        assert_eq!(out.next_state.page_len, 0);

        // 有拼音缓冲 + 候选："ni" + CommitChar('A') → 默认候选「你」+ A，缓冲清空。
        let mut st = EditState::default();
        for ch in "ni".chars() {
            let _ = st.buffer.push(ch);
        }
        st.cursor = 2;
        st.page_len = 1;
        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::CommitChar('A'),
            },
        );
        let tx = out.host_tx.as_ref().expect("CommitChar 必须产生宿主事务");
        let committed = tx.commit_text.as_deref().unwrap_or("");
        assert!(
            committed.ends_with('A') && committed.chars().count() >= 2,
            "应有候选 + 'A'，实际 {committed:?}"
        );
        assert!(out.next_state.buffer.is_empty());
        assert_eq!(out.next_state.page_len, 0);

        // 组词态：只提交已选前缀 + 字母，不消费剩余拼音候选。
        let mut compose = EditState::default();
        for ch in "nihao".chars() {
            let _ = compose.buffer.push(ch);
        }
        compose.cursor = 5;
        compose.in_compose = true;
        let _ = compose.compose_stack.push(2);
        let _ = compose.compose_text.push_str("你");
        let _ = compose.compose_text_lens.push(1);
        let out = step(
            &lex,
            &mem,
            &compose,
            InputEvent::Key {
                intent: KeyIntent::CommitChar('B'),
            },
        );
        let tx = out
            .host_tx
            .as_ref()
            .expect("组词态 CommitChar 必须产生宿主事务");
        assert_eq!(tx.commit_text.as_deref(), Some("你B"));
        assert!(!out.next_state.in_compose);
        assert!(out.next_state.buffer.is_empty());
    }

    /// 组词态按标点/配对符：提交已选前缀 + 标点并结束组词，不消费剩余音节候选（旧版 B-22）。
    #[test]
    fn compose_punctuation_commits_frozen_prefix() {
        let (lex, mem) = step_fixture();
        let mut compose = EditState::default();
        for ch in "nihao".chars() {
            let _ = compose.buffer.push(ch);
        }
        compose.cursor = 5;
        compose.in_compose = true;
        let _ = compose.compose_stack.push(2);
        let _ = compose.compose_text.push_str("你");
        let _ = compose.compose_text_lens.push(1);

        let out = step(
            &lex,
            &mem,
            &compose,
            InputEvent::Key {
                intent: KeyIntent::Char('，'),
            },
        );
        let tx = out.host_tx.as_ref().expect("组词态标点必须产生宿主事务");
        assert_eq!(tx.commit_text.as_deref(), Some("你，"));
        assert!(!out.next_state.in_compose);
        assert!(out.next_state.buffer.is_empty());

        let out2 = step(
            &lex,
            &mem,
            &compose,
            InputEvent::Key {
                intent: KeyIntent::PunctPair {
                    open: '（',
                    close: '）',
                    caret_delta: -1,
                },
            },
        );
        let tx2 = out2.host_tx.as_ref().expect("组词态配对符必须产生宿主事务");
        assert_eq!(tx2.commit_text.as_deref(), Some("你（）"));
        assert_eq!(tx2.caret_delta, -1);
        assert!(!out2.next_state.in_compose);
    }

    #[test]
    fn prop_in_compose_state_machine_invariants_hold_under_random_key_sequences() {
        struct Lcg(u64);
        impl Lcg {
            fn next_u64(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                self.0
            }
            fn pick(&mut self, n: usize) -> usize {
                (self.next_u64() % (n as u64)) as usize
            }
        }

        let mut lex = MockLexicon::new().with_full_dict_ready();
        for i in 0..35u32 {
            let ch = char::from_u32(0x4E00 + i).unwrap().to_string();
            lex.add_sys("you", &ch, 4000 - i * 10);
        }
        for i in 0..20u32 {
            let ch = char::from_u32(0x5000 + i).unwrap().to_string();
            lex.add_sys("qian", &ch, 3900 - i * 10);
            let ch2 = char::from_u32(0x5100 + i).unwrap().to_string();
            lex.add_sys("ji", &ch2, 3800 - i * 10);
            let ch3 = char::from_u32(0x5200 + i).unwrap().to_string();
            lex.add_sys("shen", &ch3, 3700 - i * 10);
        }
        lex.add_sys("youqian", "有钱", 3500);
        lex.add_sys("jishen", "跻身", 3400);
        let mem = MockMemory::new();

        let assert_state_invariants = |st: &EditState, trial: usize, step_idx: usize| {
            assert!(
                usize::from(st.cursor) <= st.buffer.len(),
                "trial={trial} step={step_idx}: cursor 越界 {} > {}",
                st.cursor,
                st.buffer.len()
            );
            assert_eq!(
                st.compose_text_lens.len(),
                st.compose_stack.len(),
                "trial={trial} step={step_idx}: compose_text_lens 与 compose_stack 长度不一致"
            );
            let lens_sum: usize = st.compose_text_lens.iter().map(|&n| usize::from(n)).sum();
            assert_eq!(
                st.compose_text.chars().count(),
                lens_sum,
                "trial={trial} step={step_idx}: compose_text 字符数与 compose_text_lens 之和不一致"
            );
            if st.in_compose {
                let frozen: usize = st.compose_stack.iter().map(|&n| usize::from(n)).sum();
                assert!(
                    frozen <= st.buffer.len(),
                    "trial={trial} step={step_idx}: frozen={frozen} > buf_len={}",
                    st.buffer.len()
                );
                assert!(
                    usize::from(st.cursor) >= frozen,
                    "trial={trial} step={step_idx}: 组词态 cursor={} 侵入已冻结前缀 frozen={frozen}",
                    st.cursor
                );
                if !st.compose_stack.is_empty() {
                    assert!(
                        frozen < st.buffer.len(),
                        "trial={trial} step={step_idx}: 组词态不应残留空后缀 frozen={frozen} == buf_len={}",
                        st.buffer.len()
                    );
                }
            } else {
                assert!(
                    st.compose_stack.is_empty()
                        && st.compose_text.is_empty()
                        && st.compose_text_lens.is_empty(),
                    "trial={trial} step={step_idx}: 非组词态必须清空组词栈与文本"
                );
            }
        };

        let mut lcg = Lcg(0x5A17_2026_1225);
        for trial in 0..150 {
            let mut st = EditState::default();
            for ch in "youqianjishen".chars() {
                let out = step(
                    &lex,
                    &mem,
                    &st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                );
                st = out.next_state;
            }
            // 通过部分选段进入组词态（选第 1 页或第 2 页的单字）
            let pages = lcg.pick(4);
            for _ in 0..pages {
                st = step(
                    &lex,
                    &mem,
                    &st,
                    InputEvent::Key {
                        intent: KeyIntent::PageNext,
                    },
                )
                .next_state;
            }
            let slot = (lcg.pick(usize::from(st.page_len.max(1))) + 1) as u8;
            st = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::SelectDigit(slot),
                },
            )
            .next_state;
            assert_state_invariants(&st, trial, 0);

            for step_idx in 1..=25 {
                let prev_compose = st.in_compose;
                let prev_prefix = st.compose_text.as_str().to_string();
                let intent_kind = lcg.pick(18);
                let event = match intent_kind {
                    0 => InputEvent::Key {
                        intent: KeyIntent::MoveLeft,
                    },
                    1 => InputEvent::Key {
                        intent: KeyIntent::MoveRight,
                    },
                    2 => InputEvent::Key {
                        intent: KeyIntent::MoveHome,
                    },
                    3 => InputEvent::Key {
                        intent: KeyIntent::MoveEnd,
                    },
                    4 => InputEvent::Key {
                        intent: KeyIntent::MoveSyllableLeft,
                    },
                    5 => InputEvent::Key {
                        intent: KeyIntent::MoveSyllableRight,
                    },
                    6 => InputEvent::PreeditTap {
                        rev: st.view_rev,
                        grapheme_index: lcg.pick(st.buffer.len() + 2) as u16,
                    },
                    7 => InputEvent::Key {
                        intent: KeyIntent::Delete,
                    },
                    8 => InputEvent::Key {
                        intent: KeyIntent::Backspace,
                    },
                    9 => InputEvent::Key {
                        intent: KeyIntent::BackspaceSyllable,
                    },
                    10 => InputEvent::Key {
                        intent: KeyIntent::PageNext,
                    },
                    11 => InputEvent::Key {
                        intent: KeyIntent::PagePrev,
                    },
                    12 => InputEvent::Key {
                        intent: KeyIntent::SelectDigit((lcg.pick(7) + 1) as u8),
                    },
                    13 => InputEvent::Key {
                        intent: KeyIntent::Char('a'),
                    },
                    14 => InputEvent::Key {
                        intent: KeyIntent::CommitChar('X'),
                    },
                    15 => InputEvent::Key {
                        intent: KeyIntent::SelectEdgeLeft,
                    },
                    16 => InputEvent::Key {
                        intent: KeyIntent::SelectEdgeRight,
                    },
                    _ => InputEvent::Key {
                        intent: KeyIntent::CommitRaw,
                    },
                };
                let out = step(&lex, &mem, &st, event.clone());
                if prev_compose && !prev_prefix.is_empty() {
                    match event {
                        InputEvent::Key {
                            intent: KeyIntent::CommitChar('X'),
                        } => {
                            let committed = out
                                .host_tx
                                .as_ref()
                                .and_then(|tx| tx.commit_text.as_deref())
                                .unwrap_or("");
                            assert_eq!(
                                committed,
                                format!("{prev_prefix}X"),
                                "trial={trial} step={step_idx}: CommitChar 必须保留已冻结前缀"
                            );
                        }
                        InputEvent::Key {
                            intent: KeyIntent::SelectEdgeLeft | KeyIntent::SelectEdgeRight,
                        } => {
                            if let Some(committed) = out
                                .host_tx
                                .as_ref()
                                .and_then(|tx| tx.commit_text.as_deref())
                            {
                                assert!(
                                    committed.starts_with(&prev_prefix),
                                    "trial={trial} step={step_idx}: SelectEdge 不得丢弃已冻结前缀 {prev_prefix:?}，实际={committed:?}"
                                );
                            }
                        }
                        _ => {}
                    }
                }
                st = out.next_state;
                assert_state_invariants(&st, trial, step_idx);
                if st.buffer.is_empty() {
                    break;
                }
            }
        }
    }
}
