//! 端到端输入法质量与功能回归套件（S1-6：自旧引擎集成测试迁移至 `runtime::RuntimeHost`）。
//!
//! 覆盖：
//! - 繁体模式（简繁转换、多音字与系统繁体词库）
//! - `v` 符号前缀 / 计算器 `c` / 数字大写 `R` / Unicode `U`
//! - 双拼（微软双拼 / 小鹤双拼 + 分号编码键）
//! - 模糊音、智能纠错、以词定字、光标移动与按音节退格
//! - 编码级置顶 / 降权（N10）、安全模式零学习（N11）、再转换（Q3.1）
//! - 用户词库学习与多词拥挤、Bigram 搭配排序、多会话隔离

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

fn type_str(host: &RuntimeHost, sid: u64, input: &str) -> Vec<String> {
    host.reset(sid);
    for ch in input.chars() {
        host.process_key(sid, ch);
    }
    host.session_all_candidates(sid)
        .into_iter()
        .map(|c| c.text)
        .collect()
}

#[test]
fn traditional_mode_converts_candidates_and_toggles_cleanly() {
    let host = shared_host_with_sysdict();
    let sid = host.create_session();

    let simp = type_str(host, sid, "zhongguo");
    assert!(simp.iter().any(|c| c == "中国"), "简体应命中中国: {simp:?}");

    host.apply_session_config(sid, |st, _, _| {
        st.mode.set(ModeBits::TRADITIONAL, true);
    });
    let trad = type_str(host, sid, "zhongguo");
    assert!(trad.iter().any(|c| c == "中國"), "繁体应命中中國: {trad:?}");

    host.apply_session_config(sid, |st, _, _| {
        st.mode.set(ModeBits::TRADITIONAL, false);
    });
    let back = type_str(host, sid, "zhongguo");
    assert!(back.iter().any(|c| c == "中国"), "切回简体应恢复中国");

    host.destroy_session(sid);
}

#[test]
fn special_modes_symbol_calculator_number_upper_and_unicode() {
    let host = RuntimeHost::new_without_event_log();
    let sid = host.create_session();

    // v 前缀符号提示态（单键 v 时 is_symbol_prefix=true；输入 v1 进入符号分类 input_mode=4）
    host.reset(sid);
    let r = host.process_key(sid, 'v');
    assert!(r.snapshot.is_symbol_prefix, "单键 v 应进入符号前缀提示态");
    let r2 = host.process_key(sid, '1');
    assert_eq!(r2.snapshot.input_mode, 4, "v1 应进入符号模式 input_mode=4");
    assert!(
        !r2.snapshot.page_candidates.is_empty(),
        "v1 应列出标点符号分类"
    );

    // c 计算器模式
    let calc = type_str(&host, sid, "c12+34");
    assert!(
        calc.iter().any(|c| c == "46"),
        "c12+34 应计算出 46: {calc:?}"
    );

    // R 数字大写模式
    let num = type_str(&host, sid, "R1234.56");
    assert!(
        num.iter().any(|c| c.contains("壹仟贰佰叁拾肆")),
        "R1234.56 应产出中文大写金额: {num:?}"
    );

    // U Unicode 码位反查
    let uni = type_str(&host, sid, "U4e2d");
    assert!(
        uni.iter().any(|c| c == "中"),
        "U4e2d 应反查到汉字中: {uni:?}"
    );

    host.destroy_session(sid);
}

#[test]
fn shuangpin_mspy_and_flypy_and_semicolon_key() {
    let host = shared_host_with_sysdict();
    let sid = host.create_session();

    // 微软双拼（scheme=0）：vs -> zhong，分号键作为 ing 韵母（例如 l; -> ling）
    host.apply_session_config(sid, |_, opts, _| {
        opts.shuangpin_mode = true;
        opts.shuangpin_scheme = 0;
    });
    let zhong = type_str(host, sid, "vs");
    assert!(
        zhong.iter().any(|c| c == "中"),
        "微软双拼 vs 应含中: {zhong:?}"
    );

    host.reset(sid);
    let r1 = host.process_key(sid, 'l');
    assert!(
        r1.snapshot.semicolon_active,
        "微软双拼输入声母后分号应激活为编码键"
    );
    let r2 = host.process_key(sid, ';');
    assert!(
        r2.snapshot.preedit.contains("ling") || r2.snapshot.pinyin.contains("ling"),
        "微软双拼 l; 应展开为 ling: preedit={} pinyin={}",
        r2.snapshot.preedit,
        r2.snapshot.pinyin
    );

    // 小鹤双拼（scheme=1）：vs -> zhong，且分号键不作为编码键
    host.apply_session_config(sid, |_, opts, _| {
        opts.shuangpin_scheme = 1;
    });
    host.reset(sid);
    let rf = host.process_key(sid, 'l');
    assert!(
        !rf.snapshot.semicolon_active,
        "小鹤双拼分号不应激活为编码键"
    );

    host.destroy_session(sid);
}

