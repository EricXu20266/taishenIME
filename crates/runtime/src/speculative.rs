//! 投机帧缓存、`Consumed` 零重算与 Rebase 竞态引擎（S4-2b · WP-Q6，架构 §3.8）。
//!
//! 职责边界（只读消费 `core::step` / `dict::LexiconSnapshot` / `MemoryView`，不改任何上游 crate）：
//!
//! 1. **预生成**：每次普通事件后，为最可能的 k 个下一键（[`SpeculativeConfig::max_frames`]，
//!    默认 0 = 关闭）预先跑完整 `core::step`，在 server 端缓存完整 `StepOutput`，
//!    同时导出精简 [`protocol::SpecFrame`] 列表（`postcard` 编码后可直接喂 `interp::spec_match`）。
//! 2. **零重算命中**：`Consumed { base_hash, intent }` 在无自发事件冲突时（`base_hash == state_hash`）
//!    直接采用缓存的完整 `StepOutput`，**绝不重新调用 `core::step` 重算该键**（[`recompute_count`] 守卫）。
//! 3. **Rebase 收敛**：投机帧发出后若因 `Tick`/`Focus` 等自发事件递增了 `epoch`，迟到的 `Consumed`
//!    以命中帧的 `next_state` 为新基座，按到达顺序重放 `pending_spontaneous` 完成 rebase。
//!    收敛不变量：最终权威状态与「`base_state` 先执行 `Key { intent }` 再按序执行全部自发事件」
//!    的参考执行逐位一致（`state_hash` / `EditState` / `PresentationModel` 全相等）。
//! 4. **N11 安全硬守卫**：`EditState.mode` 含 `ModeBits::SECURE` 时清空全部投机缓存，
//!    生成的 `SpecFrame` 列表恒为空（严禁在密码框预计算或缓存任何帧）。
//! 5. **B1 语音候选态守卫**：`EditState.lattice_active == true`（语音转写文本暂存 buffer）时
//!    不生成投机帧且编码出口恒为空——候选来源是文本本身而非拼音解码，下一键语义不可预测
//!    （决策 B1：预测器只服务拼音候选态）。
//!
//! 确定性约束：候选下一键预测为固定顺序的 `Vec`，零 `HashMap`/`HashSet` 随机迭代（N5 / 架构 §3.7）。

use protocol::{
    EditState, InputEvent, KeyIntent, KeyVerdict, ModeBits, PresentationModel, SpecFrame,
    StepOutput,
};

use core_engine::{MemoryView, step};
use dict::LexiconSnapshot;

use crate::host::edit_state_hash;

/// 投机帧生成配置（§3.8 生命周期第 1 条）。
///
/// `max_frames == 0` 表示关闭投机（默认值，待 V2a 实验定论后调整）；
/// `> 0` 表示每次普通事件后最多预生成这么多帧。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpeculativeConfig {
    /// 每次普通事件后预生成的最大投机帧数（0 = 关闭）。
    pub max_frames: usize,
}

/// 候选下一键预测策略（确定性顺序、零 `HashMap` 随机迭代）。
///
/// 规则（§3.8 生命周期 + 任务单示例）：
/// - `SECURE` 态或空缓冲 → 不生成（返回空）；
/// - 非空且有候选（`view.items` 非空）→ 依次 `Confirm`、`SelectDigit(1..=3)`、`Backspace`，
///   候选数超过单页容量时追加 `PageNext`；
/// - 非空但无候选 → 仅 `Backspace`（唯一确定的非字符类下一键）。
///
/// 返回顺序即帧的生成顺序，调用方按 `max_frames` 截断。
fn predict_next_intents(state: &EditState, view: &PresentationModel) -> Vec<KeyIntent> {
    // N11：安全框严禁投机。
    if state.mode.contains(ModeBits::SECURE) {
        return Vec::new();
    }
    // B1：语音候选态（lattice_active）候选来自文本本身，拼音下一键预测无意义。
    if state.lattice_active {
        return Vec::new();
    }
    // 组词态的已冻结选中文本是 serde(skip) 字段，进 SpecFrame 序列化会丢失；
    // 组词期间不生成投机帧，一律走权威 step_event 路径。
    if state.in_compose || !state.compose_text.is_empty() {
        return Vec::new();
    }
    // 空缓冲无下一键可预测。
    if state.buffer.is_empty() {
        return Vec::new();
    }

    let mut intents = Vec::new();
    if view.items.is_empty() {
        // 无候选：仅退格是确定的下一键。
        intents.push(KeyIntent::Backspace);
        return intents;
    }

    // 有候选：确认 → 数字选词 1..=3 → 退格（固定顺序）。
    intents.push(KeyIntent::Confirm);
    for digit in 1..=3u8 {
        intents.push(KeyIntent::SelectDigit(digit));
    }
    intents.push(KeyIntent::Backspace);
    // 当前页已满（切片长度 == page_size）才预测翻页：view.items 是当前页切片，
    // 长度恒 <= page_size，故用 >= 判定「满页 → 可能存在下一页」。
    let page_size = usize::from(view.grid.page_size);
    if page_size > 0 && view.items.len() >= page_size {
        intents.push(KeyIntent::PageNext);
    }
    intents
}

/// 投机缓存条目：以 `(base_hash, intent)` 为键的完整 `StepOutput`。
///
/// server 端保留完整结果（含 `host_tx` / `view` / `memory` / `next_state`），
/// 只把精简 [`SpecFrame`] 推给 DLL（§3.8 生命周期第 1 条）。
#[derive(Debug, Clone)]
struct SpecCacheEntry {
    base_hash: u64,
    intent: KeyIntent,
    output: StepOutput,
}

