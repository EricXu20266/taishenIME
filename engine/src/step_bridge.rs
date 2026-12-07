//! S1-5 `Engine` ⇄ `protocol::EditState` / `StepOutput` 状态桥接与统一 `step` 入口。
//!
//! 职责：
//! - 将 `Engine` 的会话瞬时态持续同步至权威 `protocol::EditState`（K1/K2/K4 字段，≤ 2KB）；
//! - 实现 K4 确定性 128 字符缓冲区溢出语义（自动原子上屏已确定最前段并腾出空间）；
//! - 将 `process_key` 一族收拢为统一 [`Engine::step`] 与同源吞键入口 [`Engine::step_key`]
//!   （N7：`classify_ref` ≡ `step_key.verdict`）；
//! - 在 `Engine::step` 内绑定 `InputEvent::Tick` 逻辑时钟（N9）、维护 `view_rev` 过期丢弃、
//!   收集 `MemoryDelta` 并强守 N11 `ModeBits::SECURE` 零学习边界。
//!
//! 注：本桥接模块属于 S1-5 过渡载体，将在 S1-6 删除 `Engine` 结构体并切换宿主至
//! `crates/runtime` 时随旧 `Engine` 一并退役。

use runtime::protocol::{
    BUFFER_CAPACITY, Badges, COMPOSE_STACK_CAPACITY, CandidateItem, CandidateKind, CandidateOpKind,
    EditState, GridSpec, HostTransaction, InputEvent, InputLattice, KeyIntent, KeyVerdict,
    MemoryDelta, ModeBits, Orientation, Outcome, Preedit, PresentationModel, ROLLING_CJK_CAPACITY,
    SpecialMode, StepOutput,
};
use runtime::{ClassifyConfig, ClassifyKeyEvent, classify_ref, edit_state_hash};

use crate::{Engine, Source, reason};

impl Engine {
    /// 读取与引擎实时同步的权威 `protocol::EditState`（N4 ≤ 2KB）。
    pub fn edit_state(&self) -> &EditState {
        &self.edit_state
    }

    /// 取出并清空最近一次 K4 缓冲区溢出自动上屏的文本段（供 `step` 原子写入 `HostTransaction`）。
    pub fn take_overflow_commit(&mut self) -> Option<String> {
        self.pending_overflow_commit.take()
    }

    /// 构建当前引擎状态的统一 `Outcome` 快照（供 S0-4 ③ 事件流录制与差分裁判比对）。
    pub fn outcome_snapshot(&self, commit: Option<String>) -> Outcome {
        let view = self.build_presentation_model();
        Outcome {
            composition: view.preedit,
            commit,
            candidates: view.items,
            grid: view.grid,
        }
    }

    /// 将 `Engine` 当前会话态投影同步到 `self.edit_state`（维护 K1/K2/K4 全部不变量）。
    pub(crate) fn sync_edit_state(&mut self) {
        self.edit_state.buffer.clear();
        for ch in self.raw_input.chars().take(BUFFER_CAPACITY) {
            let _ = self.edit_state.buffer.push(ch);
        }
        let max_cur = self.edit_state.buffer.len();
        self.edit_state.cursor = self.cursor.min(max_cur) as u8;

        self.edit_state.compose_stack.clear();
        if self.compose_active {
            for seg_py in self.compose_seg_pinyins.iter().take(COMPOSE_STACK_CAPACITY) {
                let len = seg_py.chars().count().min(usize::from(u8::MAX)) as u8;
                let _ = self.edit_state.compose_stack.push(len);
            }
        }

        self.edit_state.mode.set(ModeBits::ASCII, self.ascii_mode);
        self.edit_state
            .mode
            .set(ModeBits::ASCII_PUNCT, self.ascii_punct);
        self.edit_state
            .mode
            .set(ModeBits::FULL_WIDTH, self.full_width_mode);
        self.edit_state
            .mode
            .set(ModeBits::TRADITIONAL, self.traditional_mode);
        self.edit_state
            .mode
            .set(ModeBits::VIM_APP, self.vim_app_mode);
        self.edit_state.mode.set(ModeBits::SECURE, self.secure_mode);

        self.edit_state.special = if self.is_calc_mode() {
            SpecialMode::Calculator
        } else if self.is_number_mode() {
            SpecialMode::NumberUpper
        } else if self.is_unicode_mode() {
            SpecialMode::Unicode
        } else {
            SpecialMode::None
        };

        self.edit_state.semicolon_active = self.semicolon_key_active();
        self.edit_state.in_compose = self.compose_active;
        self.edit_state.page_len = self.candidates.len().min(10) as u8;

        self.edit_state.rolling_cjk.clear();
        if !self.secure_mode && !self.is_context_timed_out() {
            let chars: Vec<char> = self.rolling_cjk_context.chars().collect();
            let start = chars.len().saturating_sub(ROLLING_CJK_CAPACITY);
            for &ch in &chars[start..] {
                let _ = self.edit_state.rolling_cjk.push(ch);
            }
        }

        self.edit_state.page_cursor = self.page.min(usize::from(u16::MAX)) as u16;
        if self.pinyin_buf.is_empty() {
            self.edit_state.memory_epoch = crate::dictionary::global_memory_epoch();
        }
    }

