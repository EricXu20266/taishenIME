//! 2026-11-26 候选排序、单声母/简拼热词自动学习与右键提降权引擎侧回归测试。
//!
//! 覆盖：
//! 1. `chongzhi`：精确词「充值」居首（模糊音开/关均不被 弘治/虫子 反超），且 `fangyi`/`zhengze` 不被删字劫持
//! 2. `youjian` / `zuojian`：无用户词库时精确词「右键」「左键」进入首屏（前 5），不被冷门领域/中频前缀扩展挤出
//! 3. 单声母 / 简拼 / 补全选词自动学习回规范全拼（`l→了` 记 `le`、`srf→输入法` 记 `shurufa`、
//!    `hou→后面` 记 `houmian`、`h→行` 记 `hang`、`x→行` 记 `xing`），且不写入残缺别名行、拦截错拼
//! 4. 拥挤用户词库下（`lai=234/li=35/la=30/lun=30/le=10`）单声母 `l` 首位为「了」，且持续选字正常累加频次
//! 5. 置顶/降权互斥（已降权词置顶立即生效、已置顶词降权立即压出）+ 删除用户词同步清理 `is_user_word`

use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use taishen_engine::{Engine, dictionary};

struct TempDbGuard(PathBuf);

impl TempDbGuard {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(name);
        cleanup_db_files(&p);
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDbGuard {
    fn drop(&mut self) {
        dictionary::write_back::flush(true);
        dictionary::clear_user_words();
        dictionary::set_user_dict_path(None);
        cleanup_db_files(&self.0);
    }
}

fn cleanup_db_files(p: &Path) {
    let _ = std::fs::remove_file(p);
    let _ = std::fs::remove_file(p.with_extension("db-wal"));
    let _ = std::fs::remove_file(p.with_extension("db-shm"));
}

fn init_real_dict() {
    let dict = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("resources/system_dict.db");
    dictionary::init(Some(dict.as_path()));
    for _ in 0..600 {
        if dictionary::is_ready() && dictionary::is_common_word("你好") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        dictionary::is_ready() && dictionary::is_common_word("你好"),
        "真实词库与常用词表应就绪"
    );
}

fn load_user_rows_at(db_path: &Path, rows: &[(&str, &str, u32, i64)]) {
    dictionary::write_back::flush(true);
    dictionary::set_user_dict_path(None);
    cleanup_db_files(db_path);
    {
        let conn = Connection::open(db_path).expect("创建临时用户词库失败");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS user_dict (
                pinyin TEXT NOT NULL,
                word TEXT NOT NULL,
                frequency INTEGER DEFAULT 1,
                last_used INTEGER DEFAULT 0,
                PRIMARY KEY (pinyin, word)
            );",
        )
        .expect("建表 user_dict 失败");
        for &(py, word, freq, ts) in rows {
            conn.execute(
                "INSERT OR REPLACE INTO user_dict (pinyin, word, frequency, last_used) VALUES (?1, ?2, ?3, ?4)",
                params![py, word, freq, ts],
            )
            .expect("插入用户词条失败");
        }
    }
    dictionary::set_user_dict_path(Some(db_path));
}

fn load_user_rows(db_path: &Path, rows: &[(&str, &str, u32)]) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let dated: Vec<(&str, &str, u32, i64)> = rows.iter().map(|&(p, w, f)| (p, w, f, now)).collect();
    load_user_rows_at(db_path, &dated);
}

fn top_candidates(engine: &mut Engine, input: &str, limit: usize) -> Vec<String> {
    engine.reset();
    engine.set_candidate_limit(limit);
    for ch in input.chars() {
        engine.process_key(ch);
    }
    (0..engine.candidate_count())
        .filter_map(|i| engine.candidate(i).map(|s| s.to_string()))
        .collect()
}

