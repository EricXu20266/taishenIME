//! 组词选字一致性回归：
//! 1. 进入组词时冻结的文本必须是用户选中的候选，不能重解析为拼音切片 top1；
//! 2. 冻结后每轮组词候选首位必须是当前音节单字（逐字推进）；
//! 3. 翻页选字上屏文本与屏幕候选 + 已冻结前缀一致。

use std::path::Path;

use protocol::{InputEvent, KeyIntent};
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

fn setup(host: &RuntimeHost, sid: u64, py: &str, pages: usize) {
    let _ = host.reset(sid);
    for ch in py.chars() {
        host.process_key(sid, ch);
    }
    for _ in 0..pages {
        host.page(sid, 1);
    }
}

fn select(host: &RuntimeHost, sid: u64, digit: u8) -> runtime::StepReply {
    host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::SelectDigit(digit),
        },
    )
}

#[test]
fn compose_freezes_user_selected_candidate_and_keeps_single_char_first() {
    let host = host_with_dict();
    if !host.store().is_ready() {
        eprintln!("system_dict.db 不可用，跳过（本测试依赖真实词库）");
        return;
    }
    let sid = host.create_session();
    let py = "zhongguorenmin";

    // 翻到第 2 页选第 1 项（非 top1 的部分选段候选，如「种」）
    setup(&host, sid, py, 1);
    let before = host.session_snapshot(sid);
    let chosen = before.page_candidates[0].text.clone();
    let reply = select(&host, sid, 1);
    assert!(
        reply.snapshot.in_compose,
        "第 2 页首项应为部分选段候选并进入组词态，实际候选={:?}",
        before
            .page_candidates
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        reply.snapshot.compose_prefix, chosen,
        "组词冻结文本必须是用户选中的候选，不能回退为拼音切片 top1"
    );

    // 冻结后每轮候选首位必须是当前音节单字
    let after = host.session_snapshot(sid);
    assert!(!after.page_candidates.is_empty(), "组词态应有剩余候选");
    assert_eq!(
        after.page_candidates[0].text.chars().count(),
        1,
        "组词冻结后候选首位必须是单字（逐字推进），实际首位={:?}",
        after.page_candidates[0].text
    );

    // 翻页选字：上屏 / 新冻结前缀必须与「已冻结前缀 + 屏上候选」一致
    for digit in 1..=after.page_candidates.len().min(4) as u8 {
        setup(&host, sid, py, 1);
        let _ = select(&host, sid, 1);
        host.page(sid, 1);
        let page_snapshot = host.session_snapshot(sid);
        assert!(page_snapshot.in_compose, "翻页后应保持组词态");
        let shown = page_snapshot.page_candidates[(digit - 1) as usize]
            .text
            .clone();
        let reply2 = select(&host, sid, digit);
        match reply2.committed_text.as_deref() {
            Some(committed) if !committed.is_empty() => {
                let expected = format!("{}{}", page_snapshot.compose_prefix, shown);
                assert_eq!(
                    committed, expected,
                    "翻页选字上屏必须等于已冻结前缀 + 屏上候选"
                );
            }
            _ => {
                // 未上屏时仍留在组词态，新冻结文本应为 前缀 + 选中候选
                assert!(reply2.snapshot.in_compose);
                let expected_prefix = format!("{}{}", page_snapshot.compose_prefix, shown);
                assert_eq!(
                    reply2.snapshot.compose_prefix, expected_prefix,
                    "中间段冻结文本必须包含用户刚选中的候选"
                );
            }
        }
    }
}