    /// 按全局索引计算带大小写与繁简转换的展示文本（与 `candidate_display` 严格同口径）。
    fn candidate_display_global(&self, abs_idx: usize) -> Option<String> {
        let word = self.all_candidates.get(abs_idx)?;
        let src = self.candidate_src.get(abs_idx).copied();
        if src == Some(Source::English) {
            Some(self.apply_cap(word))
        } else if self.traditional_mode && !crate::trad::is_traditional(word) {
            Some(crate::trad::to_traditional(word))
        } else {
            Some(word.clone())
        }
    }

    /// K4 确定性 128 字符缓冲区溢出处理：
    /// 当 `pinyin_buf` / `raw_input` 达到 `BUFFER_CAPACITY (128)` 且收到新字符时，
    /// 原子自动上屏已经确定的最前一段（优先组词栈已冻结首段，其次首选候选覆盖的最长前缀，
    /// 兜底首音节/首字符），从缓冲头部移除已消费字符并平移光标，确保永不丢键、永不 panic。
    pub(crate) fn commit_leading_overflow_segment(&mut self) {
        if self.pinyin_buf.is_empty() {
            return;
        }

        // 分支 A：增量组词态已有冻结最前段 → 原子上屏首段并回收对应前缀字符
        if self.compose_active && !self.compose_chars.is_empty() {
            let word = self.compose_chars.remove(0);
            let seg_py = if self.compose_seg_pinyins.is_empty() {
                String::new()
            } else {
                self.compose_seg_pinyins.remove(0)
            };
            let steps = if self.compose_seg_steps.is_empty() {
                1
            } else {
                self.compose_seg_steps.remove(0)
            };

            let consumed_bytes = if !seg_py.is_empty() {
                leading_bytes_matching_segment(&self.pinyin_buf, &seg_py)
            } else {
                first_char_byte_len(&self.pinyin_buf)
            };
            let consumed_bytes =
                consumed_bytes.clamp(first_char_byte_len(&self.pinyin_buf), self.pinyin_buf.len());

            self.drain_buffer_prefix(consumed_bytes);
            let drain_steps = steps.min(self.compose_syllables.len());
            self.compose_syllables.drain(..drain_steps);
            self.compose_idx = self.compose_idx.saturating_sub(drain_steps);
            if self.compose_chars.is_empty() && self.compose_idx == 0 && !self.compose_char_first {
                self.clear_compose_state();
            }

            let output = self.convert_output_trad(word.clone());
            self.record_overflow_commit(&seg_py, &word, &output, true);
            self.update_cap_state();
            return;
        }

        // 分支 B：非组词态 → 确保候选就绪，按首选覆盖前缀自动上屏
        if self.all_candidates.is_empty() {
            self.query_all();
        }
        let top_meta = self.candidate_meta.first().copied();
        let top_word = self.all_candidates.first().cloned();
        let top_display = self.candidate_display_global(0);
        let top_src = self.candidate_src.first().copied();

        if let (Some(word), Some(display)) = (top_word, top_display) {
            let consumed_syls = top_meta.map_or(0, |m| m.consumed_syllables as usize);
            let is_prefix_word = top_meta.is_some_and(|m| m.reasons & reason::PREFIX_WORD != 0);
            let is_partial = consumed_syls > 0 || is_prefix_word;

            if is_partial
                && !self.ascii_mode
                && let Some(syls) = self.split_compose_syllables()
            {
                let advance = if consumed_syls > 0 {
                    consumed_syls
                } else {
                    word.chars().count()
                };
                if advance >= 1 && advance < syls.len() {
                    let seg_py = syls[..advance].concat();
                    let consumed_bytes = leading_bytes_matching_segment(&self.pinyin_buf, &seg_py)
                        .clamp(first_char_byte_len(&self.pinyin_buf), self.pinyin_buf.len());
                    self.drain_buffer_prefix(consumed_bytes);
                    let learnable = is_overflow_learnable(top_src, self.ascii_mode);
                    self.record_overflow_commit(&seg_py, &word, &display, learnable);
                    self.clear_compose_state();
                    self.update_cap_state();
                    return;
                }
            }

            // 首选候选覆盖完整 128 字符缓冲 → 整段提交并清空缓冲，与溢出点手按空格逐字一致
            let full_py = self.pinyin_buf.clone();
            let learnable = is_overflow_learnable(top_src, self.ascii_mode)
                && top_src != Some(Source::Sentence);
            self.pinyin_buf.clear();
            self.raw_input.clear();
            self.cursor = 0;
            self.clear_compose_state();
            self.record_overflow_commit(&full_py, &word, &display, learnable);
            self.update_cap_state();
            return;
        }

        // 分支 C：无词库候选（空词库/不可解码串）→ 按首音节或首字符原样上屏腾出空间
        let consumed_bytes = self
            .split_syllables_lenient()
            .first()
            .map(|s| leading_bytes_matching_segment(&self.pinyin_buf, s))
            .unwrap_or_else(|| first_char_byte_len(&self.pinyin_buf))
            .clamp(first_char_byte_len(&self.pinyin_buf), self.pinyin_buf.len());
        let raw_prefix = self.raw_input[..consumed_bytes.min(self.raw_input.len())].to_string();
        self.drain_buffer_prefix(consumed_bytes);
        self.clear_compose_state();
        self.record_overflow_commit("", &raw_prefix, &raw_prefix, false);
        self.update_cap_state();
    }