#[test]
fn candidate_quality_and_learning_regressions() {
    init_real_dict();
    dictionary::clear_user_words();
    let db = TempDbGuard::new("taishen_test_quality_20261126.db");
    dictionary::set_user_dict_path(None);

    // ── 1. chongzhi / fangyi / zhengze：不被删字纠错或非常用模糊音劫持 ──────────
    for fuzzy in [false, true] {
        let mut e = Engine::new();
        e.set_fuzzy_enabled(fuzzy);
        let cz = top_candidates(&mut e, "chongzhi", 5);
        assert_eq!(
            cz.first().map(String::as_str),
            Some("充值"),
            "fuzzy={fuzzy} 时 chongzhi 首位应为 充值：{cz:?}"
        );
        assert!(
            !cz.iter().any(|w| w == "弘治" || w == "虫子"),
            "fuzzy={fuzzy} 时 chongzhi 首屏不应被 弘治/虫子 抢占：{cz:?}"
        );

        let fy = top_candidates(&mut e, "fangyi", 5);
        if !fuzzy {
            assert_eq!(
                fy.first().map(String::as_str),
                Some("防疫"),
                "fuzzy=false 时 fangyi 首位应为 防疫：{fy:?}"
            );
        } else {
            assert!(
                fy.iter().take(2).any(|w| w == "防疫"),
                "fuzzy=true 时 fangyi 前 2 应含 防疫：{fy:?}"
            );
        }

        let zz = top_candidates(&mut e, "zhengze", 5);
        assert_eq!(
            zz.first().map(String::as_str),
            Some("正则"),
            "fuzzy={fuzzy} 时 zhengze 首位应为 正则：{zz:?}"
        );
    }

    // ── 2. youjian / zuojian：无用户词库时精确词进入前 5（首屏可见）─────────────
    {
        let mut e = Engine::new();
        let yj = top_candidates(&mut e, "youjian", 5);
        // 2026-12-03：1f1f558 把 youjian→右键 收进 common 词表（近 7 日高频热词），
        // common 层优先级高于 system_dict 的「邮件」，首位变化属预期而非回归。
        // 断言不再绑定词库分布快照的先后，只要求两个精确词都落在首屏。
        assert!(
            yj.iter().take(3).any(|w| w == "右键") && yj.iter().take(3).any(|w| w == "邮件"),
            "youjian 前 3 应同时包含精确词 右键/邮件：{yj:?}"
        );

        let zj = top_candidates(&mut e, "zuojian", 5);
        assert!(
            zj.iter().any(|w| w == "左键"),
            "无用户词库时 zuojian 前 5 应包含精确词 左键：{zj:?}"
        );
    }

    // ── 3. 单声母 / 简拼 / 补全学习自动落到规范全拼，且拦截错拼 ─────────────────
    load_user_rows(db.path(), &[]);
    {
        let mut e = Engine::new();
        e.set_candidate_limit(9);

        // 3a. 单声母 `l` 选「了」→ 写入 `le → 了`（不写 `l → 了`）
        let l_cands = top_candidates(&mut e, "l", 9);
        let pos_le = l_cands.iter().position(|w| w == "了").expect("l 应含 了");
        assert_eq!(e.select_candidate(pos_le).as_deref(), Some("了"));

        // 3b. 简拼 `gsm` 选「干什么」→ 写入 `ganshenme → 干什么`
        let gsm = top_candidates(&mut e, "gsm", 9);
        if let Some(pos) = gsm.iter().position(|w| w == "干什么") {
            assert_eq!(e.select_candidate(pos).as_deref(), Some("干什么"));
        }

        // 3c. 补全 `hou` 选「后面」→ 写入 `houmian → 后面`
        let hou = top_candidates(&mut e, "hou", 9);
        let pos_hm = hou.iter().position(|w| w == "后面").expect("hou 应含 后面");
        assert_eq!(e.select_candidate(pos_hm).as_deref(), Some("后面"));

        // 3d. 外部提交 `record_external_commit("l", "了")` 同样累加 `le → 了`
        e.record_external_commit("l", "了");

        // 3e. 多音字反查按输入匹配正确读音：`h→行` 记 `hang`、`x→行` 记 `xing`；错拼拦截
        assert_eq!(
            dictionary::resolve_learn_pinyin("h", "行").as_deref(),
            Some("hang")
        );
        assert_eq!(
            dictionary::resolve_learn_pinyin("x", "行").as_deref(),
            Some("xing")
        );
        assert_eq!(
            dictionary::resolve_learn_pinyin("srf", "输入法").as_deref(),
            Some("shurufa")
        );
        assert_eq!(dictionary::resolve_learn_pinyin("nihap", "你好"), None);
        assert_eq!(dictionary::resolve_learn_pinyin("l", "你"), None);

        dictionary::write_back::flush(true);
        let conn = Connection::open(db.path()).expect("打开临时用户库");
        let le_freq: i64 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='le' AND word='了'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(le_freq, 2, "两次经 l 选「了」应累加到 le→了");

        let dirty_l: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin='l' AND word='了'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(dirty_l, 0, "不得写入残缺别名 l→了");

        let hm_freq: i64 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='houmian' AND word='后面'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(hm_freq, 1, "经 hou 补全选「后面」应写入 houmian→后面");
    }

    // ── 4. 拥挤用户词库下 `l` 首位仍为「了」，且持续选用不掉位 ───────────────────
    load_user_rows(
        db.path(),
        &[
            ("lai", "来", 234),
            ("li", "里", 35),
            ("la", "拉", 30),
            ("lun", "轮", 30),
            ("le", "了", 10),
        ],
    );
    {
        let mut e = Engine::new();
        e.set_sort_mode(1);
        let l_cands = top_candidates(&mut e, "l", 5);
        assert_eq!(
            l_cands.first().map(String::as_str),
            Some("了"),
            "拥挤用户词库下 l 首位应为 了：{l_cands:?}"
        );
    }

    // ── 5. 置顶/降权互斥 + 删除用户词同步清理 is_user_word ───────────────────────
    load_user_rows(db.path(), &[("chongzhi", "虫豸", 2)]);
    {
        let mut e = Engine::new();
        let before = top_candidates(&mut e, "chongzhi", 5);
        assert_eq!(before.first().map(String::as_str), Some("虫豸"));
        assert!(dictionary::is_user_word("虫豸"));

        // 降权 → 压出首屏
        assert!(e.demote_word("虫豸"));
        assert!(e.is_demoted("虫豸"));
        let after_demote: Vec<String> = (0..e.candidate_count())
            .filter_map(|i| e.candidate(i).map(|s| s.to_string()))
            .collect();
        assert_eq!(after_demote.first().map(String::as_str), Some("充值"));

        // 对已降权词执行置顶 → 必须自动取消降权并立即置顶
        assert!(e.pin_word("虫豸"));
        assert!(e.is_pinned("虫豸"));
        assert!(!e.is_demoted("虫豸"));
        let after_pin: Vec<String> = (0..e.candidate_count())
            .filter_map(|i| e.candidate(i).map(|s| s.to_string()))
            .collect();
        assert_eq!(after_pin.first().map(String::as_str), Some("虫豸"));

        // 再降权 → 自动取消置顶
        assert!(e.demote_word("虫豸"));
        assert!(!e.is_pinned("虫豸"));
        assert!(e.is_demoted("虫豸"));
        assert!(e.undemote_word("虫豸"));

        // 删除用户词 → 同步清理 user_words
        let cur = top_candidates(&mut e, "chongzhi", 5);
        let idx = cur.iter().position(|w| w == "虫豸").unwrap();
        assert!(e.delete_candidate(idx));
        assert!(
            !dictionary::is_user_word("虫豸"),
            "delete_candidate 后 is_user_word 应立即为 false"
        );
    }

    // ── 6. Phase 1：页宽解耦、单字优先不跨层、双音节精确词不走拆组、连续衰减 ────
    dictionary::clear_user_words();
    {
        let mut e5 = Engine::new();
        let mut e9 = Engine::new();
        for py in [
            "rengongzhineng",
            "meiyhouxuan",
            "youjian",
            "chongzhi",
            "tanchuang",
        ] {
            let c5 = top_candidates(&mut e5, py, 5);
            let c9 = top_candidates(&mut e9, py, 9);
            assert_eq!(
                c5.as_slice(),
                &c9[..c5.len().min(c9.len())],
                "page_size=5 与 page_size=9 下 {py} 前 5 候选必须严格一致: 5={c5:?} vs 9={c9:?}"
            );
        }

        // tanchuang：有精确双字词「弹窗」，不应触发 phrase_group_guess 噪声（他暗疮 / 弹出昂贵）
        let mut e = Engine::new();
        for sort_mode in [0, 1] {
            e.set_sort_mode(sort_mode);
            let tc = top_candidates(&mut e, "tanchuang", 5);
            assert!(
                tc.iter().take(2).any(|w| w == "弹窗"),
                "sort_mode={sort_mode} 时 tanchuang 前 2 应含 弹窗：{tc:?}"
            );
            assert!(
                !tc.iter().any(|w| w == "他暗疮" || w == "弹出昂贵"),
                "sort_mode={sort_mode} 时 tanchuang 不应含拆组噪声：{tc:?}"
            );
        }

        // 单字优先（sort_mode=1）不得跨 effective_match_tier 让扩展/非精确单字压过精确多字词
        e.set_sort_mode(1);
        let yj = top_candidates(&mut e, "youjian", 5);
        // 2026-12-03：右键 进入 common 词表后与 邮件 同为精确多字词，首位在两者间流动。
        // 断言收敛为「首位是精确多字词 + 前 3 不含单字」，保住原意图（单字不得跨 tier 越级）。
        assert!(
            matches!(yj.first().map(String::as_str), Some("右键") | Some("邮件")),
            "sort_mode=1 下 youjian 首位应为精确多字词（右键/邮件）：{yj:?}"
        );
        assert!(
            !yj.iter().take(3).any(|w| w.chars().count() == 1),
            "sort_mode=1 下 youjian 前 3 不应出现单字：{yj:?}"
        );
    }

    // 连续衰减与短期预热：
    // - 20 天前用过 5 次的词（右键）有效衰减分 ~1.86 >= 1.0，仍留在活跃区，击败 邮件；
    // - 刚用过 2 次的新词（友见）凭借短期热身平滑反超 20 天前用过 5 次的老词；
    // - 10 天前只用过 1 次的偶发词（油煎）衰减 < 1.0，退出活跃区不压常用词 邮件。
    {
        dictionary::write_back::flush(true);
        dictionary::set_user_dict_path(None);
        cleanup_db_files(db.path());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        {
            let conn = Connection::open(db.path()).expect("创建临时用户词库失败");
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS user_dict (
                    pinyin TEXT NOT NULL,
                    word TEXT NOT NULL,
                    frequency INTEGER DEFAULT 1,
                    last_used INTEGER DEFAULT 0,
                    PRIMARY KEY (pinyin, word)
                );",
            )
            .expect("建表 user_dict 失败");
            conn.execute(
                "INSERT INTO user_dict (pinyin, word, frequency, last_used) VALUES (?1, ?2, ?3, ?4)",
                params!["youjian", "右键", 5u32, now - 20 * 86400],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO user_dict (pinyin, word, frequency, last_used) VALUES (?1, ?2, ?3, ?4)",
                params!["youjian", "油煎", 1u32, now - 10 * 86400],
            )
            .unwrap();
        }
        dictionary::set_user_dict_path(Some(db.path()));
        let mut e = Engine::new();
        let c1 = top_candidates(&mut e, "youjian", 5);
        assert_eq!(
            c1.first().map(String::as_str),
            Some("右键"),
            "20 天前 5 次的习惯词应平滑保持活跃，压过未学常用词：{c1:?}"
        );
        assert_eq!(
            c1.get(1).map(String::as_str),
            Some("邮件"),
            "10 天前 1 次的偶发词应自然降温，不压过常用词 邮件：{c1:?}"
        );

        // 刚连选 2 次的「友见」通过短期热身反超 20 天前 5 次的「右键」
        dictionary::learn("youjian", "友见");
        dictionary::learn("youjian", "友见");
        let c2 = top_candidates(&mut e, "youjian", 5);
        assert_eq!(
            c2.first().map(String::as_str),
            Some("友见"),
            "刚连选 2 次的新热词应通过短期热身平滑升至首位：{c2:?}"
        );
        assert_eq!(
            c2.get(1).map(String::as_str),
            Some("右键"),
            "20 天前的老热词仍保留在次位而非断崖失忆：{c2:?}"
        );
    }

    // ── 7. Phase 2：商业输入法式原生增量选段 + 统一管线 + 退格逐段回退 + 繁体/置顶联动 ──
    load_user_rows(db.path(), &[]);
    {
        let mut e = Engine::new();
        e.set_candidate_limit(5);
        e.set_sort_mode(1);

        // 7a. dianjiyoujian (13 字符，突破旧 12 字符上限)：首屏原生含前缀词「点击」
        let dj = top_candidates(&mut e, "dianjiyoujian", 5);
        let idx_dj = dj
            .iter()
            .position(|w| w == "点击")
            .unwrap_or_else(|| panic!("dianjiyoujian 前 5 应原生含前缀词 点击：{dj:?}"));
        assert_eq!(e.select_candidate(idx_dj).as_deref(), Some("点击"));
        assert!(e.compose_active(), "选中前缀词后应进入增量组词态");
        assert_eq!(e.compose_prefix(), "点击");
        assert_eq!(e.compose_remaining(), "youjian");

        // 剩余 youjian 走统一 ranking_v2：首屏含「右键」，且不含超长前缀扩展「右键菜单」
        let rem_yj: Vec<String> = (0..e.candidate_count())
            .filter_map(|i| e.candidate(i).map(str::to_string))
            .collect();
        assert!(
            rem_yj.iter().any(|w| w == "右键"),
            "增量剩余 youjian 首屏应含 右键：{rem_yj:?}"
        );
        assert!(
            !rem_yj.iter().any(|w| w.chars().count() > 2),
            "剩余 2 音节时不得混入超长扩展词：{rem_yj:?}"
        );
        let idx_yj = rem_yj.iter().position(|w| w == "右键").unwrap();
        assert_eq!(e.select_candidate(idx_yj).as_deref(), Some("点击右键"));
        assert!(!e.compose_active());

        // 统一提交收尾学习生效：再次输入 dianjiyoujian，「点击右键」居首；输入 youjian，「右键」居首
        let dj_after = top_candidates(&mut e, "dianjiyoujian", 5);
        assert_eq!(
            dj_after.first().map(String::as_str),
            Some("点击右键"),
            "增量选段完成后 dianjiyoujian 应学入 点击右键：{dj_after:?}"
        );
        let yj_after = top_candidates(&mut e, "youjian", 5);
        assert_eq!(
            yj_after.first().map(String::as_str),
            Some("右键"),
            "多字子段 右键 同步学习回规范全拼 youjian：{yj_after:?}"
        );

        // 7b. womendeshurufa (14 字符 / 5 音节)：原生支持多级前缀词「我们的」/「我们」与退格逐段回退
        let wm = top_candidates(&mut e, "womendeshurufa", 5);
        assert!(
            wm.iter().any(|w| w == "我们的") || wm.iter().any(|w| w == "我们"),
            "womendeshurufa 首屏应含多音节前缀词：{wm:?}"
        );
        let idx_wm = wm
            .iter()
            .position(|w| w == "我们")
            .or_else(|| wm.iter().position(|w| w == "我们的"))
            .unwrap();
        let picked = wm[idx_wm].clone();
        assert_eq!(e.select_candidate(idx_wm).as_deref(), Some(picked.as_str()));
        assert!(e.compose_active());
        // Backspace 弹出已冻结段并自动退出增量态，恢复全串输入
        assert!(e.backspace());
        assert!(
            !e.compose_active(),
            "原生增量选段回退至空前缀时应退出增量态恢复全串候选"
        );
        assert_eq!(e.pinyin_str(), "womendeshurufa");

        // 7c. 增量组词态复用统一管线：繁体转换 + 置顶词生效
        dictionary::clear_user_words();
        e.set_traditional(true);
        let dj_t = top_candidates(&mut e, "dianjiyoujian", 5);
        let idx_dj_t = dj_t
            .iter()
            .position(|w| w == "点击" || w == "點擊")
            .unwrap_or_else(|| panic!("繁体模式下 dianjiyoujian 前 5 应含 点击/點擊：{dj_t:?}"));
        assert_eq!(e.select_candidate(idx_dj_t).as_deref(), Some("點擊"));
        assert_eq!(e.compose_prefix(), "點擊");
        let rem_t: Vec<String> = (0..e.candidate_count())
            .filter_map(|i| e.candidate(i).map(str::to_string))
            .collect();
        let idx_yj_t = rem_t
            .iter()
            .position(|w| w == "右键" || w == "右鍵")
            .unwrap_or_else(|| panic!("繁体模式增量剩余 youjian 应含 右键/右鍵：{rem_t:?}"));
        assert_eq!(e.select_candidate(idx_yj_t).as_deref(), Some("點擊右鍵"));
        e.set_traditional(false);

        // 置顶在增量态剩余音节同样生效
        e.reset();
        dictionary::clear_user_words();
        assert!(e.pin_word("右键"));
        let dj_p = top_candidates(&mut e, "dianjiyoujian", 5);
        let idx_dj_p = dj_p.iter().position(|w| w == "点击").unwrap();
        let _ = e.select_candidate(idx_dj_p);
        assert_eq!(
            e.candidate(0),
            Some("右键"),
            "增量组词剩余音节应原生尊重置顶词"
        );
        assert!(e.unpin_word("右键"));

        // 7d. 2 音节自定义词（xinmao → 辛茂）无需翻页 3 次：通过原生首音节单字直接部分选段
        e.reset();
        e.set_candidate_limit(9);
        dictionary::clear_user_words();
        for ch in "xinmao".chars() {
            e.process_key(ch);
        }
        assert!(!e.compose_active());
        let mut found_xin = None;
        for _ in 0..2 {
            if let Some(pos) = (0..e.candidate_count()).position(|i| e.candidate(i) == Some("新"))
            {
                found_xin = Some(pos);
                break;
            }
            if e.page(1) == 0 {
                break;
            }
        }
        let pos_xin = found_xin.expect("xinmao 不必翻页 3 次即应原生可达首音节单字 新");
        assert!(!e.compose_active(), "仅浏览前 2 页不应强制切换孤立组词模式");
        assert_eq!(e.select_candidate(pos_xin).as_deref(), Some("新"));
        assert!(
            e.compose_active(),
            "选中首音节单字后应原生进入剩余音节增量组词"
        );
        assert_eq!(e.compose_prefix(), "新");
        assert_eq!(e.compose_remaining(), "mao");
    }

    // ── 8. Phase 3：短混拼词图统一（heshenm）、纯辅音不误纠（npm）、显式隔音符 ' ──
    load_user_rows(db.path(), &[]);
    {
        let mut e = Engine::new();
        e.set_candidate_limit(9);

        // 8a. heshenm（7 字节 3 音节混拼）走 sentence.rs 词图，Top-3 命中「喝什么」
        let hs = top_candidates(&mut e, "heshenm", 9);
        assert!(
            hs.iter().take(3).any(|w| w == "喝什么"),
            "heshenm 前 3 应包含 喝什么：{hs:?}"
        );

        // 8b. 纯辅音英文缩写 npm 不走 deletion_variants 误纠出 嗯么么哒
        let npm = top_candidates(&mut e, "npm", 5);
        assert_eq!(
            npm.first().map(String::as_str),
            Some("npm"),
            "npm 首位应为 npm：{npm:?}"
        );

        // 8c. 显式隔音符 `'`：xi'an → 西安（排除 先）、fan'gan → 反感（排除 方案）、ping'an → 平安、jin'e → 金额
        let xa = top_candidates(&mut e, "xi'an", 5);
        assert_eq!(e.syllable_display(), "xi'an");
        assert_eq!(
            xa.first().map(String::as_str),
            Some("西安"),
            "xi'an 首位应为 西安：{xa:?}"
        );
        assert!(
            !xa.iter().any(|w| w == "先"),
            "xi'an 显式隔音不应混入单字 先：{xa:?}"
        );
        // 选词学习剥离隔音符，写入规范键 xian → 西安（不写 xi'an）
        assert_eq!(e.select_candidate(0).as_deref(), Some("西安"));
        dictionary::write_back::flush(true);
        let conn = Connection::open(db.path()).expect("打开临时用户库");
        let clean_xian: i64 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='xian' AND word='西安'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(clean_xian, 1, "xi'an 选「西安」应学入规范键 xian");
        let dirty_delim: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin LIKE '%''%'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(dirty_delim, 0, "user_dict 不得写入含隔音符的键");

        let fg = top_candidates(&mut e, "fan'gan", 5);
        assert_eq!(e.syllable_display(), "fan'gan");
        assert_eq!(
            fg.first().map(String::as_str),
            Some("反感"),
            "fan'gan 首位应为 反感：{fg:?}"
        );
        assert!(
            !fg.iter().any(|w| w == "方案"),
            "fan'gan 显式隔音不应混入 fang'an 的 方案：{fg:?}"
        );

        let pa = top_candidates(&mut e, "ping'an", 5);
        assert_eq!(
            pa.first().map(String::as_str),
            Some("平安"),
            "ping'an 首位应为 平安：{pa:?}"
        );

        let je = top_candidates(&mut e, "jin'e", 5);
        assert_eq!(
            je.first().map(String::as_str),
            Some("金额"),
            "jin'e 首位应为 金额：{je:?}"
        );

        // 末尾挂起隔音符反馈 `xi'`
        e.reset();
        for ch in "xi'".chars() {
            assert!(e.process_key(ch));
        }
        assert_eq!(e.syllable_display(), "xi'");
        // 连续双隔音符拦截
        assert!(!e.process_key('\''));
    }

    // ── 9. Phase 4A/4B：编码级提降权不跨读音误伤 + 幂等用户词库自愈 ─────────────
    load_user_rows(db.path(), &[]);
    {
        let mut e = Engine::new();
        e.set_candidate_limit(9);
        e.set_fuzzy_enabled(true);

        // 9a. 编码级置顶：仅在 gei 置顶「给」，不得污染 ji 读音（多音字隔离）
        assert!(e.pin_word_for("gei", "给"));
        assert!(e.is_pinned_for("gei", "给"));
        assert!(!e.is_pinned_for("ji", "给"));
        let gei = top_candidates(&mut e, "gei", 5);
        assert_eq!(
            gei.first().map(String::as_str),
            Some("给"),
            "gei 下编码级置顶 给 应居首：{gei:?}"
        );
        let ji = top_candidates(&mut e, "ji", 5);
        assert_ne!(
            ji.first().map(String::as_str),
            Some("给"),
            "gei 下置顶 给 不得波及 ji 首位：{ji:?}"
        );

        // 9b. 编码级降权：仅在 chongzhi 降权「虫子」，不得误伤 chongzi
        assert!(e.demote_word_for("chongzhi", "虫子"));
        assert!(e.is_demoted_for("chongzhi", "虫子"));
        assert!(!e.is_demoted_for("chongzi", "虫子"));
        let chongzi = top_candidates(&mut e, "chongzi", 5);
        assert_eq!(
            chongzi.first().map(String::as_str),
            Some("虫子"),
            "chongzhi 下编码级降权 虫子 不得影响 chongzi 首位：{chongzi:?}"
        );

        // 持久化回读验证
        let (sp, sd) = dictionary::load_scoped_pin_demote_state();
        assert!(
            sp.iter().any(|(p, w)| p == "gei" && w == "给"),
            "pin_entries: {sp:?}"
        );
        assert!(
            sd.iter().any(|(p, w)| p == "chongzhi" && w == "虫子"),
            "demoted_entries: {sd:?}"
        );

        assert!(e.unpin_word_for("gei", "给"));
        assert!(e.undemote_word_for("chongzhi", "虫子"));
    }

    // 9c. 幂等用户词库自愈：合并残缺别名、清理错音脏行、保留纯自造词
    load_user_rows(
        db.path(),
        &[
            ("l", "了", 4),
            ("le", "了", 3),
            ("shurf", "输入法", 5),
            ("l", "你", 40),
            ("ji", "就", 26),
            ("taishen", "泰深", 6),
        ],
    );
    {
        let conn = Connection::open(db.path()).expect("打开临时用户库");
        let healed_flag: String = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'user_dict_heal_v1'",
                [],
                |r| r.get(0),
            )
            .expect("应写入 user_dict_heal_v1 幂等标记");
        assert_eq!(healed_flag, "1");

        let le_freq: u32 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='le' AND word='了'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(le_freq, 7, "l→了(4) 应合并入 le→了(3) = 7");

        let srf_freq: u32 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='shurufa' AND word='输入法'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(srf_freq, 5, "shurf→输入法 应迁移为 shurufa→输入法");

        let bad_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE (pinyin='l' AND word='你') OR (pinyin='ji' AND word='就') OR (pinyin='l' AND word='了') OR (pinyin='shurf' AND word='输入法')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(-1);
        assert_eq!(bad_rows, 0, "脏别名与已迁移旧键应被清理");

        let custom_freq: u32 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='taishen' AND word='泰深'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(custom_freq, 6, "纯自造词 taishen→泰深 必须原样保留");

        // 9d. 验证自愈前自动生成了 .pre-heal-<时间戳>.bak 备份且包含自愈前原始脏行
        let db_name = db
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .expect("临时库文件名");
        let bak_prefix = format!("{db_name}.pre-heal-");
        let baks: Vec<PathBuf> = std::fs::read_dir(db.path().parent().expect("临时目录"))
            .expect("读取临时目录")
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.starts_with(&bak_prefix) && n.ends_with(".bak"))
            })
            .collect();
        assert!(
            !baks.is_empty(),
            "自愈改动前必须生成 user_dict.db.pre-heal-<时间戳>.bak 备份"
        );
        let bak_conn = Connection::open(&baks[0]).expect("备份应为可读 SQLite 库");
        let bak_dirty: i64 = bak_conn
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin='l' AND word='你'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(bak_dirty, 1, "备份文件应保留自愈前的原始数据以便回滚");
        drop(bak_conn);
        for p in baks {
            let _ = std::fs::remove_file(p);
        }
    }

    // ── 10. 全局置顶不劫持部分截断 + Phase 4C 现代高频词库校准校验 ─────────────
    load_user_rows(db.path(), &[]);
    {
        let mut e = Engine::new();
        e.set_candidate_limit(9);
        e.set_fuzzy_enabled(false);

        // 10a. 内置全局置顶（的/吗/嘛）不得在多音节词下把 PREFIX_CHAR 顶到首位
        assert_eq!(
            top_candidates(&mut e, "deguo", 3)
                .first()
                .map(String::as_str),
            Some("德国"),
            "deguo 首位不得被内置置顶「的」劫持"
        );
        assert_eq!(
            top_candidates(&mut e, "mashang", 3)
                .first()
                .map(String::as_str),
            Some("马上"),
            "mashang 首位不得被内置置顶「吗/嘛」劫持"
        );
        assert_eq!(
            top_candidates(&mut e, "mama", 3)
                .first()
                .map(String::as_str),
            Some("妈妈"),
            "mama 首位不得被内置置顶「吗/嘛」劫持"
        );

        // 10b. Phase 4C 词库校准：现代高频词与多音字注音修复
        let youjian = top_candidates(&mut e, "youjian", 5);
        assert!(
            youjian.iter().take(2).any(|w| w == "邮件")
                && youjian.iter().take(3).any(|w| w == "右键"),
            "youjian 前三应包含 邮件 与 右键：{youjian:?}"
        );
        for (py, expect) in [
            ("tanchuang", "弹窗"),
            ("chonggou", "重构"),
            ("tiquan", "提权"),
            ("jiangquan", "降权"),
            ("luping", "录屏"),
            ("damoxing", "大模型"),
            ("minglinghang", "命令行"),
            ("weitiao", "微调"),
            ("tiaoxiu", "调休"),
            ("suanli", "算力"),
            ("zuojian", "左键"),
            ("dianzan", "点赞"),
            ("lahei", "拉黑"),
            ("kuaijiejian", "快捷键"),
        ] {
            let got = top_candidates(&mut e, py, 5);
            assert_eq!(
                got.first().map(String::as_str),
                Some(expect),
                "{py} 首位应为 {expect}：{got:?}"
            );
        }
        let chongzhi = top_candidates(&mut e, "chongzhi", 5);
        assert!(
            chongzhi.first().map(String::as_str) == Some("充值")
                && chongzhi.iter().take(3).any(|w| w == "重置"),
            "chongzhi 首位应为 充值 且前三含 重置：{chongzhi:?}"
        );
        let zhiding = top_candidates(&mut e, "zhiding", 5);
        assert!(
            zhiding.iter().any(|w| w == "置顶"),
            "zhiding 第一页应包含 置顶：{zhiding:?}"
        );
        let moban = top_candidates(&mut e, "moban", 5);
        assert!(
            moban.iter().any(|w| w == "模板"),
            "moban 第一页应包含 模板：{moban:?}"
        );
    }

    // ── 11. M1–M4：冗余拆组退场 + 整句分差剪枝 + 精确词净屏 + 组词态去整句 ────
    load_user_rows(db.path(), &[]);
    {
        let mut e = Engine::new();
        e.set_candidate_limit(20);
        e.set_sort_mode(1);
        e.set_fuzzy_enabled(false);

        // 11a. M1 + M2：OOV 四字词 jitoubailian 只保留 1 条整句，无 STITCHED 垃圾，「急」前移至前 8
        let jtbl = top_candidates(&mut e, "jitoubailian", 20);
        let jtbl_sent = (0..e.candidate_count())
            .filter(|&i| e.candidate_source(i) == Some(taishen_engine::Source::Sentence))
            .count();
        let jtbl_stitched = (0..e.candidate_count())
            .filter(|&i| {
                e.candidate_source(i) == Some(taishen_engine::Source::Combo)
                    && e.candidate_explain(i)
                        .is_some_and(|m| m.reasons & taishen_engine::reason::STITCHED != 0)
            })
            .count();
        assert_eq!(
            jtbl_sent, 1,
            "jitoubailian 应按分差剪枝仅留 1 条整句：{jtbl:?}"
        );
        assert_eq!(
            jtbl_stitched, 0,
            "jitoubailian 不应残留 STITCHED 垃圾：{jtbl:?}"
        );
        assert!(
            jtbl.iter().take(8).any(|w| w == "急"),
            "jitoubailian 首音节单字「急」应前移至前 8（P2 内）：{jtbl:?}"
        );

        // 11b. M2 近分歧义保留：高确信近分结构歧义 tahuilai（他回来 / 他会来）均保留在前 2
        // （原 B0 用例 potianfugui/tangpingbailan 为 2023-24 网络新词，切换自建 lccc+c4 LM 后待 taishen-dict P1-B 补录）
        let thl = top_candidates(&mut e, "tahuilai", 5);
        assert!(
            thl.iter().take(2).any(|w| w == "他回来") && thl.iter().take(2).any(|w| w == "他会来"),
            "近分结构歧义 tahuilai 前 2 应同时保留 他回来 与 他会来：{thl:?}"
        );

        // 11c. M3：已有精确整词时首屏不再塞满垃圾整句（3+ 音节与 2 音节统一收口）
        for (py, exact) in [
            ("woshizhongguoren", "我是中国人"),
            ("shurufa", "输入法"),
            ("houxuanchuangkou", "候选窗口"),
            ("xinbanben", "新版本"),
            ("xinban", "新版"),
            ("jitou", "机头"),
        ] {
            let cands = top_candidates(&mut e, py, 20);
            assert_eq!(
                cands.first().map(String::as_str),
                Some(exact),
                "{py} 首位应为 {exact}：{cands:?}"
            );
            let p1_sent = (0..e.candidate_count().min(5))
                .filter(|&i| e.candidate_source(i) == Some(taishen_engine::Source::Sentence))
                .count();
            assert_eq!(
                p1_sent,
                0,
                "精确词 {py} 首屏 5 格不应混入整句拼词：{:?}",
                &cands[..cands.len().min(5)]
            );
            let stitched = (0..e.candidate_count())
                .filter(|&i| {
                    e.candidate_source(i) == Some(taishen_engine::Source::Combo)
                        && e.candidate_explain(i)
                            .is_some_and(|m| m.reasons & taishen_engine::reason::STITCHED != 0)
                })
                .count();
            assert_eq!(stitched, 0, "精确词 {py} 不应残留 STITCHED 垃圾：{cands:?}");
        }

        // 11d. M3 用户刚学会的 OOV 词（jitoubailian→急头白脸）居首且首屏不再堆满 4 条垃圾整句
        dictionary::learn("jitoubailian", "急头白脸");
        let jtbl_learned = top_candidates(&mut e, "jitoubailian", 5);
        assert_eq!(
            jtbl_learned.first().map(String::as_str),
            Some("急头白脸"),
            "学入用户词后 jitoubailian 首位应为 急头白脸：{jtbl_learned:?}"
        );
        let learned_p1_sent = (0..e.candidate_count().min(5))
            .filter(|&i| e.candidate_source(i) == Some(taishen_engine::Source::Sentence))
            .count();
        assert!(
            learned_p1_sent <= 1,
            "学入用户词后 jitoubailian 首屏至多 1 条次优整句：{jtbl_learned:?}"
        );
        dictionary::clear_user_words();

        // 11e. M4：连续翻页 3 次进入单字优先组词态时，不再重复塞入已否决的整句
        e.set_candidate_limit(5);
        e.reset();
        for ch in "jitoubailian".chars() {
            e.process_key(ch);
        }
        e.page(1);
        e.page(1);
        e.page(1);
        assert!(e.compose_active(), "翻 3 页应进入增量组词态");
        let compose_p1_sent = (0..e.candidate_count())
            .filter(|&i| e.candidate_source(i) == Some(taishen_engine::Source::Sentence))
            .count();
        assert_eq!(
            compose_p1_sent, 0,
            "翻页进入组词态后首屏不应重复出现已否决的整句"
        );
    }

    // ── 12. 2026-11-27 六类根因修复回归（2字母英文 / 2音节OOV / 简拼常用排序 / 英文前缀补全 / 全简混学习统一） ──
    dictionary::clear_user_words();
    dictionary::set_user_dict_path(None);
    {
        let mut e = Engine::new();

        // 12a. 纯 2 字母英文（ok / on / of）不再被冷门地名/低频中文组词污染，同时保留正例中文简拼
        for (py, expected, noise) in [
            ("ok", "ok", &["欧坑", "哦开机可", "欧空局"][..]),
            (
                "on",
                "on",
                &["鸥鸟", "欧鲇", "欧尼修", "欧南喜", "欧尼尔"][..],
            ),
            ("of", "of", &["偶发", "藕粉", "沤肥"][..]),
        ] {
            let cands = top_candidates(&mut e, py, 5);
            assert!(
                cands
                    .first()
                    .is_some_and(|w| w.eq_ignore_ascii_case(expected)),
                "{py} 首位应为英文 {expected}：{cands:?}"
            );
            for bad in noise {
                assert!(
                    !cands.iter().any(|w| w == bad),
                    "{py} 首屏不应出现噪声词 {bad}：{cands:?}"
                );
            }
        }
        for (py, must_have) in [
            ("oz", "欧洲"),
            ("om", "欧盟"),
            ("os", "偶数"),
            ("or", "偶然"),
            ("go", "工作"),
            ("ds", "但是"),
            ("my", "没有"),
        ] {
            let cands = top_candidates(&mut e, py, 5);
            assert!(
                cands.iter().any(|w| w == must_have),
                "正例简拼 {py} 首屏应保留 {must_have}：{cands:?}"
            );
        }

        // 12b. 2 音节口语/OOV 首屏净空（niye/woqu/niqu/taqu/taye/xuya）且保护 zhonggou/zongguo
        let niye = top_candidates(&mut e, "niye", 6);
        assert_eq!(
            niye.first().map(String::as_str),
            Some("你也"),
            "niye 首位应为 你也：{niye:?}"
        );
        for bad in ["你耶", "你野", "毕业", "睨夜蛾属"] {
            assert!(
                !niye.iter().take(5).any(|w| w == bad),
                "niye 首屏不应含垃圾候选 {bad}：{niye:?}"
            );
        }
        for (py, allowed_first, forbidden) in [
            ("woqu", &["我去"][..], &["我区", "我取"][..]),
            ("niqu", &["你去"][..], &["你区", "你取"][..]),
            ("taqu", &["他去", "她去"][..], &["塔前", "塔桥", "踏青"][..]),
            ("taye", &["他也", "她也"][..], &["踏月", "塔依尔"][..]),
            ("xuya", &["需要"][..], &["渲染层"][..]),
        ] {
            let cands = top_candidates(&mut e, py, 6);
            assert!(
                cands
                    .first()
                    .is_some_and(|w| allowed_first.contains(&w.as_str())),
                "{py} 首位应为 {allowed_first:?} 之一：{cands:?}"
            );
            for bad in forbidden {
                assert!(
                    !cands.iter().take(5).any(|w| w == bad),
                    "{py} 首屏不应被噪声/纠错 {bad} 污染：{cands:?}"
                );
            }
        }
        for (py, need_fuzzy) in [("zhonggou", false), ("zongguo", true)] {
            e.set_fuzzy_enabled(need_fuzzy);
            let cands = top_candidates(&mut e, py, 5);
            assert_eq!(
                cands.first().map(String::as_str),
                Some("中国"),
                "错拼正例 {py} 首位仍应为 中国：{cands:?}"
            );
        }
        e.set_fuzzy_enabled(false);

        // 12c. 简拼高频常用词不再被 append 行序/非本读音常用误标压出首屏（zhx/chx/shx/zhs/ds/wmy）
        let zhx = top_candidates(&mut e, "zhx", 6);
        assert_eq!(
            zhx.first().map(String::as_str),
            Some("这些"),
            "zhx 首位应为高频常用词 这些：{zhx:?}"
        );
        assert!(
            !zhx.iter().take(5).any(|w| w == "重写"),
            "zhx 首屏不应被多音错行序词 重写 抢占：{zhx:?}"
        );
        assert!(
            top_candidates(&mut e, "chx", 6).iter().any(|w| w == "出现"),
            "chx 首屏应含 出现"
        );
        let zhs = top_candidates(&mut e, "zhs", 6);
        assert!(
            zhs.first()
                .is_some_and(|w| matches!(w.as_str(), "这是" | "正是" | "正式")),
            "zhs 首位应为高频常用词 这是/正是/正式：{zhs:?}"
        );
        assert!(
            zhs.iter().any(|w| w == "正式") && zhs.iter().any(|w| w == "知识"),
            "zhs 首屏应含高词频日常词 正式/知识：{zhs:?}"
        );
        for old_noise in ["抓手", "注释"] {
            assert!(
                !zhs.iter().take(5).any(|w| w == old_noise),
                "zhs 前 5 不应再被append词序词 {old_noise} 占据：{zhs:?}"
            );
        }
        let wmy = top_candidates(&mut e, "wmy", 5);
        assert!(
            wmy.iter().take(2).any(|w| w == "我们要"),
            "wmy 前 2 应含 我们要：{wmy:?}"
        );
        assert!(
            !wmy.iter().take(3).any(|w| w == "万美元"),
            "wmy 前 3 不应出现 万美元：{wmy:?}"
        );

        // 12d. 英文长前缀补全上首屏（relea/releas/succe/succes/funct/pyth/depl）、
        // 英文前缀闸门清除类型 A 整句垃圾（人类按时/苏猜测/俗称测试/妇女传统/朋友挺好）与 key 英文限额收紧
        for (py, prefix, expect_cn_first) in [
            ("relea", "release", true),
            ("releas", "release", true),
            ("succe", "success", true),
            ("succes", "success", true),
            ("funct", "funct", true),
            ("pyth", "python", false),
            ("depl", "depl", true),
        ] {
            let cands = top_candidates(&mut e, py, 6);
            assert!(
                cands
                    .iter()
                    .any(|w| w.to_ascii_lowercase().starts_with(prefix)),
                "{py} 首屏应上屏英文补全 {prefix}*：{cands:?}"
            );
            if expect_cn_first {
                assert!(
                    cands
                        .first()
                        .is_some_and(|w| w.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))),
                    "{py} 首屏首位仍保持中文优先：{cands:?}"
                );
            } else {
                assert!(
                    cands
                        .first()
                        .is_some_and(|w| w.to_ascii_lowercase().starts_with(prefix)),
                    "纯辅音英文前缀 {py} 无有效中文词，首位应直接出英文 {prefix}*：{cands:?}"
                );
            }
        }
        // 类型 A 英文前缀整句垃圾清零回归（含纯声母 pyth/syst/psych 与混拼形态 releas/succe/succes/funct/handl/machin）
        for (py, forbidden_garbage) in [
            ("releas", &["人类按时", "人类阿三", "人类阿萨"][..]),
            ("succe", &["苏猜测", "素猜测", "俗称测"][..]),
            ("succes", &["俗称测试", "素材测试", "素菜测试"][..]),
            ("funct", &["妇女传统", "妇女词条", "妇女冲突"][..]),
            ("pyth", &["朋友挺好", "朋友谈话", "朋友太好"][..]),
            ("handl", &["含大量", "汉地理", "韩道路"][..]),
            ("syst", &["所以身体", "所以生态", "所以试图"][..]),
            ("psych", &["拍摄一场"][..]),
            ("machin", &["马池内", "吗吃奶", "吗吃你"][..]),
        ] {
            let cands = top_candidates(&mut e, py, 9);
            for bad in forbidden_garbage {
                assert!(
                    !cands.iter().any(|w| w == bad),
                    "英文前缀闸门应清除 {py} 的垃圾整句 {bad}：{cands:?}"
                );
            }
        }
        // 正例保护：完整拼音（chang/women/langu）及常见混拼/纯声母简拼不受英文前缀闸门误伤
        for (py, must_have) in [
            ("langu", "懒骨"),
            ("kzhibo", "看直播"),
            ("mkafei", "买咖啡"),
            ("shurus", "输入是"),
            ("jtws", "今天晚上"),
            ("zhrmghg", "中华人民共和国"),
            ("haisyouxi", "还是游戏"),
            ("elem", "饿了么"),
        ] {
            let cands = top_candidates(&mut e, py, 9);
            assert!(
                cands.iter().any(|w| w == must_have),
                "中文正例 {py} 不应被英文前缀闸门误伤，需保留 {must_have}：{cands:?}"
            );
        }
        // 关闭中英混输后，英文前缀闸门不再按英文拦截整句通道
        e.set_mix_mode(false);
        let pyth_no_mix = top_candidates(&mut e, "pyth", 6);
        assert!(
            pyth_no_mix.iter().any(|w| w == "朋友挺好"),
            "关闭 mix_mode 后 pyth 不应再被英文前缀闸门拦截：{pyth_no_mix:?}"
        );
        e.set_mix_mode(true);
        let key_cands = top_candidates(&mut e, "key", 6);
        let pos_ky = key_cands
            .iter()
            .position(|w| w == "可以")
            .expect("key 应含 可以");
        let pos_key = key_cands
            .iter()
            .position(|w| w.eq_ignore_ascii_case("key"))
            .expect("key 应含 key");
        assert!(
            pos_ky < pos_key && pos_key < 4,
            "key 中 可以 应先于 key：{key_cands:?}"
        );
        let key_eng_cnt = (0..e.candidate_count().min(5))
            .filter(|&i| e.candidate_source(i) == Some(taishen_engine::Source::English))
            .count();
        assert!(
            key_eng_cnt <= 2,
            "key 前 5 至多占 2 个英文槽位：{key_cands:?}"
        );
        for neg in ["chang", "women", "emo", "can"] {
            let _ = top_candidates(&mut e, neg, 6);
            let eng_cnt = (0..e.candidate_count().min(5))
                .filter(|&i| e.candidate_source(i) == Some(taishen_engine::Source::English))
                .count();
            assert_eq!(eng_cnt, 0, "中文反例 {neg} 前 5 不应提权英文候选");
        }
    }

    // 12e. 全拼 / 简拼（ds）/ 完整声母简拼（shh）/ 混拼（shurf/dshi/shhou/zhx）用户词学习与衰减提权统一
    {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // 12e-1: 拥挤 ds 下，老词 都是(30次/3天前) 在前；选 1 次 但是 不劫持，连选 3 次后 但是 登顶且库内仅存规范键 danshi
        load_user_rows_at(
            db.path(),
            &[
                ("doushi", "都是", 30, now - 3 * 86400),
                ("dangshi", "当时", 25, now - 4 * 86400),
                ("duoshao", "多少", 20, now - 5 * 86400),
                ("danshen", "单身", 15, now - 7 * 86400),
            ],
        );
        let mut e = Engine::new();
        let ds0 = top_candidates(&mut e, "ds", 6);
        assert_eq!(
            ds0.first().map(String::as_str),
            Some("都是"),
            "初始 ds 首位应为 都是：{ds0:?}"
        );
        let pos1 = ds0.iter().position(|w| w == "但是").expect("ds 应含 但是");
        assert_eq!(e.select_candidate(pos1).as_deref(), Some("但是"));
        let ds1 = top_candidates(&mut e, "ds", 6);
        assert_eq!(
            ds1.first().map(String::as_str),
            Some("都是"),
            "仅选 1 次 但是 不应立刻劫持 30 次老词 都是：{ds1:?}"
        );
        for _ in 0..2 {
            let cur = top_candidates(&mut e, "ds", 9);
            let p = cur.iter().position(|w| w == "但是").expect("ds 应含 但是");
            assert_eq!(e.select_candidate(p).as_deref(), Some("但是"));
        }
        let ds3 = top_candidates(&mut e, "ds", 6);
        assert_eq!(
            ds3.first().map(String::as_str),
            Some("但是"),
            "连选 3 次 但是 后简拼 ds 首位应切为 但是：{ds3:?}"
        );
        let dshi3 = top_candidates(&mut e, "dshi", 6);
        assert_eq!(
            dshi3.first().map(String::as_str),
            Some("但是"),
            "经 ds 习得后混拼 dshi 首位亦应升至 但是：{dshi3:?}"
        );
        dictionary::write_back::flush(true);
        let conn = Connection::open(db.path()).expect("打开临时库");
        let ds_dirty: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin='ds'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let danshi_freq: i64 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='danshi' AND word='但是'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(ds_dirty, 0, "不得写入脏简拼键 ds");
        assert_eq!(danshi_freq, 3, "经 ds 连选 3 次应累计写入 danshi→但是=3");

        // 12e-2: 完整声母 shh（拥挤用户库）选 时候 → user_short_full_index 同步更新，shh/shhou/shihou 登顶
        load_user_rows_at(
            db.path(),
            &[
                ("shehui", "社会", 30, now - 3 * 86400),
                ("shanghai", "上海", 25, now - 4 * 86400),
                ("shenghuo", "生活", 20, now - 5 * 86400),
                ("shuohua", "说话", 15, now - 7 * 86400),
            ],
        );
        let mut e2 = Engine::new();
        for _ in 0..3 {
            let cur = top_candidates(&mut e2, "shh", 9);
            let p = cur.iter().position(|w| w == "时候").expect("shh 应含 时候");
            assert_eq!(e2.select_candidate(p).as_deref(), Some("时候"));
        }
        let shh_after = top_candidates(&mut e2, "shh", 6);
        assert_eq!(
            shh_after.first().map(String::as_str),
            Some("时候"),
            "经 shh 连选 3 次 时候 后首位应为 时候：{shh_after:?}"
        );
        let shhou_after = top_candidates(&mut e2, "shhou", 6);
        assert_eq!(
            shhou_after.first().map(String::as_str),
            Some("时候"),
            "经 shh 习得后混拼 shhou 首位应为 时候：{shhou_after:?}"
        );
        dictionary::write_back::flush(true);
        let conn2 = Connection::open(db.path()).expect("打开临时库");
        let shh_dirty: i64 = conn2
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin='shh'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let shihou_freq: i64 = conn2
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin='shihou' AND word='时候'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(shh_dirty, 0, "不得写入脏声母键 shh");
        assert_eq!(shihou_freq, 3, "经 shh 连选 3 次应累计写入 shihou→时候=3");

        // 12e-3: 混拼习得与跨拼法（shurf/srf/shrf→输入法、zhx→中学）统一生效
        load_user_rows_at(
            db.path(),
            &[
                ("zhongxin", "中心", 20, now - 3 * 86400),
                ("zhexie", "这些", 18, now - 4 * 86400),
                ("zhuxi", "主席", 16, now - 5 * 86400),
            ],
        );
        let mut e3 = Engine::new();
        for _ in 0..3 {
            let cur = top_candidates(&mut e3, "shurf", 9);
            let p = cur
                .iter()
                .position(|w| w == "输入法")
                .expect("shurf 应含 输入法");
            assert_eq!(e3.select_candidate(p).as_deref(), Some("输入法"));
            let zx = top_candidates(&mut e3, "zhx", 9);
            let pz = zx.iter().position(|w| w == "中学").expect("zhx 应含 中学");
            assert_eq!(e3.select_candidate(pz).as_deref(), Some("中学"));
        }
        assert_eq!(
            top_candidates(&mut e3, "srf", 5)
                .first()
                .map(String::as_str),
            Some("输入法"),
            "经 shurf 习得后 srf 首位应为 输入法"
        );
        assert_eq!(
            top_candidates(&mut e3, "shrf", 5)
                .first()
                .map(String::as_str),
            Some("输入法"),
            "经 shurf 习得后 shrf 首位应为 输入法"
        );
        assert_eq!(
            top_candidates(&mut e3, "zhx", 5)
                .first()
                .map(String::as_str),
            Some("中学"),
            "经 zhx 连选 3 次 中学 后 zhx 首位应为 中学"
        );
        dictionary::write_back::flush(true);
        let conn3 = Connection::open(db.path()).expect("打开临时库");
        let mixed_dirty: i64 = conn3
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin IN ('shurf', 'zhx')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(mixed_dirty, 0, "不得写入混拼/简拼脏键 shurf/zhx");
    }
    dictionary::clear_user_words();
    dictionary::set_user_dict_path(None);
}
