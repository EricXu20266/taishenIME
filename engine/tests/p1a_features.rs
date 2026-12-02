//! P1-A 综合验收集成测试：
//! - P1-A1：双拼整句解码 + 神经 LM 重排 + 增量组词
//! - P1-A2：16 字滚动上下文（跨句指代 + 标点/焦点清空）、整句选词学习、用户词库 LRU 裁剪
//! - P1-A3：词尾手滑纠错 12 项探针 + 整句级多音字误读（含正常读音保护与防污染）
//! - P1-A4：长句翻页槽位扩容（首屏 ≤3 整句、第 2 页次优整句）+ 领域热度/前台应用上下文

use std::path::PathBuf;
use taishen_engine::dictionary;
use taishen_engine::shuangpin::{Scheme, find_scheme};
use taishen_engine::{Engine, Source};

fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("engine parent")
        .join("resources")
}

fn init_full_resources() -> bool {
    let res = resources_dir();
    let db = res.join("system_dict.db");
    if !db.exists() {
        return false;
    }
    dictionary::init_blocking(Some(&db));
    let bg = res.join("bigram.db");
    if bg.exists() {
        let _ = dictionary::set_bigram(&bg, 1, usize::MAX);
    }
    let dom = res.join("domains");
    if dom.exists() {
        dictionary::set_domain_dict_path(Some(&dom));
    }
    let poly = res.join("polyphone_misread.txt");
    if poly.exists() {
        let _ = dictionary::load_polyphone_misread_file(&poly);
    }
    true
}

fn type_str(engine: &mut Engine, keys: &str) {
    engine.reset();
    for ch in keys.chars() {
        engine.process_key(ch);
    }
}

fn all_cands(engine: &Engine) -> Vec<String> {
    (0..engine.total_candidate_count())
        .filter_map(|i| engine.candidate_global(i).map(str::to_string))
        .collect()
}

fn encode_sentence(scheme: &Scheme, syls: &[&str]) -> String {
    let mut out = String::new();
    for &s in syls {
        let code = scheme
            .encode(s)
            .unwrap_or_else(|| panic!("scheme {} should encode syllable '{s}'", scheme.id));
        out.push_str(&code);
    }
    out
}

#[test]
fn p1a1_shuangpin_sentence_and_incremental_compose() {
    if !init_full_resources() {
        return;
    }
    // 1. mspy / sogou / flypy / zrm 长句直出 Top-1
    let cases: &[(&[&str], &str)] = &[
        (
            &["jin", "tian", "tian", "qi", "zhen", "hao"],
            "今天天气真好",
        ),
        (&["wo", "men", "zai", "bei", "jing"], "我们在北京"),
    ];
    for scheme_name in ["mspy", "sogou", "flypy", "zrm"] {
        let scheme = find_scheme(scheme_name).expect("valid scheme");
        let mut engine = Engine::new();
        engine.set_shuangpin_mode(true);
        assert!(engine.set_shuangpin_scheme(scheme_name));
        for &(syls, expected) in cases {
            let code = encode_sentence(scheme, syls);
            type_str(&mut engine, &code);
            let cands = all_cands(&engine);
            assert_eq!(
                cands.first().map(String::as_str),
                Some(expected),
                "双拼 {scheme_name} 输入 {code} 首位应为「{expected}」，实际前5: {:?}",
                &cands[..cands.len().min(5)]
            );
        }
    }

    // 2. 音节边界（xi'an 不误读为 xian=先）与英文混输（hello）
    let mspy = find_scheme("mspy").expect("mspy");
    let mut engine = Engine::new();
    engine.set_shuangpin_mode(true);
    engine.set_shuangpin_scheme("mspy");
    let xian_code = encode_sentence(mspy, &["xi", "an"]);
    type_str(&mut engine, &xian_code);
    let xian_cands = all_cands(&engine);
    assert!(
        xian_cands.iter().take(3).any(|w| w == "西安"),
        "双拼 mspy 输入 {xian_code}（xi'an）前3应含「西安」，实际: {:?}",
        &xian_cands[..xian_cands.len().min(5)]
    );

    type_str(&mut engine, "hello");
    let eng_cands = all_cands(&engine);
    assert!(
        eng_cands.iter().any(|w| w.eq_ignore_ascii_case("hello")),
        "双拼英文混输 hello 应保留英文候选，实际: {:?}",
        &eng_cands[..eng_cands.len().min(5)]
    );

    // 3. 奇数键打字中（jntmtmqivfh）与增量组词
    let full_code = encode_sentence(mspy, &["jin", "tian", "tian", "qi", "zhen", "hao"]);
    let odd_code = &full_code[..full_code.len() - 1];
    type_str(&mut engine, odd_code);
    assert!(
        !all_cands(&engine).is_empty(),
        "双拼奇数键输入 {odd_code} 应持续输出候选"
    );

    // 增量组词：在整句输入后选前缀引导词「今天」，应进入组词态继续拼剩余音节
    type_str(&mut engine, &full_code);
    let all = all_cands(&engine);
    let prefix_idx = all
        .iter()
        .position(|w| w == "今天")
        .expect("双拼长句应含前缀引导词「今天」");
    let page_size = engine.page_size();
    let target_page = prefix_idx / page_size;
    for _ in 0..target_page {
        engine.page(1);
    }
    let committed = engine.select_candidate(prefix_idx % page_size);
    assert_eq!(
        committed.as_deref(),
        Some("今天"),
        "双拼选中前缀词「今天」应冻结并返回已选段"
    );
    assert!(engine.compose_active(), "双拼前缀选段后应处于增量组词态");
    assert!(
        engine.compose_prefix().starts_with("今天"),
        "组词预览应以「今天」开头，实际: {}",
        engine.compose_prefix()
    );
    // 继续选完剩余音节并上屏
    let mut final_text = None;
    for _ in 0..8 {
        if !engine.compose_active() {
            break;
        }
        if let Some(t) = engine.select_candidate(0)
            && !engine.compose_active()
        {
            final_text = Some(t);
            break;
        }
    }
    let final_text = final_text.expect("双拼增量组词应能顺利完成上屏");
    assert!(
        final_text.starts_with("今天"),
        "增量组词最终上屏应保留已选前缀「今天」，实际: {final_text}"
    );
}