    fn drain_buffer_prefix(&mut self, consumed_bytes: usize) {
        let py_cut = floor_char_boundary(&self.pinyin_buf, consumed_bytes);
        let raw_cut = floor_char_boundary(&self.raw_input, consumed_bytes);
        self.pinyin_buf.drain(..py_cut);
        self.raw_input.drain(..raw_cut);
        self.cursor = self
            .cursor
            .saturating_sub(py_cut)
            .min(self.pinyin_buf.len());
    }

    fn record_overflow_commit(&mut self, py: &str, word: &str, display: &str, learnable: bool) {
        if !self.secure_mode && !self.ascii_mode && !word.is_empty() {
            if learnable
                && !py.is_empty()
                && let Some(learn_py) = crate::dictionary::resolve_learn_pinyin(py, word)
            {
                crate::dictionary::learn(&learn_py, word);
                self.pending_memory_deltas.push(MemoryDelta::LearnWord {
                    word: word.to_string(),
                    weight: 1,
                });
            }
            let prev = self.effective_prev_word(None).unwrap_or("").to_string();
            if !prev.is_empty() && prev != word {
                self.learn_context_pair(&prev, word);
                self.pending_memory_deltas
                    .push(MemoryDelta::LearnContextPair {
                        prev,
                        next: word.to_string(),
                    });
            }
            self.last_committed = word.to_string();
            self.append_rolling_context(word);
            crate::dictionary::record_domain_hit(word);
        }
        update_punct_state_from_text(&mut self.edit_state.punct, display);
        match &mut self.pending_overflow_commit {
            Some(buf) => buf.push_str(display),
            None => self.pending_overflow_commit = Some(display.to_string()),
        }
    }