/// `Consumed` 未命中（过期 / 伪造 / 从未生成）。
///
/// 返回此错误时**不破坏当前权威态**（任务单路径 C）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeculativeMiss;

/// `Consumed` 处理结果（任务单 `ConsumedOutcome`）。
#[derive(Debug, Clone)]
pub struct ConsumedOutcome {
    /// 收敛后的完整 `StepOutput`（`speculative` 已填充新一批帧、`epoch` 为控制器会话纪元）。
    pub output: StepOutput,
    /// 是否经历了 rebase（路径 B 为 `true`，路径 A 为 `false`）。
    pub rebased: bool,
    /// 是否重新计算了被消费键的 `step`（零重算不变量下恒为 `false`）。
    pub recomputed_key_step: bool,
}

/// 投机帧控制器（纯同步状态机，§3.8）。
///
/// 持有当前权威 `state` / `state_hash` / `epoch`、投机缓存表（含冲突前那批，供迟到 `Consumed`
/// rebase）与自上次发布投机帧以来发生的 `pending_spontaneous`。
#[derive(Debug, Clone)]
pub struct SpeculativeController {
    /// 当前权威编辑状态。
    state: EditState,
    /// 当前权威状态哈希（`edit_state_hash` 域，与 `StepOutput::state_hash` 一致）。
    state_hash: u64,
    /// 会话纪元：任何自发事件（`Tick`/`Focus`）递增；rebase 收敛时再递增一次。
    epoch: u32,
    cfg: SpeculativeConfig,
    /// 投机缓存表：当前代 + 冲突前那批（按 `(base_hash, intent)` 线性查找，`max_frames` 量级极小）。
    cache: Vec<SpecCacheEntry>,
    /// 当前对外发布的精简帧（`encode_spec_frames` 的编码对象）。
    published: Vec<SpecFrame>,
    /// 自上次发布投机帧以来发生的自发事件（rebase 重放队列）。
    pending_spontaneous: Vec<InputEvent>,
    /// `apply_consumed` 中 rebase 阶段调用 `core::step` 的次数（零重算守卫：路径 A 恒 0）。
    recompute_count: u64,
}

impl SpeculativeController {
    /// 以初始权威状态与配置构造控制器（`epoch` 从 0 起，缓存与发布队列初始为空）。
    pub fn new(initial_state: EditState, cfg: SpeculativeConfig) -> Self {
        let state_hash = edit_state_hash(&initial_state);
        Self {
            state: initial_state,
            state_hash,
            epoch: 0,
            cfg,
            cache: Vec::new(),
            published: Vec::new(),
            pending_spontaneous: Vec::new(),
            recompute_count: 0,
        }
    }

    /// 处理一个普通输入事件（任务单 `apply_normal_event`）。
    ///
    /// - **自发事件**（`Tick` / `Focus`）：递增 `epoch`、追加 `pending_spontaneous`、推进权威态；
    ///   保留冲突前那批投机缓存供迟到 `Consumed` rebase，清空当前对外发布帧。
    /// - **普通事件**：推进权威态、清空 `pending_spontaneous` 与缓存、按 `max_frames` 生成新投机帧
    ///   （`SECURE` 态恒为空）并填充到返回的 `StepOutput.speculative`。
    pub fn apply_normal_event(
        &mut self,
        dict: &dyn LexiconSnapshot,
        mem: &dyn MemoryView,
        event: InputEvent,
    ) -> StepOutput {
        if is_spontaneous(&event) {
            // 自发事件：纪元递增 + 入 rebase 队列 + 推进权威态；保留缓存、清空发布帧。
            self.epoch = self.epoch.wrapping_add(1);
            self.pending_spontaneous.push(event.clone());
            let mut out = step(dict, mem, &self.state, event);
            self.state = out.next_state.clone();
            self.state_hash = out.state_hash;
            self.published = Vec::new();
            out.speculative = Vec::new();
            out.epoch = self.epoch;
            return out;
        }

        // 普通事件：推进权威态、清空 rebase 队列与缓存、生成新投机帧。
        let mut out = step(dict, mem, &self.state, event);
        self.state = out.next_state.clone();
        self.state_hash = out.state_hash;
        self.pending_spontaneous.clear();
        self.cache.clear();
        self.published = Vec::new();
        let mut predict =
            |st: &EditState, intent: KeyIntent| step(dict, mem, st, InputEvent::Key { intent });
        self.generate_frames(&mut predict, &out.view);
        out.speculative = self.published.clone();
        out.epoch = self.epoch;
        out
    }

    /// 私有：为当前权威状态预生成下一批投机帧（填充 `self.cache` 与 `self.published`）。
    ///
    /// 预测器由调用方注入（S4-2c-1 约束 2）：host 接线时注入真实路径 step（含
    /// `SessionMemoryView` 的 profile/opts/span_cache/学习开关），保证投机帧与真实执行逐位一致；
    /// 控制器自用的 [`Self::apply_normal_event`] / [`Self::apply_consumed`] 注入 `dict`/`mem` 直算闭包。
    ///
    /// `SECURE` 态或 `max_frames == 0` 时恒不生成（N11 硬守卫 + 关闭态）。
    fn generate_frames(
        &mut self,
        predict: &mut dyn FnMut(&EditState, KeyIntent) -> StepOutput,
        view: &PresentationModel,
    ) {
        if self.cfg.max_frames == 0 {
            return;
        }
        if self.state.mode.contains(ModeBits::SECURE) {
            // N11：安全框严禁预计算或缓存任何帧。
            return;
        }
        if self.state.lattice_active {
            // B1：语音候选态不生成投机帧（调用方已清 published/cache，此处为出口防线）。
            return;
        }
        let intents = predict_next_intents(&self.state, view);
        for intent in intents {
            if self.published.len() >= self.cfg.max_frames {
                break;
            }
            let out = predict(&self.state, intent);
            let frame = SpecFrame {
                base_hash: self.state_hash,
                epoch: self.epoch,
                intent,
                // 预测的是吞键后的语义意图，裁决恒为 EatAndStep。
                verdict: KeyVerdict::EatAndStep,
                host_tx: out.host_tx.clone(),
                next_state: out.next_state.clone(),
                next_hash: out.state_hash,
            };
            self.published.push(frame);
            self.cache.push(SpecCacheEntry {
                base_hash: self.state_hash,
                intent,
                output: out,
            });
        }
    }

