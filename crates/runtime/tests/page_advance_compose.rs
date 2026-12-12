//! BUG-2026-12-12 回归：连续「下一页」不得静默进入组词态并重置页码。
//!
//! 复现步骤见 `docs/bugs/BUG_2026-12-12.md`。
//!
//! 当前标记 `#[ignore]`：修复前该测试必然失败，而仓库规则禁止提交红色测试。
//! 运行方式：
//!   `cargo test -p runtime --test page_advance_compose -- --ignored --nocapture`
//!
//! 修复后：移除 `#[ignore]`，并入常规回归集。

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
#[ignore = "复现 BUG-2026-12-12；修复后移除 ignore"]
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
    assert!(
        total > 9,
        "候选数不足以翻页，用例前提不成立: total={total}"
    );

    let p0 = host.session_edit_state(sid).page_cursor;
    assert!(!host.session_edit_state(sid).in_compose, "输入后不应在组词态");

    host.page(sid, 1);
    let p1 = host.session_edit_state(sid).page_cursor;
    assert_eq!(p1, p0 + 1, "第一次「下一页」应推进页码");

    host.page(sid, 1);
    let p2 = host.session_edit_state(sid).page_cursor;
    assert_eq!(p2, p1 + 1, "第二次「下一页」应推进页码");

    // 现状：第三次按下会进入组词态，并把 page_cursor 归零。
    host.page(sid, 1);
    let st = host.session_edit_state(sid);

    assert!(
        !st.in_compose,
        "BUG-2026-12-12：连续翻页不应静默进入组词态（in_compose=true）"
    );
    assert!(
        st.page_cursor >= p2,
        "BUG-2026-12-12：页码被静默重置，翻页前 page_cursor={p2}，翻页后 page_cursor={}",
        st.page_cursor
    );
}
