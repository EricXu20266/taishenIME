use std::path::Path;
use std::sync::OnceLock;

use protocol::{InputEvent, KeyIntent, ModeBits};
use runtime::RuntimeHost;

fn shared_host_with_sysdict() -> &'static RuntimeHost {
    static HOST: OnceLock<RuntimeHost> = OnceLock::new();
    HOST.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let host = RuntimeHost::new_without_event_log();
        let dict = root.join("resources/system_dict.db");
        if dict.exists() {
            host.store().init_blocking(Some(dict.as_path()));
        } else {
            host.store().init_blocking(None);
        }
        let bigram = root.join("resources/bigram.db");
        if bigram.exists() {
            let _ = host.store().set_bigram_path(&bigram, 1, usize::MAX);
        }
        host
    })
}

fn isolated_host_with_sysdict() -> RuntimeHost {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let host = RuntimeHost::new_without_event_log();
    let dict = root.join("resources/system_dict.db");
    if dict.exists() {
        host.store().init_blocking(Some(dict.as_path()));
    } else {
        host.store().init_blocking(None);
    }
    host
}

fn type_all_candidates(host: &RuntimeHost, sid: u64, input: &str) -> Vec<String> {
    host.reset(sid);
    for ch in input.chars() {
        host.process_key(sid, ch);
    }
    host.session_all_candidates(sid)
        .into_iter()
        .map(|c| c.text)
        .collect()
}

fn collect_all_paged_candidates(host: &RuntimeHost, sid: u64) -> (usize, Vec<String>) {
    let mut pages = 0usize;
    let mut seen = Vec::new();
    loop {
        let snap = host.session_snapshot(sid);
        pages += 1;
        for item in &snap.page_candidates {
            seen.push(item.text.clone());
        }
        let prev_page = snap.current_page;
        let reply = host.page(sid, 1);
        if !reply.consumed || reply.snapshot.current_page == prev_page || pages > 64 {
            break;
        }
    }
    (pages, seen)
}

#[test]
fn youqianjishen_paging_exposes_all_you_single_chars_and_completes_compose() {
    let host = shared_host_with_sysdict();
    if !host.store().is_ready() {
        return;
    }
    let sid = host.create_session();

    let single_you: Vec<String> = type_all_candidates(host, sid, "you")
        .into_iter()
        .filter(|w| w.chars().count() == 1)
        .collect();
    assert!(
        single_you.len() >= 30,
        "真实词库 you 应至少有 30 个单字，实际={}",
        single_you.len()
    );

    host.reset(sid);
    for ch in "youqianjishen".chars() {
        host.process_key(sid, ch);
    }
    let (pages, paged) = collect_all_paged_candidates(host, sid);
    assert!(
        pages >= 5,
        "youqianjishen 翻页页数不应被截成 2 页，实际 pages={pages}, total={}",
        paged.len()
    );
    for target in ["尤", "忧", "优", "犹", "友", "幼", "幽", "悠"] {
        assert!(
            paged.iter().any(|w| w == target),
            "youqianjishen 翻页应能找到首音节单字「{target}」，实际候选数={}",
            paged.len()
        );
    }

    host.reset(sid);
    for ch in "youqianjishen".chars() {
        host.process_key(sid, ch);
    }
    let idx_you = host
        .session_all_candidates(sid)
        .iter()
        .position(|c| c.text == "悠")
        .expect("youqianjishen 应包含「悠」");
    let page_size = usize::from(host.session_snapshot(sid).page_size);
    for _ in 0..(idx_you / page_size) {
        let r = host.page(sid, 1);
        assert!(r.consumed);
    }
    let pick_you = host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::SelectDigit((idx_you % page_size + 1) as u8),
        },
    );
    assert!(pick_you.snapshot.in_compose);
    assert_eq!(pick_you.snapshot.compose_prefix, "悠");

    let qian_cands = host.session_all_candidates(sid);
    assert!(
        qian_cands.iter().any(|c| c.text == "浅") && qian_cands.iter().any(|c| c.text == "潜"),
        "组词第二段 qianjishen 应可翻页到达「浅」「潜」"
    );

    host.destroy_session(sid);
}