    /// S4-2c-1 host 接线：普通事件后同步镜像权威态，并用注入预测器再生成投机帧。
    ///
    /// 与 [`Self::apply_normal_event`] 普通分支语义一致，差别仅在权威态推进由 host 真实路径完成
    /// （控制器不再自行调用 `core::step`），保证 `RuntimeSession.state` 仍是单一真源。
    pub fn sync_normal_event(
        &mut self,
        next_state: EditState,
        next_hash: u64,
        view: &PresentationModel,
        predict: &mut dyn FnMut(&EditState, KeyIntent) -> StepOutput,
    ) {
        self.state = next_state;
        self.state_hash = next_hash;
        self.pending_spontaneous.clear();
        self.cache.clear();
        self.published.clear();
        self.generate_frames(predict, view);
    }

    /// S4-2c-1 host 接线：自发事件（`Tick`/`Focus`）后递增纪元、入 rebase 队列、同步镜像态并清空发布帧（保留缓存）。
    pub fn sync_spontaneous_event(
        &mut self,
        event: InputEvent,
        next_state: EditState,
        next_hash: u64,
    ) {
        self.epoch = self.epoch.wrapping_add(1);
        self.pending_spontaneous.push(event);
        self.state = next_state;
        self.state_hash = next_hash;
        self.published.clear();
    }

    /// 单一真源守卫：权威 `EditState` 被 host `step_event` 之外的路径推进时作废全部缓存。
    ///
    /// 此时旧投机帧的 `base_hash` 已不再对应当前权威态，迟到的 `Consumed` 必须走未命中，
    /// 严禁用过期帧覆盖权威态（任务单硬约束 1）。
    pub fn invalidate(&mut self, state: EditState, state_hash: u64) {
        self.state = state;
        self.state_hash = state_hash;
        self.cache.clear();
        self.published.clear();
        self.pending_spontaneous.clear();
    }

    /// 配置热更新入口：设定每次普通事件预生成投机帧上限（0 = 关闭，默认）。
    pub fn set_max_frames(&mut self, n: usize) {
        self.cfg.max_frames = n;
    }