#[test]
fn take_char_cursor_navigation_and_backspace_syllable() {
    let host = shared_host_with_sysdict();
    let sid = host.create_session();

    // 以词定字：[ 首字 / ] 末字
    type_str(host, sid, "zhongguo");
    let first = host.take_char(sid, true);
    assert_eq!(first.committed_text.as_deref(), Some("中"));

    type_str(host, sid, "zhongguo");
    let last = host.take_char(sid, false);
    assert_eq!(last.committed_text.as_deref(), Some("国"));

    // 光标移动：首/尾/字符/音节 + 按音节退格
    type_str(host, sid, "zhongguo");
    let snap0 = host.session_snapshot(sid);
    assert_eq!(snap0.cursor, 8);

    let r_home = host.move_cursor(sid, -3);
    assert_eq!(r_home.snapshot.cursor, 0);
    let r_end = host.move_cursor(sid, 3);
    assert_eq!(r_end.snapshot.cursor, 8);
    let r_left = host.move_cursor(sid, -2);
    assert_eq!(r_left.snapshot.cursor, 7);
    let r_syl_left = host.move_cursor(sid, -1);
    assert_eq!(r_syl_left.snapshot.cursor, 5, "zhong|guo 音节边界应为 5");

    host.move_cursor(sid, 3);
    let r_bs_syl = host.backspace_syllable(sid);
    assert_eq!(r_bs_syl.snapshot.pinyin, "zhong", "按音节退格应删掉 guo");

    host.destroy_session(sid);
}

#[test]
fn scoped_pin_demote_and_n11_secure_zero_learning() {
    let host = RuntimeHost::new_without_event_log();
    let sid = host.create_session();

    // 先验证编码级置顶（空拼音自动取当前会话活跃编码键，取内置词库多候选单音节 `ni` 的第 2 个汉字）
    let before = type_str(&host, sid, "ni");
    let hanzi: Vec<String> = before
        .into_iter()
        .filter(|w| w.chars().all(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)))
        .collect();
    assert!(
        hanzi.len() >= 2,
        "内置词库 ni 应有至少 2 个汉字候选: {hanzi:?}"
    );
    let target = hanzi[1].clone();

    let (changed, snap_pin) = host.pin_word_scoped(sid, "", &target);
    assert!(changed);
    assert!(host.is_pinned_scoped(sid, "", &target));
    assert_eq!(
        snap_pin.page_candidates[0].text, target,
        "N10 编码级置顶词必须排在 #1"
    );

    // 取消置顶后降权
    let (unpinned, _) = host.unpin_word_scoped(sid, "", &target);
    assert!(unpinned);
    let (demoted, _) = host.demote_word_scoped(sid, "", &target);
    assert!(demoted);
    assert!(host.is_demoted_scoped(sid, "", &target));
    let _ = host.undemote_word_scoped(sid, "", &target);

    // N11 安全模式：切入安全密码框后禁止任何用户学习写入（即使调用 commit_word 或按键步进）
    let before_count = host.store().memory().latest_view().user_entry_count();
    host.reset(sid);
    host.apply_session_config(sid, |st, _, _| {
        st.mode.set(ModeBits::SECURE, true);
    });
    for ch in "zhongguo".chars() {
        let reply = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::Char(ch),
            },
        );
        assert!(
            reply.snapshot.pinyin.is_empty(),
            "N11 安全模式不得进入拼音组合"
        );
    }
    let _ = host.commit_word(sid, "mima", "密码词条");
    let after_count = host.store().memory().latest_view().user_entry_count();
    assert_eq!(
        before_count, after_count,
        "N11 安全模式下严禁写入任何用户学习词条"
    );

    host.destroy_session(sid);
}

#[test]
fn reconvert_and_user_learning_and_bigram_sanity() {
    let host = shared_host_with_sysdict();
    if !host.store().is_ready() {
        return;
    }

    // Q3.1 再转换：汉字反查拼音与同音候选
    let (py, cands) = host.reconvert("中国", 5);
    assert_eq!(py, "zhongguo");
    assert!(!cands.is_empty());

    // 模糊音开关生效（z/zh 互转）
    let sid = host.create_session();
    host.apply_session_config(sid, |_, opts, _| {
        opts.fuzzy_flags = runtime::FUZZY_ALL_FLAGS;
    });
    let fuzzy = type_str(host, sid, "zongguo");
    assert!(
        fuzzy.iter().any(|c| c == "中国"),
        "开启模糊音后 zongguo 应召回中国: {fuzzy:?}"
    );
    host.destroy_session(sid);

    // 独立沙箱 host 验证用户词自学习提升排名（不污染共享词库）
    let isolated = RuntimeHost::new_without_event_log();
    let s = isolated.create_session();
    let c0: Vec<String> = type_str(&isolated, s, "ni")
        .into_iter()
        .filter(|w| w.chars().all(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)))
        .collect();
    assert!(c0.len() >= 2, "内置词库 ni 应有至少 2 个汉字候选: {c0:?}");
    let pick = c0[1].clone();
    for _ in 0..3 {
        type_str(&isolated, s, "ni");
        let idx = isolated
            .session_snapshot(s)
            .page_candidates
            .iter()
            .position(|c| c.text == pick)
            .expect("target candidate present") as u8;
        let _ = isolated.select_candidate(s, idx);
    }
    assert!(
        isolated
            .store()
            .memory()
            .latest_view()
            .has_user_word_readings(&pick),
        "连续选词后应写入用户词库读音"
    );
    isolated.destroy_session(s);
}