    /// 同源吞键裁决 + 引擎状态转移入口（N7：`classify_ref` ≡ `Engine::step_key.verdict`）。
    ///
    /// 严格先仅凭 `(cfg, self.edit_state(), key_event)` 调用 `core_engine::classify_ref`
    /// 得出吞键裁决，不查词库、不改状态；仅当 `EatAndStep` 且携带 `KeyIntent` 时执行 `step`。
    pub fn step_key(
        &mut self,
        cfg: &ClassifyConfig,
        key_event: ClassifyKeyEvent,
    ) -> (KeyVerdict, Option<StepOutput>) {
        self.sync_edit_state();
        let (verdict, intent) = classify_ref(cfg, &self.edit_state, key_event);
        match (verdict, intent) {
            (KeyVerdict::EatAndStep, Some(intent)) => {
                let out = self.step(InputEvent::Key { intent });
                (verdict, Some(out))
            }
            _ => (verdict, None),
        }
    }

    /// 统一状态转移入口（S1-5）：收敛 `process_key` / `select_candidate` / `backspace` /
    /// `page` / `move_cursor` / `delete_candidate` / `take_char` / `reset` 及上下文/时钟事件。
    pub fn step(&mut self, event: InputEvent) -> StepOutput {
        self.sync_edit_state();
        let tick_secs =
            (self.edit_state.last_ts_ms > 0).then_some((self.edit_state.last_ts_ms / 1000) as i64);
        crate::dictionary::with_tick_secs(tick_secs, || self.step_inner(event))
    }

