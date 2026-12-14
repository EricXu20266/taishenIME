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
    VAR_PAGE_LEN, VAR_SEMICOLON_ACTIVE, VAR_SPECIAL, VAR_SYMBOL_PREFIX,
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

/// 编译整张无回跳判定 DAG（按 `classify.toml` 26 条规则自底向上构造）。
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

    // ── Rule 25: escape_pass_when_idle (tsf_keyevent.cpp:392-394) ──
    let esc_codes = codes_for(keys, LogicalKey::Escape);
    cur = dag.match_codes(&esc_codes, pass, cur);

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

    // ── Rule 22: digit_in_buffer_or_compose → F1 收窄：特殊模式或符号前缀态数字按字符吞键 ──
    //     旧条件 `in_compose || !buffer_empty` 会把正常拼音的数字选词误判为字符（审计 P0-2）。
    {
        let digits_body = build_all_digits_char(&mut dag, keys, cur);
        let if_symbol = dag.eq(VAR_SYMBOL_PREFIX, 1, digits_body, cur);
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
        let tab = dag.ret_eat_step(None);
        let mv_left = dag.ret_eat_step(Some(KeyIntent::MoveLeft));
        let mv_right = dag.ret_eat_step(Some(KeyIntent::MoveRight));
        let mv_home = dag.ret_eat_step(Some(KeyIntent::MoveHome));
        let mv_end = dag.ret_eat_step(Some(KeyIntent::MoveEnd));
        let left = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_left, cur);
        let right = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_right, cur);
        // Ctrl+Backspace 是「删音节」，KeyIntent 缺该变体（S0.5-2 §五）：
        // ctrl 时返回 EatAndStep+None，由 server 16 路由执行 BackspaceSyllable（与 Tab/删词同约定）。
        let bs_ctrl_none = dag.ret_eat_step(None);
        let ctrl_bs = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), bs_ctrl_none, bs);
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
    {
        let mut lower_dispatch = pass;
        let mut upper_dispatch = pass;
        let mut all_alpha_codes = Vec::with_capacity(26);
        for b in (b'A'..=b'Z').rev() {
            let codes = codes_for(keys, LogicalKey::Alpha(b));
            let lo_leaf = dag.ret_eat_step(Some(KeyIntent::Char(b.to_ascii_lowercase() as char)));
            let hi_leaf = dag.ret_eat_step(Some(KeyIntent::Char(b as char)));
            lower_dispatch = dag.match_codes(&codes, lo_leaf, lower_dispatch);
            upper_dispatch = dag.match_codes(&codes, hi_leaf, upper_dispatch);
            all_alpha_codes.extend(codes);
        }
        let by_caps = dag.eq(VAR_CAPS, 0, lower_dispatch, upper_dispatch);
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
            (LogicalKey::KeypadAdd, dag.exec_mealy(crate::mealy::PUNCT_KEYPAD_ADD)),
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
    {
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
    {
        let c_plus = dag.ret_eat_step(Some(KeyIntent::Char('+')));
        let c_eq = dag.ret_eat_step(Some(KeyIntent::Char('=')));
        let eq_plus = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), c_plus, c_eq);
        let c_minus = dag.ret_eat_step(Some(KeyIntent::Char('-')));
        let c_slash = dag.ret_eat_step(Some(KeyIntent::Char('/')));
        let c_dot = dag.ret_eat_step(Some(KeyIntent::Char('.')));
        let c_quote = dag.ret_eat_step(Some(KeyIntent::Char('\'')));
        let c_bslash = dag.ret_eat_step(Some(KeyIntent::Char('\\')));
        let c_oem8 = dag.ret_eat_step(None);
        let c_mul = dag.ret_eat_step(Some(KeyIntent::Char('*')));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::Equal, eq_plus),
                (LogicalKey::Minus, c_minus),
                (LogicalKey::Slash, c_slash),
                (LogicalKey::Period, c_dot),
                (LogicalKey::Quote, c_quote),
                (LogicalKey::Backslash, c_bslash),
                (LogicalKey::Oem8, c_oem8),
                (LogicalKey::KeypadAdd, c_plus),
                (LogicalKey::KeypadSubtract, c_minus),
                (LogicalKey::KeypadMultiply, c_mul),
                (LogicalKey::KeypadDivide, c_slash),
                (LogicalKey::KeypadDecimal, c_dot),
            ],
            cur,
        );
        cur = dag.eq(VAR_SPECIAL, 1, body, cur);
    }

    // ── Rule 9: special_mode_digits (tsf_keyevent.cpp:292-298) ──
    {
        let dot = dag.ret_eat_step(Some(KeyIntent::Char('.')));
        let mut period_codes = codes_for(keys, LogicalKey::Period);
        period_codes.extend(codes_for(keys, LogicalKey::KeypadDecimal));
        let num_upper_dot = dag.match_codes(&period_codes, dot, cur);
        let num_upper_dot = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), num_upper_dot, cur);
        let num_upper_dot = dag.eq(VAR_SPECIAL, 2, num_upper_dot, cur);
        let digits_or_dot = build_all_digits_char(&mut dag, keys, num_upper_dot);
        cur = dag.ne(VAR_SPECIAL, 0, digits_or_dot, cur);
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