#[test]
fn p1a2_rolling_context_coreference_resets_and_lru_pruning() {
    if !init_full_resources() {
        return;
    }
    let mut engine = Engine::new();
    engine.clear_context();

    // 1. 16 字滚动上下文跨句指代：对比无上文 vs 上文「小猫很可爱」/「养了一只小猫」下
    //    `neural_lm` 对「它喜欢吃鱼」相对「他/她喜欢吃鱼」的显著正向增益，以及整句 Top-3 召回。
    let empty_scores = taishen_engine::neural_lm::score_candidates_global(
        "",
        &["它喜欢吃鱼", "他喜欢吃鱼", "她喜欢吃鱼"],
        taishen_engine::neural_lm::DEFAULT_MAX_TRIE_NODES,
    )
    .expect("neural_lm should be loaded in full resources");
    let cat_scores = taishen_engine::neural_lm::score_candidates_global(
        "小猫很可爱",
        &["它喜欢吃鱼", "他喜欢吃鱼", "她喜欢吃鱼"],
        taishen_engine::neural_lm::DEFAULT_MAX_TRIE_NODES,
    )
    .expect("neural_lm should score with rolling context");
    let empty_margin = empty_scores.scores[0] - empty_scores.scores[1].max(empty_scores.scores[2]);
    let cat_margin = cat_scores.scores[0] - cat_scores.scores[1].max(cat_scores.scores[2]);
    eprintln!(
        "[p1a2 coref] empty={:?} (margin={empty_margin:.3}) | cat={:?} (margin={cat_margin:.3})",
        empty_scores.scores, cat_scores.scores
    );
    assert!(
        cat_margin > empty_margin + 1.0,
        "传入滚动上文「小猫很可爱」后，neural_lm 对「它喜欢吃鱼」相对「他/她」的边际增益应显著提升 (>+1.0 nats)，实际 empty={empty_margin:.3} -> cat={cat_margin:.3}"
    );
    engine.record_external_commit("", "小猫很可爱");
    assert_eq!(engine.rolling_cjk_context(), "小猫很可爱");
    type_str(&mut engine, "taxihuanchiyu");
    let cands = all_cands(&engine);
    assert!(
        cands.iter().take(3).any(|w| w == "它喜欢吃鱼"),
        "滚动上文「小猫很可爱」下 taxihuanchiyu 前3应含「它喜欢吃鱼」，实际前5: {:?}",
        &cands[..cands.len().min(5)]
    );
    // 进一步验证：滚动上文能把跨句指代真实翻转至首位（测试动物上文 + ta 的强指向句）
    engine.clear_context();
    engine.record_external_commit("", "这只小猫特别可爱");
    type_str(&mut engine, "tahenxihuanchiyu");
    let cands2 = all_cands(&engine);
    assert_eq!(
        cands2.first().map(String::as_str),
        Some("它很喜欢吃鱼"),
        "滚动上文「这只小猫特别可爱」下 tahenxihuanchiyu 首位应翻转为「它很喜欢吃鱼」，实际前5: {:?}",
        &cands2[..cands2.len().min(5)]
    );

    // 1b. 整句边界在线学习：高频可信词块跨 2 次上屏触发专名/新词提权（使用独立临时 DB）
    {
        let tmp_learn =
            std::env::temp_dir().join(format!("taishen_p1a2_sentlearn_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&tmp_learn);
        dictionary::set_user_dict_path(Some(&tmp_learn));
        let mut e2 = Engine::new();
        for _ in 0..2 {
            type_str(&mut e2, "jintiantianqizhenhao");
            let _ = e2.select_candidate(0);
        }
        dictionary::flush_user_writes(true);
        assert!(
            dictionary::is_user_word("今天") || dictionary::is_user_word("天气"),
            "整句上屏后应将可信多字词块平滑学入用户词库"
        );
        dictionary::set_user_dict_path(None);
        let _ = std::fs::remove_file(&tmp_learn);
    }

    // 2. 句末标点与焦点切换必须清空滚动上下文
    engine.notify_punctuation('，');
    assert_eq!(
        engine.rolling_cjk_context(),
        "这只小猫特别可爱",
        "逗号不应清空句内滚动上下文"
    );
    engine.notify_punctuation('。');
    assert!(
        engine.rolling_cjk_context().is_empty(),
        "句号应清空滚动上下文"
    );

    engine.record_external_commit("", "小红今天非常开心");
    assert!(!engine.rolling_cjk_context().is_empty());
    engine.on_focus_changed();
    assert!(
        engine.rolling_cjk_context().is_empty(),
        "焦点切换应清空滚动上下文"
    );

    // 3. 16 字窗口截断验证
    engine.record_external_commit("", "一二三四五六七八九十甲乙丙丁戊己庚辛");
    assert_eq!(
        engine.rolling_cjk_context().chars().count(),
        16,
        "滚动上下文窗口应截断至 16 汉字"
    );
    assert_eq!(
        engine.rolling_cjk_context(),
        "三四五六七八九十甲乙丙丁戊己庚辛"
    );

    // 4. V0.8.2–0.8.3 用户词库 max_entries LRU 裁剪（使用独立临时 DB，测试完恢复默认配置）
    let tmp_db = std::env::temp_dir().join(format!("taishen_p1a2_lru_{}.db", std::process::id()));
    let _ = std::fs::remove_file(&tmp_db);
    dictionary::set_user_dict_max_entries(4);
    dictionary::set_user_dict_path(Some(&tmp_db));

    let entries = [
        ("laociyi", "老词一", 1u32),
        ("laocier", "老词二", 1),
        ("xinciyi", "新词一", 3),
        ("xincier", "新词二", 3),
        ("xincisan", "新词三", 4),
        ("xincisi", "新词四", 5),
    ];
    for &(py, word, times) in &entries {
        for _ in 0..times {
            dictionary::learn(py, word);
        }
    }
    dictionary::flush_user_writes(true);
    assert!(
        dictionary::user_dict_entry_count() <= 4,
        "运行时写入超限应自动裁剪至 max_entries=4，实际: {}",
        dictionary::user_dict_entry_count()
    );
    assert!(
        dictionary::is_user_word("新词四") && dictionary::is_user_word("新词三"),
        "高频最新用户词应保留"
    );
    assert!(
        !dictionary::is_user_word("老词一"),
        "最低频最旧用户词应被 LRU 淘汰"
    );

    // 模拟重启后从磁盘重载：验证磁盘上同样已清理
    dictionary::set_user_dict_path(None);
    dictionary::set_user_dict_path(Some(&tmp_db));
    assert!(
        dictionary::user_dict_entry_count() <= 4,
        "磁盘重载后词条数应仍 ≤ 4，实际: {}",
        dictionary::user_dict_entry_count()
    );
    assert!(
        dictionary::is_user_word("新词四") && !dictionary::is_user_word("老词一"),
        "磁盘持久化裁剪结果应与内存一致"
    );

    // 清理临时状态
    dictionary::set_user_dict_path(None);
    dictionary::set_user_dict_max_entries(dictionary::DEFAULT_USER_DICT_MAX_ENTRIES);
    let _ = std::fs::remove_file(&tmp_db);
}

#[test]
fn p1a3_typo_probe_and_sentence_polyphone() {
    if !init_full_resources() {
        return;
    }
    let mut engine = Engine::new();
    engine.clear_context();

    // 1. 12 项手滑错拼探针（验收目标 ≥9/12）
    let typo_cases: &[(&str, &str, usize)] = &[
        ("jiucup", "纠错", 3),
        ("tia", "太", 3),
        ("zhinengg", "智能", 3),
        ("lr", "了", 3),
        ("nihap", "你好", 3),
        ("shurufs", "输入法", 3),
        ("mingtisn", "明天", 3),
        ("pengyoi", "朋友", 3),
        ("diannso", "电脑", 3),
        ("zhpngguo", "中国", 3),
        ("meiganxi", "没关系", 3),
        ("zhongguoo", "中国", 3),
    ];
    let mut hits = 0usize;
    let mut misses = Vec::new();
    for &(py, expected, max_rank) in typo_cases {
        type_str(&mut engine, py);
        let cands = all_cands(&engine);
        if let Some(pos) = cands.iter().position(|w| w == expected)
            && pos < max_rank
        {
            hits += 1;
        } else {
            misses.push((
                py,
                expected,
                cands.iter().take(5).cloned().collect::<Vec<_>>(),
            ));
        }
    }
    assert!(
        hits >= 11,
        "12 项手滑错拼探针应命中 ≥11/12，实际 {hits}/12，未命中: {misses:?}"
    );

    // 额外校验：lr 的「了」绝不抢占精确简拼「例如」首位
    type_str(&mut engine, "lr");
    let lr_cands = all_cands(&engine);
    assert_ne!(
        lr_cands.first().map(String::as_str),
        Some("了"),
        "lr 首位必须保留正常双字简拼（如「例如」），实际前5: {:?}",
        &lr_cands[..lr_cands.len().min(5)]
    );
    assert!(
        lr_cands.iter().take(3).any(|w| w == "了"),
        "lr 前3应包含「了」，实际前5: {:?}",
        &lr_cands[..lr_cands.len().min(5)]
    );

    // 2. 整句级多音字误读救回
    for (py, expected) in [
        ("woyaodiaozhengyixia", "我要调整一下"),
        ("zhegefeichangchongyao", "这个非常重要"),
        ("zhegedongxihenbianyi", "这个东西很便宜"),
    ] {
        type_str(&mut engine, py);
        let cands = all_cands(&engine);
        assert!(
            cands.iter().take(3).any(|w| w == expected),
            "整句多音字误读 {py} 前3应含「{expected}」，实际前5: {:?}",
            &cands[..cands.len().min(5)]
        );
    }

    // 3. 正常读音零误伤保护
    for (py, expected) in [
        ("shoujiyaochongdianle", "手机要充电了"),
        ("qingjizhuzhegeshuzi", "请记住这个数字"),
        ("womenjizhongjingli", "我们集中精力"),
    ] {
        type_str(&mut engine, py);
        let cands = all_cands(&engine);
        assert_eq!(
            cands.first().map(String::as_str),
            Some(expected),
            "正常读音整句 {py} 首位应保持「{expected}」，实际前5: {:?}",
            &cands[..cands.len().min(5)]
        );
    }
    // bianyi 正常读音保护：绝不误出「代码便宜失败」，且「代码编译失败」稳居前3
    type_str(&mut engine, "daimabianyishibai");
    let bianyi_cands = all_cands(&engine);
    assert!(
        !bianyi_cands.iter().take(3).any(|w| w == "代码便宜失败"),
        "daimabianyishibai 前3不得被多音字误读「代码便宜失败」污染，实际前5: {:?}",
        &bianyi_cands[..bianyi_cands.len().min(5)]
    );
    assert!(
        bianyi_cands.iter().take(3).any(|w| w == "代码编译失败"),
        "daimabianyishibai 前3应包含「代码编译失败」，实际前5: {:?}",
        &bianyi_cands[..bianyi_cands.len().min(5)]
    );

    // 4. 误读整句上屏不污染用户词库（严禁把「调整」学在错误键 diaozheng 下）
    let tmp_db = std::env::temp_dir().join(format!("taishen_p1a3_poly_{}.db", std::process::id()));
    let _ = std::fs::remove_file(&tmp_db);
    dictionary::set_user_dict_path(Some(&tmp_db));
    type_str(&mut engine, "woyaodiaozhengyixia");
    let all = all_cands(&engine);
    if let Some(pos) = all.iter().position(|w| w == "我要调整一下")
        && pos < engine.page_size()
    {
        let _ = engine.select_candidate(pos);
    }
    assert_eq!(
        dictionary::user_word_count("diaozheng"),
        0,
        "多音字误读边不得将词条学入误读拼音键 diaozheng"
    );
    dictionary::set_user_dict_path(None);
    let _ = std::fs::remove_file(&tmp_db);
}

#[test]
fn p1a4_long_sentence_pagination_and_domain_context() {
    if !init_full_resources() {
        return;
    }
    let mut engine = Engine::new();
    engine.set_foreground_app("");
    engine.clear_context();

    // 1. 长句（≥5 音节）首屏严守 ≤3 条整句，且第 2 页起保留次优翻页整句（覆盖此前被截断的 #4~#10 长句召回）
    type_str(&mut engine, "fuwuduanjiekoufanhuichaoshixuyaochongshi");
    let all = all_cands(&engine);
    let page1_sent_count = (0..5.min(all.len()))
        .filter(|&i| engine.candidate_source(i) == Some(Source::Sentence))
        .count();
    let mut total_sent_count = page1_sent_count;
    for _ in 0..4 {
        let cnt = engine.page(1);
        if cnt == 0 {
            break;
        }
        total_sent_count += (0..cnt)
            .filter(|&i| engine.candidate_source(i) == Some(Source::Sentence))
            .count();
    }
    assert!(
        page1_sent_count <= 3,
        "长句首屏整句数必须 ≤3，实际: {page1_sent_count}，首屏: {:?}",
        &all[..all.len().min(5)]
    );
    assert!(
        total_sent_count >= 4,
        "长句总整句数应扩至第 2 页翻页槽位（≥4），实际: {total_sent_count}，前12: {:?}",
        &all[..all.len().min(12)]
    );
    // 验证盲测长句 B434：第 2 页翻页槽位召回「国产大飞机顺利完成商业首飞」且首屏不超 3 条整句
    type_str(&mut engine, "guochandafeijishunliwanchengshangyeshoufei");
    let b434_all = all_cands(&engine);
    let b434_p1_sent = (0..5.min(b434_all.len()))
        .filter(|&i| engine.candidate_source(i) == Some(Source::Sentence))
        .count();
    assert!(b434_p1_sent <= 3, "B434 首屏整句数必须 ≤3");
    assert!(
        b434_all.iter().any(|w| w == "国产大飞机顺利完成商业首飞"),
        "长句翻页槽位应召回「国产大飞机顺利完成商业首飞」，实际前12: {:?}",
        &b434_all[..b434_all.len().min(12)]
    );

    // 2. 前台应用上下文 + 领域热度有界加权与零基线验证
    let it_word = [
        "编译器",
        "正则表达式",
        "微服务",
        "分布式",
        "负载均衡",
        "操作系统",
    ]
    .into_iter()
    .find(|w| dictionary::word_domain_heat(w).is_some());
    if let Some(word) = it_word {
        assert!(
            dictionary::word_domain_context_bonus(word).abs() < 1e-9,
            "零配置基线下领域上下文加分应为 0.0"
        );
        engine.set_foreground_app("C:\\Program Files\\Microsoft VS Code\\Code.exe");
        let ide_bonus = dictionary::word_domain_context_bonus(word);
        assert!(
            ide_bonus > 0.3 && ide_bonus <= 1.5,
            "前台应用 Code.exe 应给予 IT 领域词「{word}」温和有界加分，实际: {ide_bonus}"
        );
        engine.set_foreground_app("notepad.exe");
        assert!(
            dictionary::word_domain_context_bonus(word).abs() < 1e-9,
            "切换到普通应用后应用领域加分应归零"
        );
        engine.set_foreground_app("");
    }
}