    fn step_inner(&mut self, event: InputEvent) -> StepOutput {
        self.pending_memory_deltas.clear();
        self.pending_overflow_commit = None;

        let was_empty = self.pinyin_buf.is_empty();
        if was_empty {
            self.edit_state.memory_epoch = crate::dictionary::global_memory_epoch();
        }

        let mut host_tx: Option<HostTransaction> = None;
        let mut bump_view_rev = true;
        let mut composition_boundary = false;

        match event {
            InputEvent::Tick { at_ms } => {
                self.edit_state.last_ts_ms = at_ms;
                self.session_epoch = self.session_epoch.wrapping_add(1);
                bump_view_rev = false;
            }
            InputEvent::Focus { .. } => {
                let had_buf = !self.pinyin_buf.is_empty();
                self.reset();
                self.on_focus_changed();
                self.highlight = 0;
                self.session_epoch = self.session_epoch.wrapping_add(1);
                composition_boundary = true;
                if had_buf {
                    host_tx = Some(clear_preedit_tx());
                }
            }
            InputEvent::ContextUpdate(sig) => {
                self.secure_mode = sig.secure;
                self.session_epoch = self.session_epoch.wrapping_add(1);
                if sig.secure {
                    let had_buf = !self.pinyin_buf.is_empty();
                    self.reset();
                    self.clear_context();
                    self.highlight = 0;
                    composition_boundary = true;
                    if had_buf {
                        host_tx = Some(clear_preedit_tx());
                    }
                }
            }
            InputEvent::SurroundingSync { before, after: _ } => {
                if self.secure_mode {
                    // N11：安全框严禁保留周围文本
                    bump_view_rev = false;
                } else {
                    self.edit_state.punct.after_digit = before
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_digit());
                    if !before.is_empty() {
                        self.rolling_cjk_context.clear();
                        let tail = match before.rfind(is_sentence_end_punct) {
                            Some(idx) => {
                                &before
                                    [idx + before[idx..].chars().next().map_or(1, char::len_utf8)..]
                            }
                            None => &before,
                        };
                        self.append_rolling_context(tail);
                    }
                }
            }
            InputEvent::PreeditTap {
                rev,
                grapheme_index,
            } => {
                if rev != self.edit_state.view_rev || self.secure_mode {
                    bump_view_rev = false;
                } else {
                    self.cursor = usize::from(grapheme_index).min(self.pinyin_buf.len());
                    if !self.pinyin_buf.is_empty() {
                        host_tx = Some(self.preedit_tx());
                    }
                }
            }
            InputEvent::CandidateOp { rev, index, op } => {
                if rev != self.edit_state.view_rev || self.secure_mode {
                    bump_view_rev = false;
                } else {
                    let slot = usize::from(index);
                    match op {
                        CandidateOpKind::Click => {
                            self.step_select_slot(slot, &mut host_tx, &mut composition_boundary);
                        }
                        CandidateOpKind::Pin => {
                            if let Some(word) = self.candidate(slot).map(str::to_string) {
                                let scope = self.active_scope_key();
                                self.pin_word_for(&scope, &word);
                                self.pending_memory_deltas
                                    .push(MemoryDelta::PinWord { word });
                            }
                        }
                        CandidateOpKind::Demote => {
                            if let Some(word) = self.candidate(slot).map(str::to_string) {
                                let scope = self.active_scope_key();
                                self.demote_word_for(&scope, &word);
                                self.pending_memory_deltas
                                    .push(MemoryDelta::DemoteWord { word });
                            }
                        }
                        CandidateOpKind::Delete => {
                            if let Some(word) = self.candidate(slot).map(str::to_string)
                                && self.delete_candidate(slot)
                            {
                                self.pending_memory_deltas
                                    .push(MemoryDelta::DeleteUserWord { word });
                            }
                        }
                    }
                }
            }
            InputEvent::LatticeInput(lattice) => {
                if self.secure_mode {
                    bump_view_rev = false;
                } else {
                    let text = flatten_input_lattice(&lattice);
                    if !text.is_empty() {
                        let had_buf = !self.pinyin_buf.is_empty();
                        self.reset();
                        self.set_voice_candidate(&text);
                        if let Some(committed) = self.select_candidate(0) {
                            update_punct_state_from_text(&mut self.edit_state.punct, &committed);
                            composition_boundary = true;
                            host_tx = Some(HostTransaction {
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
                    }
                }
            }
            InputEvent::Touch { .. } => {
                bump_view_rev = false;
            }
            InputEvent::Key { intent } => {
                if self.secure_mode {
                    let had_buf = !self.pinyin_buf.is_empty();
                    self.reset();
                    self.clear_context();
                    self.highlight = 0;
                    composition_boundary = true;
                    if had_buf {
                        host_tx = Some(clear_preedit_tx());
                    }
                } else {
                    self.step_key_intent(intent, &mut host_tx, &mut composition_boundary);
                }
            }
            _ => {
                bump_view_rev = false;
            }
        }

        // 高亮索引钳制在当前页候选范围内
        if self.candidates.is_empty() {
            self.highlight = 0;
        } else if self.highlight >= self.candidates.len() {
            self.highlight = self.candidates.len() - 1;
        }

        // N11 硬保险：安全模式严禁产出任何记忆增量
        if self.secure_mode {
            self.pending_memory_deltas.clear();
        }

        // 同步权威 EditState 与修订号
        self.sync_edit_state();
        if composition_boundary || self.pinyin_buf.is_empty() {
            self.edit_state.memory_epoch = crate::dictionary::global_memory_epoch();
        }
        if bump_view_rev {
            self.edit_state.view_rev = self.edit_state.view_rev.saturating_add(1);
        }

        let view = self.build_presentation_model();
        let next_state = self.edit_state.clone();
        let state_hash = edit_state_hash(&next_state);
        let memory = std::mem::take(&mut self.pending_memory_deltas);
        let provenance = crate::runtime_bridge::current_provenance();

        StepOutput {
            host_tx,
            view,
            memory,
            next_state,
            state_hash,
            epoch: self.session_epoch,
            provenance,
            speculative: Vec::new(),
        }
    }

    fn step_key_intent(
        &mut self,
        intent: KeyIntent,
        host_tx: &mut Option<HostTransaction>,
        composition_boundary: &mut bool,
    ) {
        match intent {
            KeyIntent::Char(ch) => {
                if self.ascii_mode {
                    let s = ch.to_string();
                    update_punct_state_from_text(&mut self.edit_state.punct, &s);
                    self.notify_punctuation(ch);
                    *composition_boundary = true;
                    *host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: Some(s),
                        preedit: None,
                        caret_delta: 0,
                    });
                    return;
                }

                if self.process_key(ch) {
                    self.highlight = 0;
                    let overflow_commit = self.take_overflow_commit();
                    let preedit = self.current_preedit();
                    *host_tx = Some(HostTransaction {
                        delete_before_caret: 0,
                        commit_text: overflow_commit,
                        preedit,
                        caret_delta: 0,
                    });
                } else {
                    // 非拼音字符（标点/数字等）：缓冲为空直接上屏，缓冲非空原子上屏首位候选 + 该字符
                    let had_buf = !self.pinyin_buf.is_empty();
                    let mut committed = String::new();
                    if had_buf {
                        if let Some(word) = self.select_candidate(0) {
                            committed.push_str(&word);
                        } else {
                            committed.push_str(&self.raw_input);
                            self.reset();
                        }
                    }
                    committed.push(ch);
                    update_punct_state_from_text(&mut self.edit_state.punct, &committed);
                    self.notify_punctuation(ch);
                    self.highlight = 0;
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
            }
            KeyIntent::Backspace => {
                if self.backspace() {
                    self.highlight = 0;
                    if self.pinyin_buf.is_empty() {
                        *composition_boundary = true;
                        *host_tx = Some(clear_preedit_tx());
                    } else {
                        *host_tx = Some(self.preedit_tx());
                    }
                }
            }
            KeyIntent::Delete => {
                if self.delete_forward_char() {
                    self.highlight = 0;
                    if self.pinyin_buf.is_empty() {
                        *composition_boundary = true;
                        *host_tx = Some(clear_preedit_tx());
                    } else {
                        *host_tx = Some(self.preedit_tx());
                    }
                }
            }
            KeyIntent::DeleteCandidate => {
                if let Some(word) = self.candidate(self.highlight).map(str::to_string)
                    && self.delete_candidate(self.highlight)
                {
                    self.pending_memory_deltas
                        .push(MemoryDelta::DeleteUserWord { word });
                }
            }
            KeyIntent::MoveLeft => {
                self.move_cursor(-2);
                if !self.pinyin_buf.is_empty() {
                    *host_tx = Some(self.preedit_tx());
                }
            }
            KeyIntent::MoveRight => {
                self.move_cursor(2);
                if !self.pinyin_buf.is_empty() {
                    *host_tx = Some(self.preedit_tx());
                }
            }
            KeyIntent::MoveHome => {
                self.move_cursor(-3);
                if !self.pinyin_buf.is_empty() {
                    *host_tx = Some(self.preedit_tx());
                }
            }
            KeyIntent::MoveEnd => {
                self.move_cursor(3);
                if !self.pinyin_buf.is_empty() {
                    *host_tx = Some(self.preedit_tx());
                }
            }
            KeyIntent::PagePrev => {
                self.page(-1);
                self.highlight = 0;
            }
            KeyIntent::PageNext => {
                self.page(1);
                self.highlight = 0;
            }
            KeyIntent::CandidatePrev => {
                if !self.candidates.is_empty() {
                    if self.highlight > 0 {
                        self.highlight -= 1;
                    } else if self.page > 0 {
                        self.page(-1);
                        self.highlight = self.candidates.len().saturating_sub(1);
                    }
                }
            }
            KeyIntent::CandidateNext => {
                if !self.candidates.is_empty() {
                    if self.highlight + 1 < self.candidates.len() {
                        self.highlight += 1;
                    } else if self.page + 1 < self.total_pages() {
                        self.page(1);
                        self.highlight = 0;
                    }
                }
            }
            KeyIntent::SelectDigit(d) => {
                let slot = if d == 0 {
                    9usize
                } else {
                    usize::from(d.saturating_sub(1))
                };
                self.step_select_slot(slot, host_tx, composition_boundary);
            }
            KeyIntent::Confirm => {
                let slot = self.highlight;
                self.step_select_slot(slot, host_tx, composition_boundary);
            }
            KeyIntent::SelectEdgeLeft | KeyIntent::SelectEdgeRight => {
                let first = intent == KeyIntent::SelectEdgeLeft;
                if let Some(committed) = self.take_char(first) {
                    update_punct_state_from_text(&mut self.edit_state.punct, &committed);
                    self.highlight = 0;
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
            KeyIntent::CommitRaw => {
                if !self.raw_input.is_empty() {
                    let raw = self.raw_input.clone();
                    self.reset();
                    update_punct_state_from_text(&mut self.edit_state.punct, &raw);
                    self.highlight = 0;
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
                let had_buf = !self.pinyin_buf.is_empty();
                self.reset();
                self.highlight = 0;
                *composition_boundary = true;
                if had_buf {
                    *host_tx = Some(clear_preedit_tx());
                }
            }
            KeyIntent::ToggleAscii => {
                self.set_ascii_mode(!self.ascii_mode);
            }
            KeyIntent::ToggleTraditional => {
                self.set_traditional(!self.traditional_mode);
            }
            KeyIntent::ToggleFullWidth => {
                self.full_width_mode = !self.full_width_mode;
            }
            KeyIntent::TogglePunct => {
                self.set_ascii_punct(!self.ascii_punct);
            }
            _ => {}
        }
    }

    fn step_select_slot(
        &mut self,
        slot: usize,
        host_tx: &mut Option<HostTransaction>,
        composition_boundary: &mut bool,
    ) {
        let prev_before = self.effective_prev_word(None).unwrap_or("").to_string();
        let src_before = self.src_at(slot);
        let was_special = self.is_symbol_mode()
            || self.is_symbol_prefix()
            || self.is_calc_mode()
            || self.is_radical_mode()
            || self.is_mistake_hit();

        if let Some(committed) = self.select_candidate(slot) {
            self.highlight = 0;
            if self.compose_active {
                // 增量选段中间态：冻结前段留在组合串，整词完成后再一次性上屏
                *host_tx = Some(self.preedit_tx());
            } else {
                update_punct_state_from_text(&mut self.edit_state.punct, &committed);
                *composition_boundary = true;
                if !self.secure_mode && !self.ascii_mode && !was_special {
                    let learnable = !matches!(
                        src_before,
                        Some(
                            Source::English
                                | Source::Phrase
                                | Source::Datetime
                                | Source::Symbol
                                | Source::Emoji
                                | Source::Sentence
                                | Source::Correction
                                | Source::Fuzzy
                        )
                    );
                    if learnable {
                        self.pending_memory_deltas.push(MemoryDelta::LearnWord {
                            word: committed.clone(),
                            weight: 1,
                        });
                    }
                    if !prev_before.is_empty() && prev_before != committed {
                        self.pending_memory_deltas
                            .push(MemoryDelta::LearnContextPair {
                                prev: prev_before,
                                next: committed.clone(),
                            });
                    }
                }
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

    /// 删除光标后一字符（对应 `KeyIntent::Delete`）。
    fn delete_forward_char(&mut self) -> bool {
        if self.cursor >= self.pinyin_buf.len() || self.pinyin_buf.is_empty() {
            return false;
        }
        self.clear_compose_state();
        self.page_advances = 0;
        self.pinyin_buf.remove(self.cursor);
        if self.cursor < self.raw_input.len() {
            self.raw_input.remove(self.cursor);
        }
        self.update_cap_state();
        if self.pinyin_buf.is_empty() {
            self.reset();
        } else {
            self.query_all();
        }
        true
    }

    fn current_preedit(&self) -> Option<Preedit> {
        if self.pinyin_buf.is_empty() {
            return None;
        }
        if self.compose_active {
            let text = format!("{}{}", self.compose_prefix(), self.compose_remaining());
            let caret = text.chars().count().min(usize::from(u16::MAX)) as u16;
            Some(Preedit {
                text,
                caret_grapheme: caret,
            })
        } else {
            let text = self.preedit_string();
            let caret = self
                .cursor
                .min(text.chars().count())
                .min(usize::from(u16::MAX)) as u16;
            Some(Preedit {
                text,
                caret_grapheme: caret,
            })
        }
    }

    fn preedit_tx(&self) -> HostTransaction {
        HostTransaction {
            delete_before_caret: 0,
            commit_text: None,
            preedit: self.current_preedit(),
            caret_delta: 0,
        }
    }

    pub(crate) fn build_presentation_model(&self) -> PresentationModel {
        let items: Vec<CandidateItem> = (0..self.candidates.len())
            .filter_map(|i| {
                let text = self.candidate_display(i)?;
                let kind = match self.src_at(i) {
                    Some(Source::Sentence) => CandidateKind::Sentence,
                    Some(Source::English) => CandidateKind::English,
                    Some(Source::Phrase) => CandidateKind::Phrase,
                    Some(Source::Symbol) => CandidateKind::Symbol,
                    Some(Source::Emoji) => CandidateKind::Emoji,
                    Some(Source::Mode) if self.is_calc_mode() => CandidateKind::Calculator,
                    Some(Source::Mode)
                        if self.is_symbol_mode()
                            || self.is_symbol_prefix()
                            || self.is_unicode_mode() =>
                    {
                        CandidateKind::Symbol
                    }
                    _ => CandidateKind::Normal,
                };
                Some(CandidateItem {
                    text,
                    comment: None,
                    label: format!("{}.", (i + 1) % 10),
                    kind,
                })
            })
            .collect();

        let digit_len = items.len().min(10);
        PresentationModel {
            revision: self.edit_state.view_rev,
            preedit: self.current_preedit(),
            items,
            highlight: self.highlight.min(digit_len.saturating_sub(1)),
            grid: GridSpec {
                orientation: Orientation::Horizontal,
                expanded: false,
                page_size: self.page_size.min(usize::from(u8::MAX)) as u8,
                page_index: self.page.min(usize::from(u16::MAX)) as u16,
                digit_slots: 0..digit_len,
            },
            badges: Badges {
                ascii: self.ascii_mode,
                traditional: self.traditional_mode,
                full_width: self.full_width_mode,
                ascii_punct: self.ascii_punct,
            },
            inline_prediction: None,
        }
    }
}

fn clear_preedit_tx() -> HostTransaction {
    HostTransaction {
        delete_before_caret: 0,
        commit_text: None,
        preedit: Some(Preedit {
            text: String::new(),
            caret_grapheme: 0,
        }),
        caret_delta: 0,
    }
}

fn is_overflow_learnable(src: Option<Source>, ascii_mode: bool) -> bool {
    !ascii_mode
        && !matches!(
            src,
            Some(
                Source::English
                    | Source::Phrase
                    | Source::Datetime
                    | Source::Symbol
                    | Source::Emoji
                    | Source::Mode
                    | Source::Correction
                    | Source::Fuzzy
            )
        )
}

fn first_char_byte_len(s: &str) -> usize {
    s.chars().next().map_or(0, char::len_utf8)
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// 在含可选隔音符 `'` 的 `buf` 中，计算前缀匹配 `seg_py`（忽略 `'`，不区分大小写）所需的字节长度。
fn leading_bytes_matching_segment(buf: &str, seg_py: &str) -> usize {
    let mut seg_chars = seg_py.chars().filter(|&c| c != '\'').peekable();
    let mut bytes = 0usize;
    for (idx, ch) in buf.char_indices() {
        if seg_chars.peek().is_none() {
            // 顺带吃掉紧随其后的隔音符，避免剩余缓冲以孤立 `'` 开头
            if ch == '\'' {
                bytes = idx + ch.len_utf8();
            }
            break;
        }
        if ch == '\'' {
            bytes = idx + ch.len_utf8();
            continue;
        }
        if let Some(&want) = seg_chars.peek()
            && ch.eq_ignore_ascii_case(&want)
        {
            seg_chars.next();
            bytes = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if bytes == 0 {
        first_char_byte_len(buf)
    } else {
        bytes
    }
}

fn is_sentence_end_punct(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？' | '!' | '?' | '\n' | '\r')
}

fn update_punct_state_from_text(punct: &mut runtime::protocol::PunctState, text: &str) {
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

fn flatten_input_lattice(lattice: &InputLattice) -> String {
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
