//! BUG-2026-12-12 回归：连续「下一页」不得静默进入组词态并重置页码。
//!
//! 复现步骤见 `docs/bugs/BUG_2026-12-12.md`。
//!
//! F2 修复（产品决策「测试为准」· 验收判据 #2）：废除「3 次翻页进组词」启发式，
//! `host.page()` 只发 PageNext/PagePrev；进组词交由 core::step 的部分选词增量组词。
//! `page_advances` 由 core::step 维护（非 PageNext 事件清零，含 PagePrev）并进 edit_state_hash。
//! 本测试已去 `#[ignore]`，并入常规回归集。

use std::path::Path;

use runtime::RuntimeHost;

fn host_with_dict() -> RuntimeHost {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let host = RuntimeHost::new_without_event_log();
    let dict = root.join("resources/system_dict.db");
    host.store().init_blocking(Some(dict.as_path()));
    let bigram = root.join("resources/bigram.db");
    if bigram.exists() {
        let _ = host.store().set_bigram_path(&bigram, 1, usize::MAX);
    }
    host
}

/// 连续三次「下一页」不应把 `in_compose` 置为 true，也不应把 `page_cursor` 归零。
#[test]
fn three_consecutive_page_next_must_not_enter_compose_or_reset_cursor() {
    let host = host_with_dict();
    if !host.store().is_ready() {
        eprintln!("system_dict.db 不可用，跳过（本测试依赖真实词库）");
        return;
    }

    let sid = host.create_session();
    for ch in "jiuyeyu".chars() {
        host.process_key(sid, ch);
    }

    let total = host.session_all_candidates(sid).len();
    assert!(total > 9, "候选数不足以翻页，用例前提不成立: total={total}");

    let p0 = host.session_edit_state(sid).page_cursor;
    assert!(
        !host.session_edit_state(sid).in_compose,
        "输入后不应在组词态"
    );

    host.page(sid, 1);
    let p1 = host.session_edit_state(sid).page_cursor;
    assert!(p1 > p0, "第一次「下一页」应推进页码");

    // 候选可能不足 3 页，第二次是否推进取决于页数，不作硬断言。
    host.page(sid, 1);
    // F2 修复后：第三次按下不再进组词，page_cursor 单调不减（钳在末页）。
    host.page(sid, 1);
    let st = host.session_edit_state(sid);

    assert!(
        !st.in_compose,
        "BUG-2026-12-12：连续翻页不应静默进入组词态（in_compose=true）"
    );
    assert!(
        st.page_cursor >= p1,
        "BUG-2026-12-12：页码被静默重置，第一次翻页后 page_cursor={p1}，三次翻页后 page_cursor={}",
        st.page_cursor
    );
}

/// F2 回归：PagePrev 必须清零 page_advances（修复旧逻辑把 Prev 也豁免清零、
/// 致 Next,Prev,Next,Next 误累计到 3 的 bug）。Next,Prev,Next,Next → page_advances==2 且不进组词。
#[test]
fn next_prev_next_next_resets_page_advances_and_not_compose() {
    let host = host_with_dict();
    if !host.store().is_ready() {
        eprintln!("system_dict.db 不可用，跳过（本测试依赖真实词库）");
        return;
    }

    let sid = host.create_session();
    for ch in "jiuyeyu".chars() {
        host.process_key(sid, ch);
    }
    let total = host.session_all_candidates(sid).len();
    assert!(total > 9, "候选数不足以翻页，用例前提不成立: total={total}");

    host.page(sid, 1); // PageNext → page_advances=1
    host.page(sid, -1); // PagePrev → 清零 page_advances=0（旧 bug：豁免不清）
    host.page(sid, 1); // PageNext → page_advances=1
    host.page(sid, 1); // PageNext → page_advances=2

    let st = host.session_edit_state(sid);
    assert!(
        !st.in_compose,
        "Next,Prev,Next,Next 不应进入组词态（F2 已废除翻页计数进组词）"
    );
    assert_eq!(
        st.page_advances, 2,
        "PagePrev 应清零 page_advances：Next,Prev,Next,Next → 2（旧 bug 豁免 Prev 会累计到 3）"
    );
}
