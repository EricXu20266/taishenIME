//! `classify.bin` 共享 DAG 构造与平台无关键码抽象（compiler 与 runtime 单源，C3）。
//!
//! 本 crate 承接 `crates/compiler/src/codegen.rs` 与 `crates/runtime/src/classify_builder.rs`
//! 重复的 26 规则判定 DAG 构造逻辑（双实现漂移源），两侧调用同一份 [`build_rule_dag`]。
//! TSCG 二进制编码见 [`tscg`]，Mealy / Keymap 记录构造见 [`mealy`]。
//!
//! 架构约束：零网络依赖（N12），仅依赖 `protocol` + `core_engine`。

pub mod mealy;
pub mod tscg;

use core_engine::{ClassifyConfig, LogicalKey};
use protocol::{KeyIntent, Mods};

use crate::mealy::{
    PUNCT_BACKQUOTE, PUNCT_BACKSLASH, PUNCT_COMMA, PUNCT_DIGIT_BASE, PUNCT_EQUAL,
    PUNCT_LEFT_BRACKET, PUNCT_MINUS, PUNCT_PERIOD, PUNCT_QUOTE, PUNCT_RIGHT_BRACKET,
    PUNCT_SEMICOLON, PUNCT_SLASH,
};
use crate::tscg::{
    DagBuilder, FinalDagNode, NodeId, VAR_BUFFER_EMPTY, VAR_CAPS, VAR_IN_COMPOSE, VAR_KEYPAD,
    VAR_MODE_ASCII, VAR_MODE_ASCII_PUNCT, VAR_MODE_SECURE, VAR_MODE_VIM_APP, VAR_MODS,
    VAR_PAGE_LEN, VAR_SEMICOLON_ACTIVE, VAR_SPECIAL, VAR_SPECIAL_PREFIX, VAR_SYMBOL_PREFIX,
};

/// 单个物理按键到规范 `LogicalKey` 的绑定（平台无关最小形态，供规则 DAG 构造）。
///
/// compiler 的 `platform::PhysicalKey`（含 `keypad` 字段）与 runtime 的键码表均转换为本类型；
/// `keypad` 信息仅供穷举验证器使用，规则构造只读 `code` 与 `logical`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalKey {
    pub code: u32,
    pub logical: LogicalKey,
}

/// 查找某规范逻辑键在指定平台上的全部物理键码（例如 Shift 在 Windows 上有 3 个 VK）。
pub fn codes_for(keys: &[PhysicalKey], logical: LogicalKey) -> Vec<u32> {
    keys.iter()
        .filter(|k| k.logical == logical)
        .map(|k| k.code)
        .collect()
}

/// 按 `(PhysicalKey list, LogicalKey -> NodeId)` 生成按键分发子树。
fn dispatch_logical_keys(
    dag: &mut DagBuilder,
    keys: &[PhysicalKey],
    arms: &[(LogicalKey, NodeId)],
    fallthrough: NodeId,
) -> NodeId {
    let mut cur = fallthrough;
    for &(logical, target) in arms.iter().rev() {
        let codes = codes_for(keys, logical);
        cur = dag.match_codes(&codes, target, cur);
    }
    cur
}

/// 构建 0..=9 主键盘 + 小键盘数字 -> `Char('0'..='9')` 分发子树。
fn build_all_digits_char(
    dag: &mut DagBuilder,
    keys: &[PhysicalKey],
    fallthrough: NodeId,
) -> NodeId {
    let mut cur = fallthrough;
    for d in (0u8..=9).rev() {
        let leaf = dag.ret_eat_step(Some(KeyIntent::Char((b'0' + d) as char)));
        let mut codes = codes_for(keys, LogicalKey::Digit(d));
        codes.extend(codes_for(keys, LogicalKey::NumpadDigit(d)));
        cur = dag.match_codes(&codes, leaf, cur);
    }
    cur
}