#[test]
fn fule_jitoubailian_and_single_syllable_ji_preserve_all_single_chars() {
    let host = shared_host_with_sysdict();
    if !host.store().is_ready() {
        return;
    }
    let sid = host.create_session();

    for fuzzy_flags in [0u32, runtime::FUZZY_ALL_FLAGS] {
        host.apply_session_config(sid, |_, opts, _| {
            opts.page_size = 7;
            opts.max_pages = 8;
            opts.fuzzy_flags = fuzzy_flags;
        });
        let fule = type_all_candidates(host, sid, "fule");
        assert!(
            fule.iter().any(|w| w == "服"),
            "fule (fuzzy={fuzzy_flags:#x}) 翻页必须可达单字「服」，实际单字数={}",
            fule.iter().filter(|w| w.chars().count() == 1).count()
        );
    }

    host.apply_session_config(sid, |_, opts, _| {
        opts.page_size = 7;
        opts.max_pages = 8;
        opts.fuzzy_flags = 0;
    });

    let jitou = type_all_candidates(host, sid, "jitoubailian");
    let jitou_singles: Vec<&String> = jitou.iter().filter(|w| w.chars().count() == 1).collect();
    assert!(
        jitou_singles.len() >= 100,
        "jitoubailian 应保留完整 ji 首音节单字，实际={}",
        jitou_singles.len()
    );
    for ch in ["急", "机", "鸡", "记", "积", "寂"] {
        assert!(jitou.iter().any(|w| w == ch), "jitoubailian 应可达「{ch}」");
    }

    let ji_cands = type_all_candidates(host, sid, "ji");
    let ji_singles: Vec<&String> = ji_cands.iter().filter(|w| w.chars().count() == 1).collect();
    assert!(
        ji_singles.len() >= 100,
        "单音节 ji 不应在 56 条处截断单字，实际单字数={}",
        ji_singles.len()
    );
    for ch in ["迹", "饥", "姬", "稽", "寂"] {
        assert!(
            ji_cands.iter().any(|w| w == ch),
            "单音节 ji 翻页应可达第 57 位之后的单字「{ch}」"
        );
    }

    host.destroy_session(sid);
}

#[test]
fn shuangpin_multisyllable_reaches_all_first_chars_and_keeps_compose_boundary() {
    let host = shared_host_with_sysdict();
    if !host.store().is_ready() {
        return;
    }
    let sid = host.create_session();
    host.apply_session_config(sid, |_, opts, _| {
        opts.shuangpin_mode = true;
        opts.shuangpin_scheme = 0;
    });

    // mspy: yb=you, qm=qian, ji=ji, uf=shen
    let sp_cands = type_all_candidates(host, sid, "ybqmjiuf");
    for ch in ["有", "由", "游", "尤", "优", "犹", "友", "悠"] {
        assert!(
            sp_cands.iter().any(|w| w == ch),
            "双拼多音节 ybqmjiuf 翻页应可达「{ch}」，实际候选数={}",
            sp_cands.len()
        );
    }

    // mspy: ve=zhe, xi=xi, oj=an -> 选「这」后剩余 xi + an 必须保留音节边界 xi'an，不能粘成单音节 xian
    let _ = type_all_candidates(host, sid, "vexioj");
    let zhe_idx = host
        .session_all_candidates(sid)
        .iter()
        .position(|c| c.text == "这")
        .expect("vexioj 应含首音节单字「这」");
    let page_size = usize::from(host.session_snapshot(sid).page_size);
    for _ in 0..(zhe_idx / page_size) {
        host.page(sid, 1);
    }
    let pick = host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::SelectDigit((zhe_idx % page_size + 1) as u8),
        },
    );
    assert!(pick.snapshot.in_compose);
    let rem_cands: Vec<String> = host
        .session_all_candidates(sid)
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(
        rem_cands.iter().any(|w| w == "西" || w == "西安"),
        "双拼组词剩余 xi+an 必须按 xi'an 召回「西/西安」，而非单音节 xian: {:?}",
        &rem_cands[..rem_cands.len().min(10)]
    );
    assert!(
        rem_cands.first().map(String::as_str) != Some("现")
            && rem_cands.first().map(String::as_str) != Some("先"),
        "双拼组词剩余 xi+an 首位不得退化为单音节 xian 候选: {:?}",
        &rem_cands[..rem_cands.len().min(10)]
    );

    host.destroy_session(sid);
}

#[test]
fn shuangpin_learning_uses_canonical_full_pinyin_not_raw_keys() {
    let host = isolated_host_with_sysdict();
    if !host.store().is_ready() {
        return;
    }
    let sid = host.create_session();
    host.apply_session_config(sid, |_, opts, _| {
        opts.shuangpin_mode = true;
        opts.shuangpin_scheme = 0;
    });

    // mspy: vs=zhong, go=guo -> 选「中国」必须按规范全拼 zhongguo 学习
    let cands = type_all_candidates(&host, sid, "vsgo");
    let idx = cands
        .iter()
        .position(|w| w == "中国")
        .expect("mspy vsgo 应命中中国");
    let page_size = usize::from(host.session_snapshot(sid).page_size);
    for _ in 0..(idx / page_size) {
        host.page(sid, 1);
    }
    let reply = host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::SelectDigit((idx % page_size + 1) as u8),
        },
    );
    assert_eq!(reply.committed_text.as_deref(), Some("中国"));

    let view = host.store().memory().latest_view();
    let readings = view.user_word_readings("中国");
    assert!(
        readings.iter().any(|(py, _, _)| py == "zhongguo"),
        "双拼选词「中国」应写入规范全拼 zhongguo，实际 readings={readings:?}"
    );
    assert!(
        !readings.iter().any(|(py, _, _)| py == "vsgo"),
        "双拼选词严禁写入原始双拼键 vsgo: {readings:?}"
    );

    // 歧义双拼键 mspy lo -> [lo, luo]：选「落」必须匹配到规范读音 luo
    let lo_cands = type_all_candidates(&host, sid, "lo");
    if let Some(luo_idx) = lo_cands.iter().position(|w| w == "落") {
        let ps = usize::from(host.session_snapshot(sid).page_size);
        for _ in 0..(luo_idx / ps) {
            host.page(sid, 1);
        }
        let r_luo = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::SelectDigit((luo_idx % ps + 1) as u8),
            },
        );
        assert_eq!(r_luo.committed_text.as_deref(), Some("落"));
        let luo_view = host.store().memory().latest_view();
        let luo_readings = luo_view.user_word_readings("落");
        assert!(
            luo_readings.iter().any(|(py, _, _)| py == "luo"),
            "歧义双拼 lo 选「落」应学习为 luo，实际 readings={luo_readings:?}"
        );
    }

    host.destroy_session(sid);
}

