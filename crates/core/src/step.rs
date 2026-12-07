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

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use dict::{LexiconEntry, LexiconSnapshot, Sha256, sha256_trunc128};
use protocol::{
    BUFFER_CAPACITY, Badges, CandidateItem, CandidateKind, CandidateOpKind, EditState, GridSpec,
    Hash128, HostTransaction, InputEvent, InputLattice, KeyIntent, KeyVerdict, LogProb,
    MemoryDelta, ModeBits, Orientation, Preedit, PresentationModel, Provenance,
    ROLLING_CJK_CAPACITY, RankKey, SpecialMode, StepOutput,
};

use crate::classify::{ClassifyConfig, ClassifyKeyEvent, classify_ref_impl};
use crate::memory::MemoryView;

/// 默认逻辑页大小（与既有引擎 `Engine::new().page_size = 7` 对齐）。
const DEFAULT_PAGE_SIZE: usize = 7;
/// 候选池确定性上限（有界计算，兼顾性能与 Kani 有界验证）。
const MAX_CANDIDATE_POOL: usize = 64;
/// K4 溢出最长前缀探测上限（覆盖绝大多数多音节词条并保证确定性有界耗时）。
const OVERFLOW_PREFIX_MAX_SCAN: usize = 32;

/// 整数排序分数基线（1/1024 nat 标度，零浮点）。
const SCORE_USER_PHRASE: LogProb = 260_000;
const SCORE_BUILTIN_PHRASE: LogProb = 210_000;
const SCORE_EXACT_COMMON: LogProb = 180_000;
const SCORE_EXACT_SYSTEM: LogProb = 140_000;
const SCORE_EXACT_DOMAIN: LogProb = 135_000;
const SCORE_SHORT_COMMON: LogProb = 115_000;
const SCORE_SHORT_SYSTEM: LogProb = 95_000;
const SCORE_SHORT_DOMAIN: LogProb = 92_000;
const SCORE_PREFIX_COMMON: LogProb = 75_000;
const SCORE_PREFIX_SYSTEM: LogProb = 55_000;
const SCORE_PREFIX_DOMAIN: LogProb = 52_000;
const SCORE_TRAD: LogProb = 145_000;
const SCORE_PIN_BONUS: LogProb = 500_000;
const SCORE_DEMOTE_PENALTY: LogProb = -500_000;

/// 内部解码候选记录（供 `step` 排序与提交元数据使用）。
#[derive(Clone, Debug, PartialEq, Eq)]
struct DecodedCandidate {
    text: String,
    comment: Option<String>,
    kind: CandidateKind,
    rank: RankKey,
    learnable: bool,
}