/// 编译整张无回跳判定 DAG（按 `classify.toml` 27 条规则自底向上构造）。
///
/// C3：N-1 双图降级分支已退役——规则 20 唯一为 `special != None || symbol_prefix`，
/// 不再按 `isa_version` 退化（server 只编译当前 ISA 单一真源图）。
pub fn build_rule_dag(
    keys: &[PhysicalKey],
    cfg: &ClassifyConfig,
) -> Result<Vec<FinalDagNode>, String> {
    let mut dag = DagBuilder::new();
    let pass = dag.ret_pass();

    // ── Rule 26: default_pass (tsf_keyevent.cpp:402) ──
    let mut cur = pass;

    // ── Rule 25: escape_cancel_when_active (E1) + escape_pass_when_idle ──
    //     非 Vim 组字期（buffer 非空或组词中）Esc → EatAndStep + Cancel；空闲态 → Pass。
    //     规则 2 vim_escape_passthrough 先求值，Vim 应用下 Esc 仍透传。
    {
        let cancel = dag.ret_eat_step(Some(KeyIntent::Cancel));
        // OR 语义：buffer_empty=0（!buffer_empty）→ Cancel；
        // 否则 in_compose=1 → Cancel；都不满足（空闲）→ cur（Pass）
        let in_compose_check = dag.eq(VAR_IN_COMPOSE, 1, cancel, cur);
        let active = dag.eq(VAR_BUFFER_EMPTY, 0, cancel, in_compose_check);
        let esc_codes = codes_for(keys, LogicalKey::Escape);
        cur = dag.match_codes(&esc_codes, active, cur);
    }

    // ── Rule 24: page_nav_keys (tsf_keyevent.cpp:386-391) ──
    {
        let page_prev = dag.ret_eat_step(Some(KeyIntent::PagePrev));
        let page_next = dag.ret_eat_step(Some(KeyIntent::PageNext));
        let cand_prev = dag.ret_eat_step(Some(KeyIntent::CandidatePrev));
        let cand_next = dag.ret_eat_step(Some(KeyIntent::CandidateNext));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::PageUp, page_prev),
                (LogicalKey::PageDown, page_next),
                (LogicalKey::Up, cand_prev),
                (LogicalKey::Down, cand_next),
            ],
            cur,
        );
        cur = dag.gt(VAR_PAGE_LEN, 0, body, cur);
    }

    // ── Rule 23b: 输入进行中的小键盘数字兜底吞键（对齐旧 tsf_keyevent.cpp:380-382, 931-935）──
    //     小键盘数字不参与选词但必须吞键；意图用 SelectDigit(0) 映射槽 9 恒越界 → 吞键无操作。
    {
        let noop = dag.ret_eat_step(Some(KeyIntent::SelectDigit(0)));
        let mut digits = cur;
        for d in (0u8..=9).rev() {
            let codes = codes_for(keys, LogicalKey::NumpadDigit(d));
            digits = dag.match_codes(&codes, noop, digits);
        }
        let if_in_compose = dag.eq(VAR_IN_COMPOSE, 1, digits, cur);
        cur = dag.eq(VAR_BUFFER_EMPTY, 0, digits, if_in_compose);
    }

    // ── Rule 23: digit_select_candidate → F1：page_len > 0 时非小键盘 0..9 一律 SelectDigit ──
    //     `0` 键映射槽 9 恒越界，由 core select_page_candidate 吞键无操作（已定决策 2）。
    {
        let mut digit_chain = cur;
        for d in (0u8..=9).rev() {
            let sel = dag.ret_eat_step(Some(KeyIntent::SelectDigit(d)));
            let codes = codes_for(keys, LogicalKey::Digit(d));
            digit_chain = dag.match_codes(&codes, sel, digit_chain);
        }
        let gate_len = dag.gt(VAR_PAGE_LEN, 0, digit_chain, cur);
        cur = dag.eq(VAR_KEYPAD, 0, gate_len, cur);
    }

    // ── Rule 22: digit_in_buffer_or_compose → F1 收窄 + TD-5：特殊模式、符号前缀态或特殊模式前缀态数字按字符吞键 ──
    //     旧条件 `in_compose || !buffer_empty` 会把正常拼音的数字选词误判为字符（审计 P0-2）。
    //     TD-5：special_prefix 分支须 !shift（bit_none SHIFT）——ascii_punct 态规则 16 不命中，
    //     Shift+数字落入本规则，无守卫会误插 '1'；让位后落入规则 23 / default_pass。
    {
        let digits_body = build_all_digits_char(&mut dag, keys, cur);
        let special_prefix_no_shift =
            dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), digits_body, cur);
        let if_special_prefix = dag.eq(VAR_SPECIAL_PREFIX, 1, special_prefix_no_shift, cur);
        let if_symbol = dag.eq(VAR_SYMBOL_PREFIX, 1, digits_body, if_special_prefix);
        cur = dag.eq(VAR_SPECIAL, 0, if_symbol, digits_body);
    }

    // ── Rule 21: space_commit_first (tsf_keyevent.cpp:377-379) ──
    {
        let confirm = dag.ret_eat_step(Some(KeyIntent::Confirm));
        let check_len = dag.gt(VAR_PAGE_LEN, 0, confirm, cur);
        let space_codes = codes_for(keys, LogicalKey::Space);
        cur = dag.match_codes(&space_codes, check_len, cur);
    }

    // ── Rule 20: ctrl_delete_candidate (tsf_keyevent.cpp:374-376) ──
    {
        let del_cand = dag.ret_eat_step(Some(KeyIntent::DeleteCandidate));
        let check_len = dag.gt(VAR_PAGE_LEN, 0, del_cand, cur);
        let check_ctrl = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), check_len, cur);
        let del_codes = codes_for(keys, LogicalKey::Delete);
        cur = dag.match_codes(&del_codes, check_ctrl, cur);
    }

    // ── Rule 19: edit_keys_with_buffer (tsf_keyevent.cpp:360-373) ──
    {
        let bs = dag.ret_eat_step(Some(KeyIntent::Backspace));
        let ret = dag.ret_eat_step(Some(KeyIntent::CommitRaw));
        // F4c 第二刀：Ctrl+Backspace → 删音节；Tab/Shift+Tab → 按音节移光标；
        // Ctrl+←/→ → 按音节移光标，裸 ←/→ → 按字符移光标。
        let bs_syllable = dag.ret_eat_step(Some(KeyIntent::BackspaceSyllable));
        let mv_syl_left = dag.ret_eat_step(Some(KeyIntent::MoveSyllableLeft));
        let mv_syl_right = dag.ret_eat_step(Some(KeyIntent::MoveSyllableRight));
        let mv_left = dag.ret_eat_step(Some(KeyIntent::MoveLeft));
        let mv_right = dag.ret_eat_step(Some(KeyIntent::MoveRight));
        let mv_home = dag.ret_eat_step(Some(KeyIntent::MoveHome));
        let mv_end = dag.ret_eat_step(Some(KeyIntent::MoveEnd));
        // Tab：shift → 音节左移，否则 → 音节右移（对齐 C++ 路由 #8 MoveCursor(shift?-1:1)）
        let tab = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), mv_syl_left, mv_syl_right);
        // Ctrl+Backspace → 删音节；裸 Backspace → 删字符
        let ctrl_bs = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), bs_syllable, bs);
        // ←/→：ctrl → 按音节，否则 → 按字符；alt → 透传
        let left_inner = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), mv_syl_left, mv_left);
        let left = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), left_inner, cur);
        let right_inner = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), mv_syl_right, mv_right);
        let right = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), right_inner, cur);
        let home = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_home, cur);
        let end = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_end, cur);
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::Backspace, ctrl_bs),
                (LogicalKey::Return, ret),
                (LogicalKey::Tab, tab),
                (LogicalKey::Left, left),
                (LogicalKey::Right, right),
                (LogicalKey::Home, home),
                (LogicalKey::End, end),
            ],
            cur,
        );
        cur = dag.eq(VAR_BUFFER_EMPTY, 0, body, cur);
    }

    // ── Rules 17 & 18: ascii_mode_letter_pass + chinese_letter_eat (tsf_keyevent.cpp:344-358) ──
    //      中文模式 Shift / CapsLock 字母 → CommitChar 直出（大写；CapsLock+Shift 反相小写）；
    //      其余无修饰字母 → Char(小写) 进拼音缓冲。
    {
        let mut lower_dispatch = pass;
        let mut direct_upper_dispatch = pass;
        let mut direct_lower_dispatch = pass;
        let mut all_alpha_codes = Vec::with_capacity(26);
        for b in (b'A'..=b'Z').rev() {
            let codes = codes_for(keys, LogicalKey::Alpha(b));
            let lo = b.to_ascii_lowercase() as char;
            let lo_leaf = dag.ret_eat_step(Some(KeyIntent::Char(lo)));
            let direct_lo_leaf = dag.ret_eat_step(Some(KeyIntent::CommitChar(lo)));
            let direct_hi_leaf = dag.ret_eat_step(Some(KeyIntent::CommitChar(b as char)));
            lower_dispatch = dag.match_codes(&codes, lo_leaf, lower_dispatch);
            direct_lower_dispatch = dag.match_codes(&codes, direct_lo_leaf, direct_lower_dispatch);
            direct_upper_dispatch = dag.match_codes(&codes, direct_hi_leaf, direct_upper_dispatch);
            all_alpha_codes.extend(codes);
        }
        // caps==Lower 时若 Shift 按下（CapsLock+Shift 反相）→ 直出小写，否则正常进缓冲。
        let lower_branch = dag.bit_all(
            VAR_MODS,
            u32::from(Mods::SHIFT),
            direct_lower_dispatch,
            lower_dispatch,
        );
        let by_caps = dag.eq(VAR_CAPS, 0, lower_branch, direct_upper_dispatch);
        let no_ctrl_alt = dag.bit_none(VAR_MODS, u32::from(Mods::CTRL | Mods::ALT), by_caps, pass);
        let alpha_body = dag.eq(VAR_MODE_ASCII, 1, pass, no_ctrl_alt);
        cur = dag.match_codes(&all_alpha_codes, alpha_body, cur);
    }

    // ── Rule 16: chinese_fullwidth_punct (tsf_keyevent.cpp:196-220, 336 + punct_fst.toml) ──
    // A2：撤销 d698029 的全局 page_len == 0 守卫——翻页/以词定字的让位由前移的规则 14/15 承担。
    {
        // 带 Shift 的主键盘/小键盘数字键 0..9 -> EXEC_MEALY
        let mut shift_digits = cur;
        for d in (0u8..=9).rev() {
            let mealy_node = dag.exec_mealy(PUNCT_DIGIT_BASE + u16::from(d));
            let mut codes = codes_for(keys, LogicalKey::Digit(d));
            codes.extend(codes_for(keys, LogicalKey::NumpadDigit(d)));
            shift_digits = dag.match_codes(&codes, mealy_node, shift_digits);
        }
        let after_always_punct = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), shift_digits, cur);

        let always_punct_arms = [
            (LogicalKey::Period, dag.exec_mealy(PUNCT_PERIOD)),
            (LogicalKey::KeypadDecimal, dag.exec_mealy(PUNCT_PERIOD)),
            (LogicalKey::Quote, dag.exec_mealy(PUNCT_QUOTE)),
            (LogicalKey::Comma, dag.exec_mealy(PUNCT_COMMA)),
            (LogicalKey::KeypadSeparator, dag.exec_mealy(PUNCT_COMMA)),
            (LogicalKey::LeftBracket, dag.exec_mealy(PUNCT_LEFT_BRACKET)),
            (
                LogicalKey::RightBracket,
                dag.exec_mealy(PUNCT_RIGHT_BRACKET),
            ),
            (LogicalKey::Slash, dag.exec_mealy(PUNCT_SLASH)),
            (LogicalKey::KeypadDivide, dag.exec_mealy(PUNCT_SLASH)),
            (LogicalKey::Semicolon, dag.exec_mealy(PUNCT_SEMICOLON)),
            (LogicalKey::Backslash, dag.exec_mealy(PUNCT_BACKSLASH)),
            (LogicalKey::Backquote, dag.exec_mealy(PUNCT_BACKQUOTE)),
            (LogicalKey::Minus, dag.exec_mealy(PUNCT_MINUS)),
            (LogicalKey::KeypadSubtract, dag.exec_mealy(PUNCT_MINUS)),
            (LogicalKey::Equal, dag.exec_mealy(PUNCT_EQUAL)),
            (
                LogicalKey::KeypadAdd,
                dag.exec_mealy(crate::mealy::PUNCT_KEYPAD_ADD),
            ),
            (
                LogicalKey::KeypadMultiply,
                dag.exec_mealy(crate::mealy::PUNCT_KEYPAD_MULTIPLY),
            ),
        ];
        let punct_dispatch =
            dispatch_logical_keys(&mut dag, keys, &always_punct_arms, after_always_punct);
        let check_ascii_punct = dag.eq(VAR_MODE_ASCII_PUNCT, 0, punct_dispatch, cur);
        cur = dag.eq(VAR_MODE_ASCII, 0, check_ascii_punct, cur);
    }

    // ── Rule 15: page_brackets (tsf_keyevent.cpp:399-401) ──
    // A2：前移至标点规则之前（求值序 Rule 14 → 15 → 16）；!shift 对齐 C++ 以词定字（tsf_keyevent.cpp:363）。
    if cfg.page_brackets {
        let edge_l = dag.ret_eat_step(Some(KeyIntent::SelectEdgeLeft));
        let edge_r = dag.ret_eat_step(Some(KeyIntent::SelectEdgeRight));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::LeftBracket, edge_l),
                (LogicalKey::RightBracket, edge_r),
            ],
            cur,
        );
        let no_shift = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
        cur = dag.gt(VAR_PAGE_LEN, 0, no_shift, cur);
    }

    // ── Rule 14: page_minus_equal_or_numpad (tsf_keyevent.cpp:395-398) ──
    // A2：前移至标点规则之前；!shift 保证 Shift+- → ——、Shift+= → + 不被翻页抢走。
    if cfg.page_minus_equal || cfg.page_numpad {
        let page_prev = dag.ret_eat_step(Some(KeyIntent::PagePrev));
        let page_next = dag.ret_eat_step(Some(KeyIntent::PageNext));
        let mut body = cur;
        if cfg.page_numpad {
            let np = dispatch_logical_keys(
                &mut dag,
                keys,
                &[
                    (LogicalKey::KeypadSubtract, page_prev),
                    (LogicalKey::KeypadAdd, page_next),
                ],
                body,
            );
            body = dag.eq(VAR_KEYPAD, 1, np, body);
        }
        if cfg.page_minus_equal {
            let main_pm = dispatch_logical_keys(
                &mut dag,
                keys,
                &[
                    (LogicalKey::Minus, page_prev),
                    (LogicalKey::Equal, page_next),
                ],
                body,
            );
            body = dag.eq(VAR_KEYPAD, 0, main_pm, body);
        }
        let no_shift = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
        cur = dag.gt(VAR_PAGE_LEN, 0, no_shift, cur);
    }

    // ── Rule 13: pinyin_apostrophe_separator (tsf_keyevent.cpp:326-333) ──
    //     双拼模式无隔音符（对齐旧 HandleKeyDown `engine_get_shuangpin() == 0` 守卫）：跳过本规则，
    //     让 Quote 落入规则 16 中文标点 Mealy。
    if !cfg.shuangpin {
        let apo = dag.ret_eat_step(Some(KeyIntent::Char('\'')));
        let n = dag.eq(VAR_BUFFER_EMPTY, 0, apo, cur);
        let n = dag.eq(VAR_SPECIAL, 0, n, cur);
        let n = dag.eq(VAR_IN_COMPOSE, 0, n, cur);
        let n = dag.eq(VAR_MODE_ASCII, 0, n, cur);
        let n = dag.bit_none(
            VAR_MODS,
            u32::from(Mods::SHIFT | Mods::CTRL | Mods::ALT),
            n,
            cur,
        );
        let quote_codes = codes_for(keys, LogicalKey::Quote);
        cur = dag.match_codes(&quote_codes, n, cur);
    }

    // ── Rule 12: shuangpin_semicolon (tsf_keyevent.cpp:321-323) ──
    {
        let semi = dag.ret_eat_step(Some(KeyIntent::Char(';')));
        let n = dag.eq(VAR_SEMICOLON_ACTIVE, 1, semi, cur);
        let n = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), n, cur);
        let semi_codes = codes_for(keys, LogicalKey::Semicolon);
        cur = dag.match_codes(&semi_codes, n, cur);
    }

    // ── Rule 11: page_comma_period (tsf_keyevent.cpp:315-318) ──
    if cfg.page_comma_period {
        let page_prev = dag.ret_eat_step(Some(KeyIntent::PagePrev));
        let page_next = dag.ret_eat_step(Some(KeyIntent::PageNext));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::Comma, page_prev),
                (LogicalKey::Period, page_next),
            ],
            cur,
        );
        let n = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
        let n = dag.eq(VAR_KEYPAD, 0, n, cur);
        cur = dag.gt(VAR_PAGE_LEN, 0, n, cur);
    }

    // ── Rule 10: special_calculator_ops (tsf_keyevent.cpp:299-311) ──
    // F4c 第二刀：小键盘运算符（+ - * / . ,）Calculator(1)/NumberUpper(2) 共享
    // （对齐 C++ keypad && (mode==1||mode==2)）；主键盘运算符仍仅 Calculator。
    {
        // 小键盘运算符叶子（Calculator 与 NumberUpper 共享）。
        let kp_add = dag.ret_eat_step(Some(KeyIntent::Char('+')));
        let kp_sub = dag.ret_eat_step(Some(KeyIntent::Char('-')));
        let kp_mul = dag.ret_eat_step(Some(KeyIntent::Char('*')));
        let kp_div = dag.ret_eat_step(Some(KeyIntent::Char('/')));
        let kp_dot = dag.ret_eat_step(Some(KeyIntent::Char('.')));
        let kp_sep = dag.ret_eat_step(Some(KeyIntent::Char(',')));
        // 主键盘运算符叶子（仅 Calculator）。
        let c_plus = dag.ret_eat_step(Some(KeyIntent::Char('+')));
        let c_minus = dag.ret_eat_step(Some(KeyIntent::Char('-')));
        let c_slash = dag.ret_eat_step(Some(KeyIntent::Char('/')));
        let c_dot = dag.ret_eat_step(Some(KeyIntent::Char('.')));
        let c_quote = dag.ret_eat_step(Some(KeyIntent::Char('\'')));
        let c_pct = dag.ret_eat_step(Some(KeyIntent::Char('%')));
        let c_oem8 = dag.ret_eat_step(None);
        // Backslash：!shift → '%'，shift → 透传（cur，让位标点规则）。
        let backslash = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), c_pct, cur);
        // 主键盘运算符分发（仅 Calculator），透传 cur。
        let mut calc_body = cur;
        calc_body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::Equal, c_plus),
                (LogicalKey::Minus, c_minus),
                (LogicalKey::Slash, c_slash),
                (LogicalKey::Period, c_dot),
                (LogicalKey::Quote, c_quote),
                (LogicalKey::Backslash, backslash),
                (LogicalKey::Oem8, c_oem8),
            ],
            calc_body,
        );
        // Calculator 门：special==1 → calc_body，否则 → cur。
        let calc_gate = dag.eq(VAR_SPECIAL, 1, calc_body, cur);
        // 小键盘运算符分发（共享），透传 calc_gate。
        let mut keypad_body = calc_gate;
        keypad_body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::KeypadAdd, kp_add),
                (LogicalKey::KeypadSubtract, kp_sub),
                (LogicalKey::KeypadMultiply, kp_mul),
                (LogicalKey::KeypadDivide, kp_div),
                (LogicalKey::KeypadDecimal, kp_dot),
                (LogicalKey::KeypadSeparator, kp_sep),
            ],
            keypad_body,
        );
        // 总门：special ∈ [1,2] → keypad_body，否则 → cur。
        cur = dag.in_range(VAR_SPECIAL, 1, 2, keypad_body, cur);
    }

    // ── Rule 9: special_mode_digits (tsf_keyevent.cpp:292-298) ──
    // F4c 第二刀：主键盘数字看 shift（8/9/0/6 → */(/)^，其余无效 Shift 数字 → ret_pass
    // 短路透传，避免落入规则 22 误插字符）；小键盘数字恒输出数字字符。
    {
        let dot = dag.ret_eat_step(Some(KeyIntent::Char('.')));
        let mut period_codes = codes_for(keys, LogicalKey::Period);
        period_codes.extend(codes_for(keys, LogicalKey::KeypadDecimal));
        let num_upper_dot = dag.match_codes(&period_codes, dot, cur);
        let num_upper_dot = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), num_upper_dot, cur);
        let num_upper_dot = dag.eq(VAR_SPECIAL, 2, num_upper_dot, cur);
        // 小键盘数字：Char('0'+d)（无 shift 语义）。
        let mut digit_body = num_upper_dot;
        for d in (0u8..=9).rev() {
            let leaf = dag.ret_eat_step(Some(KeyIntent::Char((b'0' + d) as char)));
            let codes = codes_for(keys, LogicalKey::NumpadDigit(d));
            digit_body = dag.match_codes(&codes, leaf, digit_body);
        }
        // 主键盘数字：shift → 8:'*',9:'(',0:')',6:'^'，其余 ret_pass；!shift → Char('0'+d)。
        for d in (0u8..=9).rev() {
            let char_leaf = dag.ret_eat_step(Some(KeyIntent::Char((b'0' + d) as char)));
            let shift_leaf = match d {
                8 => dag.ret_eat_step(Some(KeyIntent::Char('*'))),
                9 => dag.ret_eat_step(Some(KeyIntent::Char('('))),
                0 => dag.ret_eat_step(Some(KeyIntent::Char(')'))),
                6 => dag.ret_eat_step(Some(KeyIntent::Char('^'))),
                _ => dag.ret_pass(),
            };
            let digit_node = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), shift_leaf, char_leaf);
            let codes = codes_for(keys, LogicalKey::Digit(d));
            digit_body = dag.match_codes(&codes, digit_node, digit_body);
        }
        cur = dag.ne(VAR_SPECIAL, 0, digit_body, cur);
    }

    // ── Rule 8: pre_delete_user_candidate_hotkey (tsf_keyevent.cpp:267) ──
    {
        let del_indexed = dag.ret_eat_step(None);
        let mut d1_9_codes = Vec::with_capacity(9);
        for d in 1u8..=9 {
            d1_9_codes.extend(codes_for(keys, LogicalKey::Digit(d)));
        }
        let body = dag.match_codes(&d1_9_codes, del_indexed, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL | Mods::SHIFT), body, cur);
    }

    // ── Rule 7: pre_toggle_traditional (tsf_keyevent.cpp:261) ──
    if cfg.key_toggle_traditional.is_ascii_uppercase() {
        let toggle_trad = dag.ret_eat_step(Some(KeyIntent::ToggleTraditional));
        let target_codes = codes_for(keys, LogicalKey::Alpha(cfg.key_toggle_traditional));
        let body = dag.match_codes(&target_codes, toggle_trad, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL | Mods::SHIFT), body, cur);
    }

    // ── Rule 6: pre_toggle_punct (tsf_keyevent.cpp:257) ──
    if cfg.key_toggle_punct == 1 {
        let toggle_punct = dag.ret_eat_step(Some(KeyIntent::TogglePunct));
        let period_codes = codes_for(keys, LogicalKey::Period);
        let body = dag.match_codes(&period_codes, toggle_punct, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), body, cur);
    }

    // ── Rule 5: pre_toggle_fullwidth (tsf_keyevent.cpp:253) ──
    if cfg.key_toggle_fullwidth == 1 {
        let toggle_fw = dag.ret_eat_step(Some(KeyIntent::ToggleFullWidth));
        let space_codes = codes_for(keys, LogicalKey::Space);
        let body = dag.match_codes(&space_codes, toggle_fw, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
    }

    // ── Rule 4: pre_toggle_ascii_ctrl_space (tsf_keyevent.cpp:249) ──
    if cfg.key_toggle_ascii_ctrl_space {
        let toggle_ascii = dag.ret_eat_step(Some(KeyIntent::ToggleAscii));
        let space_codes = codes_for(keys, LogicalKey::Space);
        let body = dag.match_codes(&space_codes, toggle_ascii, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), body, cur);
    }

    // ── Rule 3: pre_shift_tap (tsf_keyevent.cpp:246) ──
    {
        let eat_shift = dag.ret_eat(None);
        let shift_codes = codes_for(keys, LogicalKey::Shift);
        cur = dag.match_codes(&shift_codes, eat_shift, cur);
    }

    // ── Rule 2: vim_escape_passthrough (tsf_keyevent.cpp:229-237, 243) ──
    {
        let mut ctrl_vim_codes = codes_for(keys, LogicalKey::Alpha(b'C'));
        ctrl_vim_codes.extend(codes_for(keys, LogicalKey::LeftBracket));
        let ctrl_vim = dag.match_codes(&ctrl_vim_codes, pass, cur);
        let check_ctrl = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), ctrl_vim, cur);
        let esc_codes = codes_for(keys, LogicalKey::Escape);
        let vim_body = dag.match_codes(&esc_codes, pass, check_ctrl);
        cur = dag.eq(VAR_MODE_VIM_APP, 1, vim_body, cur);
    }

    // ── Rule 1: secure_passthrough (N11) ──
    let root = dag.eq(VAR_MODE_SECURE, 1, pass, cur);

    dag.finalize(root)
}