#[test]
fn in_compose_cursor_delete_commit_char_and_select_edge_preserve_invariants() {
    let host = shared_host_with_sysdict();
    if !host.store().is_ready() {
        return;
    }
    let sid = host.create_session();

    let enter_compose = |h: &RuntimeHost, s: u64| {
        h.reset(s);
        for ch in "youqianjishen".chars() {
            h.process_key(s, ch);
        }
        let idx = h
            .session_all_candidates(s)
            .iter()
            .position(|c| c.text == "由")
            .expect("youqianjishen 应含「由」");
        let ps = usize::from(h.session_snapshot(s).page_size);
        for _ in 0..(idx / ps) {
            h.page(s, 1);
        }
        let r = h.step_event(
            s,
            InputEvent::Key {
                intent: KeyIntent::SelectDigit((idx % ps + 1) as u8),
            },
        );
        assert!(r.snapshot.in_compose);
        assert_eq!(r.snapshot.compose_prefix, "由");
    };

    // 1) 光标移动不得侵入已冻结前缀，Delete 不得破坏 compose_stack / compose_text
    enter_compose(host, sid);
    host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::MoveHome,
        },
    );
    let st_after_home = host.session_edit_state(sid);
    let frozen: usize = st_after_home
        .compose_stack
        .iter()
        .map(|&n| usize::from(n))
        .sum();
    assert!(
        usize::from(st_after_home.cursor) >= frozen,
        "组词态 MoveHome 光标不得进入已冻结前缀: cursor={}, frozen={frozen}",
        st_after_home.cursor
    );
    host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::MoveLeft,
        },
    );
    let st_after_left = host.session_edit_state(sid);
    assert!(
        usize::from(st_after_left.cursor) >= frozen,
        "组词态 MoveLeft 光标不得进入已冻结前缀: cursor={}, frozen={frozen}",
        st_after_left.cursor
    );
    host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::Delete,
        },
    );
    let st_after_del = host.session_edit_state(sid);
    let frozen_after_del: usize = st_after_del
        .compose_stack
        .iter()
        .map(|&n| usize::from(n))
        .sum();
    assert!(
        !st_after_del.in_compose
            || (frozen_after_del < st_after_del.buffer.len()
                && st_after_del.buffer[..frozen_after_del]
                    .iter()
                    .collect::<String>()
                    == "you"),
        "组词态 Delete 不得破坏已冻结缓冲段: in_compose={}, buf={:?}, frozen={frozen_after_del}",
        st_after_del.in_compose,
        st_after_del.buffer
    );

    // 2) 组词态 Shift/CapsLock CommitChar 必须保留 rolling_cjk 上文
    enter_compose(host, sid);
    host.apply_session_config(sid, |st, _, _| {
        st.mode.set(ModeBits::ASCII, false);
        st.rolling_cjk.clear();
    });
    let r_cc = host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::CommitChar('A'),
        },
    );
    assert_eq!(r_cc.committed_text.as_deref(), Some("由A"));
    let rolling: String = host.session_edit_state(sid).rolling_cjk.iter().collect();
    assert!(
        rolling.ends_with('由'),
        "组词态 CommitChar 应将已选前缀写入 rolling_cjk，实际={rolling:?}"
    );

    // 3) 组词态以词定字（[/]）不得丢弃已选 compose_prefix
    enter_compose(host, sid);
    let first_cand = host.session_snapshot(sid).page_candidates[0].text.clone();
    let expected_ch = first_cand.chars().next().unwrap();
    let r_edge = host.step_event(
        sid,
        InputEvent::Key {
            intent: KeyIntent::SelectEdgeLeft,
        },
    );
    assert_eq!(
        r_edge.committed_text.as_deref(),
        Some(format!("由{expected_ch}").as_str()),
        "组词态 SelectEdgeLeft 不得丢弃已冻结前缀"
    );

    host.destroy_session(sid);
}