/// 计算 `EditState` 的确定性 64 位状态哈希（域分离 SHA-256 截断前 8 字节，零 `RandomState`）。
pub fn edit_state_hash(state: &EditState) -> u64 {
    let mut h = Sha256::new();
    h.update(b"taishen.edit_state.v1");
    h.update(&(state.buffer.len() as u32).to_le_bytes());
    for &ch in &state.buffer {
        h.update(&(ch as u32).to_le_bytes());
    }
    h.update(&[state.cursor]);
    h.update(&(state.compose_stack.len() as u32).to_le_bytes());
    h.update(&state.compose_stack);
    h.update(&state.mode.0.to_le_bytes());
    let special_byte = match state.special {
        SpecialMode::None => 0u8,
        SpecialMode::Calculator => 1u8,
        SpecialMode::NumberUpper => 2u8,
        SpecialMode::Unicode => 3u8,
    };
    h.update(&[
        special_byte,
        u8::from(state.semicolon_active),
        u8::from(state.in_compose),
        state.page_len,
        u8::from(state.punct.double_quote_open),
        u8::from(state.punct.single_quote_open),
        u8::from(state.punct.after_digit),
    ]);
    h.update(&(state.rolling_cjk.len() as u32).to_le_bytes());
    for &ch in &state.rolling_cjk {
        h.update(&(ch as u32).to_le_bytes());
    }
    h.update(&state.page_cursor.to_le_bytes());
    h.update(&state.memory_epoch.to_le_bytes());
    h.update(&state.view_rev.to_le_bytes());
    h.update(&state.last_ts_ms.to_le_bytes());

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
pub fn step_key(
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
    // 防御性钳制输入光标，保证状态转移永不越界。
    let initial_buf_len = next.buffer.len() as u8;
    if next.cursor > initial_buf_len {
        next.cursor = initial_buf_len;
    }

    let mut host_tx: Option<HostTransaction> = None;
    let mut memory_deltas: Vec<MemoryDelta> = Vec::new();
    let mut epoch_bump: u32 = 0;
    let mut bump_view_rev = true;
    let mut composition_boundary = false;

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
                next.punct.after_digit = before
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_digit());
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
                let clamped = usize::from(grapheme_index).min(next.buffer.len()) as u8;
                next.cursor = clamped;
                if !next.buffer.is_empty() {
                    host_tx = Some(preedit_only_tx(&next));
                }
            }
        }
        InputEvent::CandidateOp { rev, index, op } => {
            if rev != state.view_rev || is_secure {
                // 过期修订号或安全框一律丢弃（§3.1 / N11）
                bump_view_rev = false;
            } else {
                let cands = query_candidates(dict, memory, &next);
                let page_start = usize::from(next.page_cursor) * DEFAULT_PAGE_SIZE;
                let abs_idx = page_start.saturating_add(usize::from(index));
                if let Some(cand) = cands.get(abs_idx) {
                    match op {
                        CandidateOpKind::Click => {
                            commit_decoded_candidate(
                                dict,
                                &mut next,
                                cand,
                                &mut host_tx,
                                &mut memory_deltas,
                            );
                            composition_boundary = true;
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
        InputEvent::LatticeInput(lattice) => {
            if is_secure {
                bump_view_rev = false;
            } else {
                let text = flatten_lattice(&lattice);
                if !text.is_empty() {
                    let had_buf = !next.buffer.is_empty();
                    clear_transient_buffer(&mut next);
                    append_rolling_cjk(&mut next, &text);
                    update_punct_from_text(&mut next.punct, &text);
                    composition_boundary = true;
                    host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: Some(text),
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
            } else {
                handle_key_intent(
                    dict,
                    memory,
                    &mut next,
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

    // 重算特殊模式标志并更新组合边界 epoch（N9）
    next.special = detect_special_mode(&next.buffer);
    if next.buffer.is_empty() {
        next.in_compose = false;
        next.compose_stack.clear();
        next.semicolon_active = false;
        next.page_cursor = 0;
        next.cursor = 0;
        if composition_boundary || !was_empty {
            next.memory_epoch = memory.epoch();
        }
    } else if composition_boundary {
        next.memory_epoch = memory.epoch();
    }

    // N11 硬保险：安全模式下彻底清空一切记忆增量
    if next.mode.contains(ModeBits::SECURE) {
        memory_deltas.clear();
    }

    // 重新计算当前候选并构建一维逻辑页 PresentationModel（§3.6）
    let all_cands = if next.mode.contains(ModeBits::SECURE) || next.buffer.is_empty() {
        Vec::new()
    } else {
        query_candidates(dict, memory, &next)
    };

    let total_pages = if all_cands.is_empty() {
        0usize
    } else {
        all_cands.len().div_ceil(DEFAULT_PAGE_SIZE)
    };
    if total_pages == 0 {
        next.page_cursor = 0;
    } else {
        let max_page = (total_pages - 1).min(usize::from(u16::MAX)) as u16;
        if next.page_cursor > max_page {
            next.page_cursor = max_page;
        }
    }

    let page_start = usize::from(next.page_cursor) * DEFAULT_PAGE_SIZE;
    let page_end = page_start
        .saturating_add(DEFAULT_PAGE_SIZE)
        .min(all_cands.len());
    let page_slice = if page_start < page_end {
        &all_cands[page_start..page_end]
    } else {
        &[]
    };

    next.page_len = page_slice.len().min(10) as u8;
    if bump_view_rev {
        next.view_rev = state.view_rev.saturating_add(1);
    }

    let items: Vec<CandidateItem> = page_slice
        .iter()
        .enumerate()
        .map(|(i, c)| CandidateItem {
            text: c.text.clone(),
            comment: c.comment.clone(),
            label: format!("{}.", (i + 1) % 10),
            kind: c.kind,
        })
        .collect();

    let preedit = if next.buffer.is_empty() {
        None
    } else {
        Some(Preedit {
            text: next.buffer.iter().collect(),
            caret_grapheme: u16::from(next.cursor),
        })
    };

    let view = PresentationModel {
        revision: next.view_rev,
        preedit,
        items,
        highlight: 0,
        grid: GridSpec {
            orientation: Orientation::Horizontal,
            expanded: false,
            page_size: DEFAULT_PAGE_SIZE as u8,
            page_index: next.page_cursor,
            digit_slots: 0..usize::from(next.page_len),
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
        config: [0u8; 16],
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
fn handle_key_intent(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    intent: KeyIntent,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    match intent {
        KeyIntent::Char(ch) => {
            handle_char_key(
                dict,
                memory,
                state,
                ch,
                host_tx,
                memory_deltas,
                composition_boundary,
            );
        }
        KeyIntent::Backspace => {
            if state.in_compose && !state.compose_stack.is_empty() {
                state.compose_stack.pop();
                if state.compose_stack.is_empty() {
                    state.in_compose = false;
                }
                state.page_cursor = 0;
                *host_tx = Some(preedit_only_tx(state));
            } else if state.cursor > 0 && !state.buffer.is_empty() {
                let remove_idx = usize::from(state.cursor - 1);
                remove_buffer_char(state, remove_idx);
                state.cursor -= 1;
                state.page_cursor = 0;
                if state.buffer.is_empty() {
                    *composition_boundary = true;
                }
                *host_tx = Some(preedit_only_tx(state));
            }
        }
        KeyIntent::Delete => {
            let idx = usize::from(state.cursor);
            if idx < state.buffer.len() {
                remove_buffer_char(state, idx);
                state.page_cursor = 0;
                if state.buffer.is_empty() {
                    *composition_boundary = true;
                }
                *host_tx = Some(preedit_only_tx(state));
            }
        }
        KeyIntent::MoveLeft => {
            state.cursor = state.cursor.saturating_sub(1);
            if !state.buffer.is_empty() {
                *host_tx = Some(preedit_only_tx(state));
            }
        }
        KeyIntent::MoveRight => {
            let max_cur = state.buffer.len() as u8;
            if state.cursor < max_cur {
                state.cursor += 1;
            }
            if !state.buffer.is_empty() {
                *host_tx = Some(preedit_only_tx(state));
            }
        }
        KeyIntent::MoveHome => {
            state.cursor = 0;
            if !state.buffer.is_empty() {
                *host_tx = Some(preedit_only_tx(state));
            }
        }
        KeyIntent::MoveEnd => {
            state.cursor = state.buffer.len() as u8;
            if !state.buffer.is_empty() {
                *host_tx = Some(preedit_only_tx(state));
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
                0,
                host_tx,
                memory_deltas,
                composition_boundary,
            );
        }
        KeyIntent::SelectEdgeLeft | KeyIntent::SelectEdgeRight => {
            let cands = query_candidates(dict, memory, state);
            let page_start = usize::from(state.page_cursor) * DEFAULT_PAGE_SIZE;
            if let Some(first_cand) = cands.get(page_start) {
                let picked = if intent == KeyIntent::SelectEdgeLeft {
                    first_cand.text.chars().next()
                } else {
                    first_cand.text.chars().next_back()
                };
                if let Some(ch) = picked {
                    let committed = ch.to_string();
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
            let cands = query_candidates(dict, memory, state);
            let page_start = usize::from(state.page_cursor) * DEFAULT_PAGE_SIZE;
            if let Some(cand) = cands.get(page_start) {
                memory_deltas.push(MemoryDelta::DeleteUserWord {
                    word: cand.text.clone(),
                });
            }
        }
        KeyIntent::CommitRaw => {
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

fn handle_char_key(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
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
    if should_insert_into_buffer(state, ch) {
        let mut overflow_commit: Option<String> = None;

        // K4 确定性缓冲区溢出语义：buffer 满（128）时原子自动上屏已确定最前段并腾出空间
        if state.buffer.len() >= BUFFER_CAPACITY {
            let committed = overflow_commit_leading_segment(dict, memory, state, memory_deltas);
            if !committed.is_empty() {
                overflow_commit = Some(committed);
            }
        }

        // 若新字母进入且原先处于组词态（非溢出留存），退出组词态重算
        if ch.is_ascii_alphabetic() && state.in_compose && overflow_commit.is_none() {
            state.in_compose = false;
            state.compose_stack.clear();
        }

        let insert_pos = usize::from(state.cursor).min(state.buffer.len());
        insert_buffer_char(state, insert_pos, ch);
        state.cursor = (insert_pos + 1) as u8;
        state.page_cursor = 0;

        *host_tx = Some(HostTransaction {
            delete_before_caret: 0,
            commit_text: overflow_commit,
            preedit: Some(Preedit {
                text: state.buffer.iter().collect(),
                caret_grapheme: u16::from(state.cursor),
            }),
            caret_delta: 0,
        });
        return;
    }

    // 非缓冲字符（如中文标点/数字）：
    // - 缓冲为空：直接上屏该字符并维护标点 Mealy 子状态；
    // - 缓冲非空：原子提交首位候选（无候选则原串）+ 该字符，清空缓冲。
    let mut committed = String::new();
    let had_buf = !state.buffer.is_empty();
    if had_buf {
        let cands = query_candidates(dict, memory, state);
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

/// 判断字符 `ch` 在当前 `EditState` 下是否应写入 `buffer`。
fn should_insert_into_buffer(state: &EditState, ch: char) -> bool {
    if ch == ';' && state.semicolon_active {
        return true;
    }
    if ch == '\''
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
    if state.buffer.len() == 1 && state.buffer[0] == 'v' && ch.is_ascii_digit() {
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
    memory_deltas: &mut Vec<MemoryDelta>,
) -> String {
    if state.buffer.is_empty() {
        return String::new();
    }

    // 分支 A：组词栈已有确定的最前一段
    if state.in_compose && !state.compose_stack.is_empty() {
        let seg_len = usize::from(state.compose_stack[0]).clamp(1, state.buffer.len());
        let (committed, maybe_cand) =
            resolve_prefix_top1(dict, memory, state, &state.buffer[..seg_len]);
        if let Some(cand) = maybe_cand {
            emit_commit_memory_deltas(dict, state, &cand, memory_deltas);
        }
        append_rolling_cjk(state, &committed);
        update_punct_from_text(&mut state.punct, &committed);

        shift_left_buffer(state, seg_len);
        state.cursor = state.cursor.saturating_sub(seg_len as u8);
        remove_compose_stack_head(state);
        if state.compose_stack.is_empty() {
            state.in_compose = false;
        }
        return committed;
    }

    // 分支 B：无已冻结组词段 → 取首选候选覆盖的最长前缀
    let (consumed_len, committed, maybe_cand) = select_longest_covered_prefix(dict, memory, state);
    if let Some(cand) = maybe_cand {
        emit_commit_memory_deltas(dict, state, &cand, memory_deltas);
    }
    append_rolling_cjk(state, &committed);
    update_punct_from_text(&mut state.punct, &committed);

    shift_left_buffer(state, consumed_len);
    state.cursor = state.cursor.saturating_sub(consumed_len as u8);
    state.in_compose = false;
    state.compose_stack.clear();
    committed
}

/// 查找 `state.buffer` 中被首选候选覆盖的最长前缀长度及其提交文本。
///
/// 保证与「在仅含 `&buffer[..consumed]` 的同上下文状态上手动执行 `Confirm`」逐字一致。
fn select_longest_covered_prefix(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
) -> (usize, String, Option<DecodedCandidate>) {
    let total_len = state.buffer.len();
    // 1. 若整串有首选候选，直接覆盖整串
    let full_cands = query_candidates_for_slice(dict, memory, &state.buffer, state);
    if let Some(top) = full_cands.into_iter().next() {
        return (total_len, top.text.clone(), Some(top));
    }

    // 2. 向下探测最长有候选前缀（优先精确/短语/简拼直接命中，其次前缀命中）
    let max_scan = total_len.saturating_sub(1).min(OVERFLOW_PREFIX_MAX_SCAN);
    let mut best_fallback: Option<(usize, DecodedCandidate)> = None;
    for prefix_len in (1..=max_scan).rev() {
        let slice = &state.buffer[..prefix_len];
        let cands = query_candidates_for_slice(dict, memory, slice, state);
        if let Some(top) = cands.into_iter().next() {
            // 优先直接命中（精确词/短语/特殊模式），保证“nihao...”切在“nihao”而非“niha”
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
    slice: &[char],
) -> (String, Option<DecodedCandidate>) {
    let cands = query_candidates_for_slice(dict, memory, slice, state);
    if let Some(top) = cands.into_iter().next() {
        (top.text.clone(), Some(top))
    } else {
        (slice.iter().collect(), None)
    }
}

fn select_page_candidate(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &mut EditState,
    page_slot: usize,
    host_tx: &mut Option<HostTransaction>,
    memory_deltas: &mut Vec<MemoryDelta>,
    composition_boundary: &mut bool,
) {
    let cands = query_candidates(dict, memory, state);
    let page_start = usize::from(state.page_cursor) * DEFAULT_PAGE_SIZE;
    let abs_idx = page_start.saturating_add(page_slot);
    if let Some(cand) = cands.get(abs_idx) {
        commit_decoded_candidate(dict, state, cand, host_tx, memory_deltas);
        *composition_boundary = true;
    }
}

fn commit_decoded_candidate(
    dict: &dyn LexiconSnapshot,
    state: &mut EditState,
    cand: &DecodedCandidate,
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
    cand: &DecodedCandidate,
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
) -> Vec<DecodedCandidate> {
    if state.buffer.is_empty() || state.mode.contains(ModeBits::SECURE) {
        return Vec::new();
    }
    let frozen_chars: usize = if state.in_compose {
        state
            .compose_stack
            .iter()
            .map(|&n| usize::from(n))
            .sum::<usize>()
            .min(state.buffer.len())
    } else {
        0
    };
    let active_slice = &state.buffer[frozen_chars..];
    if active_slice.is_empty() {
        return Vec::new();
    }
    query_candidates_for_slice(dict, memory, active_slice, state)
}

fn query_candidates_for_slice(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    slice: &[char],
    state: &EditState,
) -> Vec<DecodedCandidate> {
    if slice.is_empty() {
        return Vec::new();
    }

    // 1. 特殊输入模式（纯 `#![no_std]` 定点/查表求值）
    match detect_special_mode(slice) {
        SpecialMode::Unicode => return unicode_candidates(slice),
        SpecialMode::NumberUpper => return number_upper_candidates(slice),
        SpecialMode::Calculator => return calculator_candidates(slice),
        SpecialMode::None => {}
    }

    let query = normalize_query_slice(slice);
    if query.is_empty() {
        return Vec::new();
    }

    // 使用 BTreeMap 按词去重并保留最高分，彻底避免 HashMap 随机迭代序（N5）。
    let mut best_by_word: BTreeMap<String, DecodedCandidate> = BTreeMap::new();
    let mut next_entry_id: u32 = 1;
    let prev_ctx = trailing_cjk_context_word(&state.rolling_cjk);

    let mut insert_cand = |best: &mut BTreeMap<String, DecodedCandidate>,
                           word: String,
                           base_score: LogProb,
                           freq: u32,
                           kind: CandidateKind,
                           learnable: bool| {
        if word.is_empty() {
            return;
        }
        let mut score = base_score.saturating_add(freq_log_bonus(freq));

        // 上下文加权（学习表 > 离线先验 > Bigram，全整数标度）
        if !prev_ctx.is_empty() {
            if let Some((_, w)) = memory
                .learned_context(&prev_ctx)
                .iter()
                .find(|(next_w, _)| next_w == &word)
            {
                score = score.saturating_add((*w as i32).min(32).saturating_mul(1_536));
            } else if let Some((_, w)) = memory
                .context_prior(&prev_ctx)
                .iter()
                .find(|(next_w, _)| next_w == &word)
            {
                score = score.saturating_add((*w as i32).min(20).saturating_mul(1_024));
            }
            let bg = dict.bigram_score(&prev_ctx, &word);
            if bg > 0 {
                score = score.saturating_add(freq_log_bonus(bg));
            }
        }

        // 领域运行期热度（只读快照，N9）
        if let Some(dom_id) = dict.word_domain(&word) {
            let heat = memory.domain_heat(dom_id).clamp(0, 64) as i32;
            score = score.saturating_add(heat.saturating_mul(256));
        }

        // N10：置顶/降权尊重用户显式优先
        if memory.is_pinned_for(&query, &word) {
            score = score.saturating_add(SCORE_PIN_BONUS);
        } else if memory.is_demoted_for(&query, &word) {
            score = score.saturating_add(SCORE_DEMOTE_PENALTY);
        }

        let char_len = word.chars().count().min(usize::from(u8::MAX)) as u8;
        let cand = DecodedCandidate {
            text: word.clone(),
            comment: None,
            kind,
            rank: RankKey {
                score,
                len: char_len,
                entry_id: next_entry_id,
            },
            learnable,
        };
        next_entry_id = next_entry_id.saturating_add(1);

        match best.get(&word) {
            Some(existing) if existing.rank <= cand.rank => {}
            _ => {
                best.insert(word, cand);
            }
        }
    };

    // 2. 快捷短语精确匹配
    if let Some(phrase) = memory.lookup_phrase(&query) {
        let base = if memory.is_user_phrase(&query) {
            SCORE_USER_PHRASE
        } else {
            SCORE_BUILTIN_PHRASE
        };
        insert_cand(
            &mut best_by_word,
            phrase.to_string(),
            base,
            0,
            CandidateKind::Phrase,
            false,
        );
    }

    let mut scratch: Vec<LexiconEntry> = Vec::new();

    // 3. 繁体优先词库（繁体模式开启时）
    if state.mode.contains(ModeBits::TRADITIONAL) {
        scratch.clear();
        dict.lookup_trad(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_TRAD,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }
    }

    // 4. 完整拼音精确命中：常用 → 系统 → 领域
    scratch.clear();
    dict.lookup_common_full(&query, &mut scratch);
    for e in scratch.iter().take(MAX_CANDIDATE_POOL) {
        insert_cand(
            &mut best_by_word,
            e.word.clone(),
            SCORE_EXACT_COMMON,
            e.freq,
            CandidateKind::Normal,
            true,
        );
    }

    scratch.clear();
    dict.lookup_full(&query, &mut scratch);
    for e in scratch.iter().take(MAX_CANDIDATE_POOL) {
        insert_cand(
            &mut best_by_word,
            e.word.clone(),
            SCORE_EXACT_SYSTEM,
            e.freq,
            CandidateKind::Normal,
            true,
        );
    }

    scratch.clear();
    dict.lookup_domain_full(&query, &mut scratch);
    for e in scratch.iter().take(MAX_CANDIDATE_POOL) {
        insert_cand(
            &mut best_by_word,
            e.word.clone(),
            SCORE_EXACT_DOMAIN,
            e.freq,
            CandidateKind::Normal,
            true,
        );
    }

    // 5. 声母简拼命中
    if query.len() >= 2 && query.bytes().all(|b| b.is_ascii_lowercase()) {
        scratch.clear();
        dict.lookup_common_short_full(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 2) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_SHORT_COMMON,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }

        scratch.clear();
        dict.lookup_common_short(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 2) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_SHORT_COMMON - 2_048,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }

        scratch.clear();
        dict.lookup_short_full(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 2) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_SHORT_SYSTEM,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }

        scratch.clear();
        dict.lookup_short(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 2) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_SHORT_SYSTEM - 2_048,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }

        scratch.clear();
        dict.lookup_domain_exact_short(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 2) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_SHORT_DOMAIN,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }
    }

    // 6. 前缀扩展（仅当精确+简拼池不足时补充）
    if best_by_word.len() < DEFAULT_PAGE_SIZE * 2 {
        scratch.clear();
        dict.lookup_common_prefix(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 2) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_PREFIX_COMMON,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }

        scratch.clear();
        dict.lookup_prefix(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 2) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_PREFIX_SYSTEM,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }

        scratch.clear();
        dict.lookup_domain_prefix(&query, &mut scratch);
        for e in scratch.iter().take(MAX_CANDIDATE_POOL / 4) {
            insert_cand(
                &mut best_by_word,
                e.word.clone(),
                SCORE_PREFIX_DOMAIN,
                e.freq,
                CandidateKind::Normal,
                true,
            );
        }
    }

    let mut ranked: Vec<DecodedCandidate> = best_by_word.into_values().collect();
    ranked.sort_by_key(|a| a.rank);
    ranked.truncate(MAX_CANDIDATE_POOL);
    ranked
}

/// 纯整数近似 `log2(freq + 1) * 1024`（零浮点，严格单调）。
#[inline]
fn freq_log_bonus(freq: u32) -> LogProb {
    if freq == 0 {
        return 0;
    }
    let msb = 31u32.saturating_sub(freq.leading_zeros());
    let frac = if msb >= 8 {
        ((freq >> (msb - 8)) & 0xFF) * 4
    } else {
        ((freq << (8 - msb)) & 0xFF) * 4
    };
    (msb.saturating_mul(1024).saturating_add(frac)) as LogProb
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
    buf.first().copied() == Some('c')
        && (ch.is_ascii_digit()
            || matches!(ch, '+' | '-' | '*' | '/' | '(' | ')' | '%' | '^' | '.'))
}

fn is_number_continuation(buf: &[char], ch: char) -> bool {
    buf.first().copied() == Some('R') && (ch.is_ascii_digit() || ch == '.')
}

fn is_unicode_continuation(buf: &[char], ch: char) -> bool {
    buf.first().copied() == Some('U') && ch.is_ascii_hexdigit()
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

fn unicode_candidates(slice: &[char]) -> Vec<DecodedCandidate> {
    let hex: String = slice[1..].iter().collect();
    let Ok(cp) = u32::from_str_radix(&hex, 16) else {
        return Vec::new();
    };
    let Some(ch) = char::from_u32(cp) else {
        return Vec::new();
    };
    vec![DecodedCandidate {
        text: ch.to_string(),
        comment: Some(format!("U+{cp:04X}")),
        kind: CandidateKind::Symbol,
        rank: RankKey {
            score: SCORE_USER_PHRASE,
            len: 1,
            entry_id: 1,
        },
        learnable: false,
    }]
}

fn number_upper_candidates(slice: &[char]) -> Vec<DecodedCandidate> {
    let digits: String = slice[1..].iter().collect();
    if digits.is_empty() {
        return Vec::new();
    }
    const UPPER_DIGITS: [char; 10] = ['零', '壹', '贰', '叁', '肆', '伍', '陆', '柒', '捌', '玖'];
    let mut simple = String::new();
    for ch in digits.chars() {
        if let Some(d) = ch.to_digit(10) {
            simple.push(UPPER_DIGITS[d as usize]);
        } else if ch == '.' {
            simple.push('点');
        }
    }
    if simple.is_empty() {
        return Vec::new();
    }
    let char_len = simple.chars().count().min(usize::from(u8::MAX)) as u8;
    vec![DecodedCandidate {
        text: simple,
        comment: None,
        kind: CandidateKind::Normal,
        rank: RankKey {
            score: SCORE_USER_PHRASE,
            len: char_len,
            entry_id: 1,
        },
        learnable: false,
    }]
}

/// 纯 `#![no_std]` 定点算术求值器（标度 10_000，零浮点、有界递归深度 ≤ 16）。
fn calculator_candidates(slice: &[char]) -> Vec<DecodedCandidate> {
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
    let char_len = formatted.chars().count().min(usize::from(u8::MAX)) as u8;
    vec![DecodedCandidate {
        text: formatted,
        comment: None,
        kind: CandidateKind::Calculator,
        rank: RankKey {
            score: SCORE_USER_PHRASE,
            len: char_len,
            entry_id: 1,
        },
        learnable: false,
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
    let mut lhs = parse_unary(expr, pos, depth + 1)?;
    while *pos < expr.len() {
        match expr[*pos] {
            b'*' => {
                *pos += 1;
                let rhs = parse_unary(expr, pos, depth + 1)?;
                lhs = lhs.checked_mul(rhs)?.checked_div(CALC_SCALE)?;
            }
            b'/' => {
                *pos += 1;
                let rhs = parse_unary(expr, pos, depth + 1)?;
                if rhs == 0 {
                    return None;
                }
                lhs = lhs.checked_mul(CALC_SCALE)?.checked_div(rhs)?;
            }
            _ => break,
        }
    }
    Some(lhs)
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
    state.compose_stack.clear();
    state.in_compose = false;
    state.special = SpecialMode::None;
    state.semicolon_active = false;
    state.page_cursor = 0;
    state.page_len = 0;
}

fn preedit_only_tx(state: &EditState) -> HostTransaction {
    HostTransaction {
        delete_before_caret: 0,
        commit_text: None,
        preedit: Some(Preedit {
            text: state.buffer.iter().collect(),
            caret_grapheme: u16::from(state.cursor),
        }),
        caret_delta: 0,
    }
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
    let stack = &mut state.compose_stack;
    if stack.is_empty() {
        return;
    }
    for i in 0..(stack.len() - 1) {
        stack[i] = stack[i + 1];
    }
    let _ = stack.pop();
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