    /// 处理宿主回报的 `Consumed { base_hash, intent }`（任务单 `apply_consumed`）。
    ///
    /// - **路径 A（无冲突命中）**：`base_hash == state_hash` 且缓存命中 → 直接采用缓存的完整
    ///   `StepOutput`，**绝不重新调用 `core::step` 重算该键**（`recompute_count` 恒 0），
    ///   `rebased = false`、`recomputed_key_step = false`，再生成下一批投机帧。
    /// - **路径 B（冲突后迟到命中）**：`base_hash != state_hash`（自发事件已推进权威态）且命中
    ///   历史快照 → 以命中帧的 `next_state` 为基座，按到达顺序重放 `pending_spontaneous` 完成
    ///   rebase，递增 `epoch`，返回收敛后的 `StepOutput`（`rebased = true`、`recomputed_key_step = false`）。
    /// - **路径 C（过期 / 伪造 / 未命中）**：返回 `Err(SpeculativeMiss)`，**不破坏当前权威态**。
    pub fn apply_consumed(
        &mut self,
        dict: &dyn LexiconSnapshot,
        mem: &dyn MemoryView,
        base_hash: u64,
        intent: KeyIntent,
    ) -> Result<ConsumedOutcome, SpeculativeMiss> {
        // 每次调用重置 rebase 阶段计数（零重算守卫观测点）。
        self.recompute_count = 0;

        // 缓存查找：(base_hash, intent) 线性扫描（max_frames 量级极小，确定性、零 HashMap）。
        let entry = self
            .cache
            .iter()
            .find(|e| e.base_hash == base_hash && e.intent == intent);
        let Some(entry) = entry else {
            // 路径 C：未命中，不触碰任何权威态字段。
            return Err(SpeculativeMiss);
        };

        let (mut out, rebased) = if entry.base_hash == self.state_hash {
            // 路径 A：纯采用缓存，rebase 阶段零 core::step 调用。
            (entry.output.clone(), false)
        } else {
            // 路径 B：以命中帧的 next_state 为基座，重放自发事件完成 rebase。
            let mut state = entry.output.next_state.clone();
            let mut last = entry.output.clone();
            for ev in &self.pending_spontaneous {
                let o = step(dict, mem, &state, ev.clone());
                // rebase 重放的是自发事件，不是被消费键的重算。
                self.recompute_count += 1;
                state = o.next_state.clone();
                last = o;
            }
            (last, true)
        };

        // 提交收敛后的权威态。
        self.state = out.next_state.clone();
        self.state_hash = out.state_hash;
        if rebased {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.pending_spontaneous.clear();
        self.cache.clear();
        self.published = Vec::new();
        // 为新权威态生成下一批投机帧（此处的 step 是新投机，不计入 rebase 重算）。
        let mut predict =
            |st: &EditState, intent: KeyIntent| step(dict, mem, st, InputEvent::Key { intent });
        self.generate_frames(&mut predict, &out.view);
        out.speculative = self.published.clone();
        out.epoch = self.epoch;

        Ok(ConsumedOutcome {
            output: out,
            rebased,
            recomputed_key_step: false,
        })
    }

    /// 用 `postcard::to_allocvec` 编码当前对外 `SpecFrame` 列表（任务单 `encode_spec_frames`）。
    ///
    /// 线格式 = `varint(帧数)` + 逐帧字段，可直接喂 `interp::spec_match`（跨 crate 联合测试）。
    /// 契约：**空批必须编码为空字节**（`StepReply.speculative` 以「空 = 无投机」判定，
    /// 不得发出 `varint(0)` 长度前缀）。编码失败时安全降级为空批（DLL 侧 `spec_match`
    /// 返回 -1，回退完整 IPC）。
    pub fn encode_spec_frames(&self) -> Vec<u8> {
        if self.published.is_empty() {
            return Vec::new();
        }
        // B1 出口防线：语音候选态即使残留旧帧也绝不编码发出（清空旧帧语义的最终保证）。
        if self.state.lattice_active {
            return Vec::new();
        }
        postcard::to_allocvec(&self.published).unwrap_or_default()
    }

    /// 当前权威状态哈希（观测点）。
    #[inline]
    pub fn state_hash(&self) -> u64 {
        self.state_hash
    }

    /// 当前会话纪元（观测点）。
    #[inline]
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// 当前权威 `EditState`（观测点）。
    #[inline]
    pub fn state(&self) -> &EditState {
        &self.state
    }

    /// 当前对外发布的精简帧（观测点，未编码）。
    #[inline]
    pub fn spec_frames(&self) -> &[SpecFrame] {
        &self.published
    }

    /// 待 rebase 的自发事件队列长度（观测点）。
    #[inline]
    pub fn pending_spontaneous_len(&self) -> usize {
        self.pending_spontaneous.len()
    }

    /// `apply_consumed` 中 rebase 阶段调用 `core::step` 的次数（观测点）。
    ///
    /// 零重算不变量：路径 A（无冲突命中）后恒为 0——采用缓存绝不重算被消费键。
    #[inline]
    pub fn recompute_count(&self) -> u64 {
        self.recompute_count
    }
}

/// 自发事件判定：`Tick` / `Focus`（§3.8 生命周期第 4 条，server 端自发状态变化）。
pub(crate) fn is_spontaneous(event: &InputEvent) -> bool {
    matches!(event, InputEvent::Tick { .. } | InputEvent::Focus { .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_engine::EmptyMemoryView;
    use dict::{LexiconEntry, PolyphoneEntry, SuffixLexiconEntry};
    use interp::spec_match;
    use protocol::{ContextSignal, Hash128, InputLattice, LatticeArc, ProcessId};
    use std::collections::BTreeMap;

    /// 内存轻型词库 mock：仅 `lookup_full` / `lookup_prefix` / `exact_word_freq` / `full_key_count`
    /// 有真实数据，其余一律返回空（仿 `event_recorder` 的 `MiniLexicon`，绝不加载磁盘 `system_dict.db`）。
    #[derive(Default, Clone)]
    struct SpecMockLexicon {
        full: BTreeMap<String, Vec<(String, u32)>>,
    }

    impl SpecMockLexicon {
        fn new() -> Self {
            let mut full = BTreeMap::new();
            full.insert(
                "ni".to_string(),
                vec![
                    ("你".to_string(), 9000),
                    ("泥".to_string(), 4000),
                    ("拟".to_string(), 3000),
                ],
            );
            full.insert(
                "nihao".to_string(),
                vec![
                    ("你好".to_string(), 10_000),
                    ("拟好".to_string(), 2000),
                    ("泥号".to_string(), 1000),
                ],
            );
            Self { full }
        }
    }

    impl LexiconSnapshot for SpecMockLexicon {
        fn entry_count(&self) -> usize {
            self.full.values().map(Vec::len).sum()
        }
        fn content_hash128(&self) -> Hash128 {
            [0xCD; 16]
        }
        fn lookup_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
            for (py, list) in &self.full {
                if py.starts_with(prefix) {
                    for (w, f) in list {
                        out.push(LexiconEntry {
                            word: w.clone(),
                            freq: *f,
                            pinyin_len: py.len(),
                        });
                    }
                }
            }
        }
        fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
            if let Some(list) = self.full.get(pinyin) {
                for (w, f) in list {
                    out.push(LexiconEntry {
                        word: w.clone(),
                        freq: *f,
                        pinyin_len: pinyin.len(),
                    });
                }
            }
        }
        fn lookup_short(&self, _i: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_short_full(&self, _i: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_suffix(&self, _s: &str, _o: &mut Vec<SuffixLexiconEntry>) {}
        fn lookup_trad(&self, _p: &str, _o: &mut Vec<LexiconEntry>) {}
        fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
            self.full
                .get(pinyin)?
                .iter()
                .find(|(w, _)| w == word)
                .map(|(_, f)| *f)
        }
        fn is_common_word(&self, _w: &str) -> bool {
            false
        }
        fn common_rank(&self, _w: &str) -> Option<u32> {
            None
        }
        fn common_rank_for_pinyin(&self, _p: &str, _c: bool, _w: &str) -> Option<u32> {
            None
        }
        fn lookup_common_prefix(&self, _p: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_common_short(&self, _i: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_common_short_full(&self, _i: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_common_full(&self, _p: &str, _o: &mut Vec<LexiconEntry>) {}
        fn word_domain(&self, _w: &str) -> Option<usize> {
            None
        }
        fn domain_name(&self, _id: usize) -> Option<&str> {
            None
        }
        fn domain_count(&self) -> usize {
            0
        }
        fn lookup_domain_prefix(&self, _p: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_domain_full(&self, _p: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_domain_short(&self, _i: &str, _o: &mut Vec<LexiconEntry>) {}
        fn lookup_domain_exact_short(&self, _i: &str, _o: &mut Vec<LexiconEntry>) {}
        fn bigram_available(&self) -> bool {
            false
        }
        fn bigram_score(&self, _p: &str, _n: &str) -> u32 {
            0
        }
        fn has_polyphone_misread(&self) -> bool {
            false
        }
        fn lookup_polyphone_misread(&self, _k: &str, _l: usize) -> Vec<PolyphoneEntry> {
            Vec::new()
        }
        fn is_primary_reading(&self, _k: &str, _c: bool, _w: &str, _f: u32) -> bool {
            true
        }
        fn word_hints(&self, _k: &str, _c: bool, _w: &str, _f: u32) -> (bool, Option<u32>) {
            (true, None)
        }
        fn canonical_pinyin_for_word(&self, _w: &str) -> Option<String> {
            None
        }
        fn for_each_full_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
        fn for_each_bigram_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
        // 模拟大词库就绪门槛（recall 管线 `full_key_count >= 1000` 分支）。
        fn full_key_count(&self) -> usize {
            2000
        }
    }

    /// 逐字符敲入拼音（每个字符是一次普通 `Key` 事件）。
    fn type_chars(
        ctrl: &mut SpeculativeController,
        dict: &dyn LexiconSnapshot,
        mem: &dyn MemoryView,
        s: &str,
    ) {
        for c in s.chars() {
            ctrl.apply_normal_event(
                dict,
                mem,
                InputEvent::Key {
                    intent: KeyIntent::Char(c),
                },
            );
        }
    }

    /// 参考执行：`base` 先 `Key { intent }`，再按序执行全部自发事件，返回最终
    /// `(EditState, state_hash, PresentationModel)`（收敛不变量的裁判）。
    fn reference_final(
        dict: &dyn LexiconSnapshot,
        mem: &dyn MemoryView,
        base: &EditState,
        intent: KeyIntent,
        spontaneous: &[InputEvent],
    ) -> (EditState, u64, PresentationModel) {
        let mut st = base.clone();
        let mut out = step(dict, mem, &st, InputEvent::Key { intent });
        st = out.next_state.clone();
        for ev in spontaneous {
            out = step(dict, mem, &st, ev.clone());
            st = out.next_state.clone();
        }
        (st, out.state_hash, out.view.clone())
    }

    // ── 跨 crate 联调：encode_spec_frames ↔ interp::spec_match ──

    #[test]
    fn encode_spec_frames_matches_interp_spec_match() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        type_chars(&mut ctrl, &dict, &mem, "ni");
        let frames = ctrl.spec_frames();
        assert!(
            !frames.is_empty(),
            "敲入 ni 应产生投机帧（mock 词库需生成候选）"
        );
        let bytes = ctrl.encode_spec_frames();
        let epoch = ctrl.epoch();

        // 每帧在各自下标命中（base_hash / epoch / intent 完全一致）。
        for (i, f) in frames.iter().enumerate() {
            let hit = spec_match(&bytes, f.base_hash, f.epoch, &f.intent);
            assert_eq!(hit, i as i32, "帧 {i} 应在自身下标命中");
        }
        // 未预测的 intent → -1。
        assert_eq!(
            spec_match(&bytes, frames[0].base_hash, epoch, &KeyIntent::VimEscape),
            -1
        );
        // 错误 base_hash → -1。
        assert_eq!(
            spec_match(&bytes, 0xDEAD_BEEF_CAFE_F00D, epoch, &KeyIntent::Confirm),
            -1
        );
        // 错误 epoch → 整批作废 -1。
        assert_eq!(
            spec_match(
                &bytes,
                frames[0].base_hash,
                epoch.wrapping_add(1),
                &KeyIntent::Confirm
            ),
            -1
        );
    }

    // ── 路径 A：无冲突命中，零重算 ──

    #[test]
    fn consumed_path_a_zero_recompute() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        type_chars(&mut ctrl, &dict, &mem, "ni");
        let base_hash = ctrl.state_hash();
        let base_state = ctrl.state().clone();
        // 裁判：step(base, Confirm) 的完整结果。
        let ref_out = step(
            &dict,
            &mem,
            &base_state,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );

        let outcome = ctrl
            .apply_consumed(&dict, &mem, base_hash, KeyIntent::Confirm)
            .expect("路径 A 应命中");
        assert!(!outcome.rebased, "无自发事件冲突，不应 rebase");
        assert!(!outcome.recomputed_key_step);
        assert_eq!(
            ctrl.recompute_count(),
            0,
            "路径 A 绝不重新调用 core::step 重算被消费键"
        );
        // 采用缓存输出与参考 step 逐位一致。
        assert_eq!(outcome.output.next_state, ref_out.next_state);
        assert_eq!(outcome.output.state_hash, ref_out.state_hash);
        assert_eq!(outcome.output.view, ref_out.view);
        // 权威态已推进到收敛态。
        assert_eq!(ctrl.state_hash(), ref_out.state_hash);
        assert_eq!(*ctrl.state(), ref_out.next_state);
    }

    // ── 路径 C：过期 / 伪造 / 未命中，不破坏权威态 ──

    #[test]
    fn consumed_path_c_miss_does_not_corrupt_state() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        type_chars(&mut ctrl, &dict, &mem, "ni");
        let before_hash = ctrl.state_hash();
        let before_state = ctrl.state().clone();
        let before_epoch = ctrl.epoch();

        // 伪造 base_hash → 未命中。
        assert!(matches!(
            ctrl.apply_consumed(&dict, &mem, 0xDEAD_BEEF_CAFE_F00D, KeyIntent::Confirm),
            Err(SpeculativeMiss)
        ));
        // 真实 base_hash 但未被预测的 intent → 未命中。
        assert!(matches!(
            ctrl.apply_consumed(&dict, &mem, before_hash, KeyIntent::VimEscape),
            Err(SpeculativeMiss)
        ));
        // 权威态、纪元、发布帧均未被破坏。
        assert_eq!(ctrl.state_hash(), before_hash);
        assert_eq!(ctrl.state(), &before_state);
        assert_eq!(ctrl.epoch(), before_epoch);
    }

    // ── N11 安全硬守卫：SECURE 态恒不投机 ──

    #[test]
    fn secure_mode_never_speculates() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        // 切入安全态。
        ctrl.apply_normal_event(
            &dict,
            &mem,
            InputEvent::ContextUpdate(ContextSignal {
                secure: true,
                ..ContextSignal::default()
            }),
        );
        assert!(ctrl.state().mode.contains(ModeBits::SECURE));
        assert!(ctrl.spec_frames().is_empty(), "SECURE 态严禁发布任何投机帧");
        // 安全态下继续敲字仍恒空。
        type_chars(&mut ctrl, &dict, &mem, "ni");
        assert!(ctrl.spec_frames().is_empty(), "SECURE 态严禁预计算任何帧");
        // 编码出的空批喂 spec_match 必 -1。
        let bytes = ctrl.encode_spec_frames();
        assert_eq!(
            spec_match(&bytes, ctrl.state_hash(), ctrl.epoch(), &KeyIntent::Confirm),
            -1
        );
    }

    // ── B1 语音候选态守卫：lattice_active 恒不投机 ──

    #[test]
    fn lattice_active_suppresses_spec_frames_and_resumes_after_clear() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        // 前置：正常拼音态敲 ni 出帧。
        type_chars(&mut ctrl, &dict, &mem, "ni");
        assert!(
            !ctrl.spec_frames().is_empty(),
            "正常态敲 ni 应产生投机帧（前置条件）"
        );
        assert!(!ctrl.encode_spec_frames().is_empty());

        // 注入语音转写 → lattice_active = true（buffer 暂存语音文本）。
        ctrl.apply_normal_event(
            &dict,
            &mem,
            InputEvent::LatticeInput(InputLattice {
                arcs: vec![LatticeArc {
                    from: 0,
                    to: 1,
                    symbol: "你好".to_string(),
                    weight: 0,
                }],
            }),
        );
        assert!(
            ctrl.state().lattice_active,
            "LatticeInput 应置位 lattice_active"
        );
        assert!(
            ctrl.spec_frames().is_empty(),
            "lattice_active 态严禁发布投机帧"
        );
        assert!(
            ctrl.encode_spec_frames().is_empty(),
            "lattice_active 态 encode_spec_frames 必须恒空"
        );

        // 清空 buffer（两次退格）→ lattice_active 复位。
        for _ in 0..2 {
            ctrl.apply_normal_event(
                &dict,
                &mem,
                InputEvent::Key {
                    intent: KeyIntent::Backspace,
                },
            );
        }
        assert!(
            !ctrl.state().lattice_active,
            "buffer 清空后 lattice_active 应复位"
        );

        // 退回正常态：重新敲 ni 恢复出帧。
        type_chars(&mut ctrl, &dict, &mem, "ni");
        assert!(!ctrl.spec_frames().is_empty(), "退回正常态后应恢复出帧");
        assert!(!ctrl.encode_spec_frames().is_empty());
    }

    // ── 空缓冲不生成 ──

    #[test]
    fn empty_buffer_produces_no_frames() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        // 初始空缓冲：无帧。
        assert!(ctrl.spec_frames().is_empty());
        // 敲入 ni（有帧），再逐字退格清空缓冲。
        type_chars(&mut ctrl, &dict, &mem, "ni");
        assert!(!ctrl.spec_frames().is_empty());
        ctrl.apply_normal_event(
            &dict,
            &mem,
            InputEvent::Key {
                intent: KeyIntent::Backspace,
            },
        );
        ctrl.apply_normal_event(
            &dict,
            &mem,
            InputEvent::Key {
                intent: KeyIntent::Backspace,
            },
        );
        assert!(ctrl.state().buffer.is_empty());
        assert!(ctrl.spec_frames().is_empty(), "空缓冲必须不生成投机帧");
    }

    // ── max_frames = 0 关闭投机 ──

    #[test]
    fn max_frames_zero_disables_speculation() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 0 });
        type_chars(&mut ctrl, &dict, &mem, "ni");
        assert!(ctrl.spec_frames().is_empty(), "max_frames=0 必须不生成");
        let bytes = ctrl.encode_spec_frames();
        assert_eq!(
            spec_match(&bytes, ctrl.state_hash(), ctrl.epoch(), &KeyIntent::Confirm),
            -1
        );
    }

    // ── 纪元仅自发事件递增 ──

    #[test]
    fn epoch_increments_on_spontaneous_only() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        assert_eq!(ctrl.epoch(), 0);
        ctrl.apply_normal_event(
            &dict,
            &mem,
            InputEvent::Key {
                intent: KeyIntent::Char('n'),
            },
        );
        assert_eq!(ctrl.epoch(), 0, "普通事件不递增 epoch");
        ctrl.apply_normal_event(&dict, &mem, InputEvent::Tick { at_ms: 100 });
        assert_eq!(ctrl.epoch(), 1, "Tick 递增 epoch");
        ctrl.apply_normal_event(
            &dict,
            &mem,
            InputEvent::Key {
                intent: KeyIntent::Char('i'),
            },
        );
        assert_eq!(ctrl.epoch(), 1, "普通事件不递增 epoch");
        ctrl.apply_normal_event(&dict, &mem, InputEvent::Tick { at_ms: 200 });
        assert_eq!(ctrl.epoch(), 2, "Tick 递增 epoch");
    }

    // ── 路径 B：冲突后迟到命中，rebase 收敛到参考执行 ──

    #[test]
    fn consumed_path_b_rebase_converges_to_reference() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        type_chars(&mut ctrl, &dict, &mem, "ni");
        let base_state = ctrl.state().clone();
        let base_hash = ctrl.state_hash();
        let intent = KeyIntent::Confirm;

        // 自发事件：Tick（server 端递增 epoch、推进权威态、入 rebase 队列）。
        ctrl.apply_normal_event(&dict, &mem, InputEvent::Tick { at_ms: 1000 });
        assert_eq!(ctrl.pending_spontaneous_len(), 1);
        assert_eq!(ctrl.epoch(), 1);

        // 迟到的 Consumed 命中历史快照 → rebase。
        let outcome = ctrl
            .apply_consumed(&dict, &mem, base_hash, intent)
            .expect("路径 B 应命中历史快照");
        assert!(outcome.rebased, "冲突后迟到命中必须 rebase");
        assert!(!outcome.recomputed_key_step, "rebase 不重算被消费键");

        // 裁判：base_state 先 Confirm，再按序 Tick(1000)。
        let (ref_state, ref_hash, ref_view) = reference_final(
            &dict,
            &mem,
            &base_state,
            intent,
            &[InputEvent::Tick { at_ms: 1000 }],
        );
        // 收敛不变量：state_hash / EditState / PresentationModel 逐位一致。
        assert_eq!(
            outcome.output.next_state, ref_state,
            "EditState 必须逐位一致"
        );
        assert_eq!(
            outcome.output.state_hash, ref_hash,
            "state_hash 必须逐位一致"
        );
        assert_eq!(
            outcome.output.view, ref_view,
            "PresentationModel 必须逐位一致"
        );
        assert_eq!(ctrl.state_hash(), ref_hash);
        assert_eq!(*ctrl.state(), ref_state);
    }

    // ── 竞态：Tick 与 Consumed 任意交错，最终状态始终收敛 ──

    #[test]
    fn race_tick_and_consumed_interleavings_converge() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let intent = KeyIntent::Confirm;

        // 交错 A：Tick(10) → Consumed(Confirm) → rebase。
        let mut ctrl_a =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        type_chars(&mut ctrl_a, &dict, &mem, "ni");
        let base_a = ctrl_a.state().clone();
        let hash_a = ctrl_a.state_hash();
        ctrl_a.apply_normal_event(&dict, &mem, InputEvent::Tick { at_ms: 10 });
        let out_a = ctrl_a
            .apply_consumed(&dict, &mem, hash_a, intent)
            .expect("A 命中");
        assert!(out_a.rebased);

        // 交错 B：Consumed(Confirm)（路径 A）→ Tick(10)。
        let mut ctrl_b =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        type_chars(&mut ctrl_b, &dict, &mem, "ni");
        let hash_b = ctrl_b.state_hash();
        let out_b1 = ctrl_b
            .apply_consumed(&dict, &mem, hash_b, intent)
            .expect("B 路径 A");
        assert!(!out_b1.rebased);
        ctrl_b.apply_normal_event(&dict, &mem, InputEvent::Tick { at_ms: 10 });

        // 裁判：base + Confirm + Tick(10)。两种交错必须收敛到同一状态。
        let (ref_state, ref_hash, ref_view) = reference_final(
            &dict,
            &mem,
            &base_a,
            intent,
            &[InputEvent::Tick { at_ms: 10 }],
        );
        assert_eq!(out_a.output.next_state, ref_state);
        assert_eq!(out_a.output.state_hash, ref_hash);
        assert_eq!(out_a.output.view, ref_view);
        assert_eq!(
            *ctrl_b.state(),
            ref_state,
            "两种交错最终 EditState 必须一致"
        );
        assert_eq!(ctrl_b.state_hash(), ref_hash);

        // 交错 C：Tick(10)、Tick(20) → Consumed → rebase 穿越两个 Tick。
        let mut ctrl_c =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 8 });
        type_chars(&mut ctrl_c, &dict, &mem, "ni");
        let base_c = ctrl_c.state().clone();
        let hash_c = ctrl_c.state_hash();
        ctrl_c.apply_normal_event(&dict, &mem, InputEvent::Tick { at_ms: 10 });
        ctrl_c.apply_normal_event(&dict, &mem, InputEvent::Tick { at_ms: 20 });
        assert_eq!(ctrl_c.pending_spontaneous_len(), 2);
        let out_c = ctrl_c
            .apply_consumed(&dict, &mem, hash_c, intent)
            .expect("C 命中");
        assert!(out_c.rebased);
        let (ref_c, ref_ch, ref_cv) = reference_final(
            &dict,
            &mem,
            &base_c,
            intent,
            &[
                InputEvent::Tick { at_ms: 10 },
                InputEvent::Tick { at_ms: 20 },
            ],
        );
        assert_eq!(out_c.output.next_state, ref_c);
        assert_eq!(out_c.output.state_hash, ref_ch);
        assert_eq!(out_c.output.view, ref_cv);
    }

    // ── 竞态属性测试：200 组随机交错（确定性 PRNG，不引入 rand 依赖）──

    /// SplitMix64：确定性伪随机序列，保证测试可复现。
    fn splitmix64(x: &mut u64) -> u64 {
        *x = (*x).wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// 任务单门禁：≥200 组随机交错事件序列，最终状态必须与参考执行逐位一致。
    ///
    /// 每组：随机拼音前缀 → 从实际发布帧中取 intent（保证命中）→ Consumed 到达前随机插入
    /// 1~5 个 Tick/Focus → 迟到 Consumed 走 rebase → 与「base → Key{intent} → spontaneous[..]」对拍。
    #[test]
    fn race_two_hundred_random_interleavings_converge() {
        const ROUNDS: usize = 200;
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut seed: u64 = 0x5EED_2026_1211;
        let alphabet = ['n', 'i', 'h', 'a', 'o'];
        let mut verified = 0usize;

        while verified < ROUNDS {
            let mut ctrl = SpeculativeController::new(
                EditState::default(),
                SpeculativeConfig { max_frames: 8 },
            );
            let prefix_len = 1 + (splitmix64(&mut seed) % 6) as usize;
            let prefix: String = (0..prefix_len)
                .map(|_| alphabet[(splitmix64(&mut seed) % 5) as usize])
                .collect();
            type_chars(&mut ctrl, &dict, &mem, &prefix);

            let frame_count = ctrl.spec_frames().len();
            if frame_count == 0 {
                continue;
            }
            let base_state = ctrl.state().clone();
            let base_hash = ctrl.state_hash();
            let pick = (splitmix64(&mut seed) as usize) % frame_count;
            let intent = ctrl.spec_frames()[pick].intent;

            let n_spont = 1 + (splitmix64(&mut seed) % 5) as usize;
            let mut spontaneous = Vec::with_capacity(n_spont);
            for k in 0..n_spont {
                if splitmix64(&mut seed).is_multiple_of(2) {
                    spontaneous.push(InputEvent::Tick {
                        at_ms: 100 + k as u64,
                    });
                } else {
                    spontaneous.push(InputEvent::Focus {
                        gained: k % 2 == 0,
                        process: ProcessId(k as u64 + 1),
                    });
                }
            }
            for ev in &spontaneous {
                ctrl.apply_normal_event(&dict, &mem, ev.clone());
            }

            let outcome = ctrl
                .apply_consumed(&dict, &mem, base_hash, intent)
                .unwrap_or_else(|_| panic!("round {verified}: 迟到 Consumed 必须命中历史快照"));
            assert!(outcome.rebased, "round {verified}: 有自发事件必须 rebase");
            assert!(
                !outcome.recomputed_key_step,
                "round {verified}: rebase 不得重算被消费键"
            );

            let (ref_state, ref_hash, ref_view) =
                reference_final(&dict, &mem, &base_state, intent, &spontaneous);

            assert_eq!(
                outcome.output.next_state, ref_state,
                "round {verified}: EditState 必须逐位一致"
            );
            assert_eq!(
                outcome.output.state_hash, ref_hash,
                "round {verified}: state_hash 必须逐位一致"
            );
            assert_eq!(
                outcome.output.view, ref_view,
                "round {verified}: PresentationModel 必须逐位一致"
            );
            assert_eq!(ctrl.state_hash(), ref_hash, "round {verified}: 权威态 hash");
            assert_eq!(*ctrl.state(), ref_state, "round {verified}: 权威态");

            verified += 1;
        }
    }

    // ── 预测顺序确定性 + 候选驱动 ──

    #[test]
    fn prediction_order_is_deterministic_and_candidate_driven() {
        let dict = SpecMockLexicon::new();
        let mem = EmptyMemoryView;
        let mut ctrl =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 10 });
        type_chars(&mut ctrl, &dict, &mem, "ni");
        let frames = ctrl.spec_frames();
        assert!(!frames.is_empty());
        // 有候选时前几帧固定顺序：Confirm → SelectDigit(1..3) → Backspace。
        assert_eq!(frames[0].intent, KeyIntent::Confirm);
        assert_eq!(frames[1].intent, KeyIntent::SelectDigit(1));
        assert_eq!(frames[2].intent, KeyIntent::SelectDigit(2));
        assert_eq!(frames[3].intent, KeyIntent::SelectDigit(3));
        assert_eq!(frames[4].intent, KeyIntent::Backspace);
        // 全部帧 base_hash 一致（= 当前权威态哈希）、epoch 一致、裁决 EatAndStep。
        let h = ctrl.state_hash();
        let e = ctrl.epoch();
        for f in frames {
            assert_eq!(f.base_hash, h);
            assert_eq!(f.epoch, e);
            assert_eq!(f.verdict, KeyVerdict::EatAndStep);
        }
        // 确定性：重建控制器再生成，intent 序列逐一相同。
        let mut ctrl2 =
            SpeculativeController::new(EditState::default(), SpeculativeConfig { max_frames: 10 });
        type_chars(&mut ctrl2, &dict, &mem, "ni");
        let intents1: Vec<KeyIntent> = frames.iter().map(|f| f.intent).collect();
        let intents2: Vec<KeyIntent> = ctrl2.spec_frames().iter().map(|f| f.intent).collect();
        assert_eq!(intents1, intents2, "预测顺序必须确定性可复现");
    }
}
