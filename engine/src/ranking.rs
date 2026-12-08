//! 候选排序架构 v2（单真源重导出，实现已下沉至 `core_engine::ranking`）。

pub use core_engine::ranking::{
    Attestation, CREDIBLE_EXACT_FREQ, CREDIBLE_SINGLE_CHAR_FREQ, Form, InputShape,
    LOW_FREQ_EXACT_WORD_THRESHOLD, Match, MatchInput, RankDiff, RankKey, RankKeyPrefix,
    cluster_sort_order, explain_pair, explicit, extent_of, greedy_split, match_of, pref_rank,
    rank_key_prefix,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Source, reason};

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    // ── Step 1：InputShape::build 与三个比较方法（20+ 代表性输入）────────────

    #[test]
    fn test_input_shape_20_representative_inputs() {
        // 1. 普通双音节
        let sh = InputShape::build("nihao");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["ni", "hao"]));
        assert!(sh.tail.is_empty());
        assert_eq!(sh.target_lens, vec![2]);
        assert!(sh.accepts_len(2));
        assert!(!sh.accepts_len(3));

        // 2. 隔音歧义 xian（先 vs 西安）
        let sh = InputShape::build("xian");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["xian"]));
        assert_eq!(sh.target_lens, vec![1, 2]);
        assert!(sh.accepts_len(1));
        assert!(sh.accepts_len(2));

        // 3. 隔音歧义 yuan（元 vs 预案）
        let sh = InputShape::build("yuan");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["yuan"]));
        assert_eq!(sh.target_lens, vec![1, 2]);

        // 4. 隔音歧义 tian（天 vs 提案）
        let sh = InputShape::build("tian");
        assert!(sh.splits_clean);
        assert_eq!(sh.target_lens, vec![1, 2]);

        // 5. 真滑音末段 e：yue（月 / 余额）
        let sh = InputShape::build("yue");
        assert!(sh.splits_clean);
        assert_eq!(sh.target_lens, vec![1, 2]);

        // 6. 非真滑音单字母过滤：zhongguo 过滤 zhong+gu+o，只留 [2]
        let sh = InputShape::build("zhongguo");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["zhong", "guo"]));
        assert_eq!(sh.target_lens, vec![2]);

        // 7. 同音歧义双切分等长：fangan（fang+an / fan+gan）
        let sh = InputShape::build("fangan");
        assert!(sh.splits_clean);
        assert_eq!(sh.target_lens, vec![2]);

        // 8. v→u 归一：qv → qu
        let sh = InputShape::build("qv");
        assert_eq!(sh.norm, "qu");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["qu"]));
        assert_eq!(sh.target_lens, vec![1]);

        // 9. 长整句：zhongguorenminyinhang（6 音节）
        let sh = InputShape::build("zhongguorenminyinhang");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split.len(), 6);
        assert_eq!(sh.target_lens, vec![6]);

        // 10. 单音节：hou
        let sh = InputShape::build("hou");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["hou"]));
        assert_eq!(sh.target_lens, vec![1]);

        // 11. 单字母声母：w
        let sh = InputShape::build("w");
        assert!(!sh.splits_clean);
        assert!(sh.best_split.is_empty());
        assert_eq!(sh.tail, "w");
        assert_eq!(sh.target_lens, vec![1]);

        // 12. 单字母元音：a
        let sh = InputShape::build("a");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["a"]));
        assert_eq!(sh.target_lens, vec![1]);

        // 13. 纯声母简拼：zg
        let sh = InputShape::build("zg");
        assert!(!sh.splits_clean);
        assert_eq!(sh.target_lens, vec![2]);

        // 14. 完整声母简拼：shh（sh+h）
        let sh = InputShape::build("shh");
        assert!(!sh.splits_clean);
        assert_eq!(sh.target_lens, vec![2]);

        // 15. 声母+全拼混拼：zhyang（zh+yang）
        let sh = InputShape::build("zhyang");
        assert!(!sh.splits_clean);
        assert_eq!(sh.target_lens, vec![2]);

        // 16. 全拼+声母混拼：shurf（shu+r+f）
        let sh = InputShape::build("shurf");
        assert!(!sh.splits_clean);
        assert_eq!(sh.best_split, s(&["shu"]));
        assert_eq!(sh.tail, "rf");
        assert_eq!(sh.target_lens, vec![3]);

        // 17. 手误末尾多余辅音：nihap（ni+ha+p）
        let sh = InputShape::build("nihap");
        assert!(!sh.splits_clean);
        assert_eq!(sh.best_split, s(&["ni", "ha"]));
        assert_eq!(sh.tail, "p");

        // 18. 手误末尾多余元音：zhongguoo（o 是合法音节，splits_clean=true）
        let sh = InputShape::build("zhongguoo");
        assert!(sh.splits_clean);
        assert!(sh.tail.is_empty());

        // 19. 英文单词：hello（he+llo）
        let sh = InputShape::build("hello");
        assert!(!sh.splits_clean);
        assert_eq!(sh.best_split, s(&["he"]));
        assert_eq!(sh.tail, "llo");

        // 20. 英文单词：api（a+pi 是合法音节，需靠英文词典判定）
        let sh = InputShape::build("api");
        assert!(sh.splits_clean);
        assert_eq!(sh.best_split, s(&["a", "pi"]));

        // 21. 大小写混合：NiHao
        let sh = InputShape::build("NiHao");
        assert_eq!(sh.norm, "nihao");
        assert!(sh.splits_clean);

        // 22. 三个切分比较方法
        let sh = InputShape::build("nihao");
        assert!(sh.split_eq(&s(&["ni", "hao"])));
        assert!(!sh.split_eq(&s(&["ni"])));
        assert!(sh.is_prefix_of(&s(&["ni", "hao", "ma"])));
        assert!(!sh.is_prefix_of(&s(&["ni", "hao"])));
        assert!(sh.starts_with(&s(&["ni"])));
        assert!(!sh.starts_with(&s(&["ni", "hao"])));
    }

    // ── Step 2：Match + match_of（每层至少 2 正例 + 1 反例）───────────────────

    #[test]
    fn test_match_of_all_levels_positive_and_negative() {
        // L1 Exact 正例 1：nihao → 你好
        let sh_nihao = InputShape::build("nihao");
        assert_eq!(
            match_of(
                &sh_nihao,
                &MatchInput {
                    source: Source::Dictionary,
                    reasons: reason::EXACT_PINYIN,
                    pinyin: Some("nihao"),
                    pinyin_len: 5,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Exact
        );

        // L1 Exact 正例 2：xian → 先（单字匹配主切分 len=1）
        let sh_xian = InputShape::build("xian");
        assert_eq!(
            match_of(
                &sh_xian,
                &MatchInput {
                    source: Source::Dictionary,
                    reasons: reason::EXACT_PINYIN,
                    pinyin: Some("xian"),
                    pinyin_len: 4,
                    char_count: 1,
                    total_chars: 1,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Exact
        );

        // L1 Exact 正例 3：全覆盖整句 → Exact
        let sh_sent = InputShape::build("zhongguorenminyinhang");
        assert_eq!(
            match_of(
                &sh_sent,
                &MatchInput {
                    source: Source::Sentence,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 6,
                    total_chars: 6,
                    clean_coverage: true,
                    is_loose_combo: false,
                }
            ),
            Match::Exact
        );

        // L1 反例 / L2 Shape 正例 1：xian → 西安（同拼音但 2 字 != best_split.len()=1）
        assert_eq!(
            match_of(
                &sh_xian,
                &MatchInput {
                    source: Source::Dictionary,
                    reasons: reason::EXACT_PINYIN,
                    pinyin: Some("xian"),
                    pinyin_len: 4,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Shape
        );

        // L2 Shape 正例 2：zg → 中国（简拼 2 字命中 target_lens=[2]）
        let sh_zg = InputShape::build("zg");
        assert_eq!(
            match_of(
                &sh_zg,
                &MatchInput {
                    source: Source::Combo,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Shape
        );

        // L2 反例：nihao 下的 Fuzzy「利好」(2 字)绝不能被 L2 截胡，必须落 L5
        assert_eq!(
            match_of(
                &sh_nihao,
                &MatchInput {
                    source: Source::Fuzzy,
                    reasons: 0,
                    pinyin: Some("lihao"),
                    pinyin_len: 5,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Inferred
        );

        // L3 Extension 正例 1：hou → 后面（Completion）
        let sh_hou = InputShape::build("hou");
        let m_ext = match_of(
            &sh_hou,
            &MatchInput {
                source: Source::Completion,
                reasons: reason::COMPLETION,
                pinyin: Some("houmian"),
                pinyin_len: 7,
                char_count: 2,
                total_chars: 2,
                clean_coverage: false,
                is_loose_combo: false,
            },
        );
        assert_eq!(m_ext, Match::Extension);

        // L3 Extension 正例 2：niha → 你好（带完整拼音前缀）
        let sh_niha = InputShape::build("niha");
        assert_eq!(
            match_of(
                &sh_niha,
                &MatchInput {
                    source: Source::Dictionary,
                    reasons: reason::PREFIX_EXT,
                    pinyin: Some("nihao"),
                    pinyin_len: 5,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Extension
        );

        // L4 Truncation 正例 1：zhongguoo → 中国（末尾多打元音 o，splits_clean=true 仍正确命中 L4！）
        let sh_zgoo = InputShape::build("zhongguoo");
        assert_eq!(
            match_of(
                &sh_zgoo,
                &MatchInput {
                    source: Source::Correction,
                    reasons: 0,
                    pinyin: Some("zhongguo"),
                    pinyin_len: 8,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Truncation
        );

        // L4 Truncation 正例 2：nihaoa → 你好
        let sh_nihaoa = InputShape::build("nihaoa");
        assert_eq!(
            match_of(
                &sh_nihaoa,
                &MatchInput {
                    source: Source::Correction,
                    reasons: 0,
                    pinyin: Some("nihao"),
                    pinyin_len: 5,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Truncation
        );

        // L5 Inferred 正例 1：suanfa → 断法（邻键纠错）
        let sh_suanfa = InputShape::build("suanfa");
        assert_eq!(
            match_of(
                &sh_suanfa,
                &MatchInput {
                    source: Source::Correction,
                    reasons: 0,
                    pinyin: Some("duanfa"),
                    pinyin_len: 6,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Inferred
        );

        // L6 Composed 正例 1：STITCHED 拼凑词（即使字数对也必须落 L6）
        assert_eq!(
            match_of(
                &sh_zg,
                &MatchInput {
                    source: Source::Combo,
                    reasons: reason::STITCHED,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Composed
        );

        // L6 Composed 正例 2：带编辑回退的整句（clean_coverage = false）
        assert_eq!(
            match_of(
                &sh_sent,
                &MatchInput {
                    source: Source::Sentence,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 6,
                    total_chars: 6,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Composed
        );

        // L7 Foreign 正例 1 & 2：English / Emoji
        assert_eq!(
            match_of(
                &sh_nihao,
                &MatchInput {
                    source: Source::English,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 0,
                    total_chars: 5,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Foreign
        );
        assert_eq!(
            match_of(
                &sh_nihao,
                &MatchInput {
                    source: Source::Emoji,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 2,
                    total_chars: 3,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Foreign
        );
    }

    // ── 公理 1（全序性）：打乱候选数组重跑排序，结果严格一致 ──────────────────

    #[test]
    fn test_axiom1_total_order_shuffle_invariant() {
        let items: Vec<(&str, Attestation, Form)> = vec![
            (
                "你好",
                Attestation {
                    match_level: Match::Exact,
                    char_count: 2,
                    freq: Some(5000),
                    user_tier: 1,
                    common_order: Some(10),
                    is_common: true,
                    ..Default::default()
                },
                Form::Text,
            ),
            (
                "你号",
                Attestation {
                    match_level: Match::Exact,
                    char_count: 2,
                    freq: Some(300),
                    user_tier: 3,
                    ..Default::default()
                },
                Form::Text,
            ),
            (
                "利好",
                Attestation {
                    match_level: Match::Inferred,
                    char_count: 2,
                    freq: Some(4000),
                    user_tier: 1,
                    common_order: Some(80),
                    is_common: true,
                    ..Default::default()
                },
                Form::Text,
            ),
            (
                "你好世界",
                Attestation {
                    match_level: Match::Extension,
                    extent_rank: 2,
                    char_count: 4,
                    freq: Some(2000),
                    user_tier: 3,
                    ..Default::default()
                },
                Form::Text,
            ),
            (
                "你好吗",
                Attestation {
                    match_level: Match::Extension,
                    extent_rank: 1,
                    char_count: 3,
                    freq: Some(1500),
                    user_tier: 1,
                    common_order: Some(50),
                    is_common: true,
                    ..Default::default()
                },
                Form::Text,
            ),
            (
                "nihao",
                Attestation {
                    match_level: Match::Foreign,
                    char_count: 0,
                    ..Default::default()
                },
                Form::Text,
            ),
            (
                "拟好",
                Attestation {
                    match_level: Match::Exact,
                    char_count: 2,
                    freq: Some(300),
                    user_tier: 3,
                    ..Default::default()
                },
                Form::Text,
            ),
        ];

        let sort_all = |mut list: Vec<(&'static str, Attestation, Form)>| -> Vec<&'static str> {
            list.sort_by(|a, b| {
                a.1.rank_key(0, a.2, true)
                    .cmp(&b.1.rank_key(0, b.2, true))
                    .then_with(|| a.0.cmp(b.0))
            });
            list.into_iter().map(|x| x.0).collect()
        };

        let expected = sort_all(items.clone());
        assert_eq!(expected[0], "你好");
        assert_eq!(expected.last().copied(), Some("nihao"));

        // 多种确定性打乱（反转、循环移位、伪随机置换）全部必须产出完全相同序列
        let mut rev = items.clone();
        rev.reverse();
        assert_eq!(sort_all(rev), expected);

        for rot in 1..items.len() {
            let mut r = items.clone();
            r.rotate_left(rot);
            assert_eq!(sort_all(r), expected);
        }

        // LCG 伪随机洗牌 20 轮
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..20 {
            let mut shuf = items.clone();
            for i in (1..shuf.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let j = (seed as usize) % (i + 1);
                shuf.swap(i, j);
            }
            assert_eq!(sort_all(shuf), expected);
        }
    }

    // ── 公理 2（相对性）：同一个词在不同输入下落在不同 Match 层 ──────────────

    #[test]
    fn test_axiom2_relativity_same_word_different_levels() {
        let word = MatchInput {
            source: Source::Dictionary,
            reasons: reason::EXACT_PINYIN,
            pinyin: Some("nihao"),
            pinyin_len: 5,
            char_count: 2,
            total_chars: 2,
            clean_coverage: false,
            is_loose_combo: false,
        };
        let l_exact = match_of(&InputShape::build("nihao"), &word);
        let l_ext = match_of(&InputShape::build("niha"), &word);
        let l_trunc = match_of(&InputShape::build("nihaoa"), &word);

        assert_eq!(l_exact, Match::Exact);
        assert_eq!(l_ext, Match::Extension);
        assert_eq!(l_trunc, Match::Truncation);
        assert_ne!(l_exact, l_ext);
        assert_ne!(l_exact, l_trunc);
    }

    // ── 公理 3（单调性）：增强正向信号绝不使位次变差 ─────────────────────────

    #[test]
    fn test_axiom3_monotonicity_positive_signals() {
        let base = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(2000),
            user_tier: 3,
            ..Default::default()
        };
        let k_base = base.rank_key(0, Form::Text, true);

        // 1. 变为提权用户词
        let mut as_user = base;
        as_user.is_user = true;
        as_user.user_boosted = true;
        as_user.user_tier = 0;
        assert!(as_user.rank_key(0, Form::Text, true) <= k_base);

        // 2. 增加上下文提权（且能翻转词频差）
        let mut with_ctx = base;
        with_ctx.context_lift = 4;
        let mut higher_freq = base;
        higher_freq.freq = Some(5000);
        assert!(with_ctx.rank_key(0, Form::Text, true) < higher_freq.rank_key(0, Form::Text, true));

        // 3. 减少切分段数（整词 1 段胜过 3 段整句）
        let mut multi_seg = base;
        multi_seg.segment_count = 3;
        assert!(base.rank_key(0, Form::Text, true) < multi_seg.rank_key(0, Form::Text, true));

        // 4. 常用词人工行序（想=22 胜过 向=490，尽管系统词频 4029 < 4103）
        let xiang_think = Attestation {
            match_level: Match::Exact,
            char_count: 1,
            freq: Some(4029),
            user_tier: 1,
            common_order: Some(22),
            is_common: true,
            ..Default::default()
        };
        let xiang_dir = Attestation {
            match_level: Match::Exact,
            char_count: 1,
            freq: Some(4103),
            user_tier: 1,
            common_order: Some(490),
            is_common: true,
            ..Default::default()
        };
        assert!(
            xiang_think.rank_key(0, Form::Text, true) < xiang_dir.rank_key(0, Form::Text, true)
        );
    }

    // ── Step 3 校验：query_with_split_meta / completion_candidates_meta 逐条一致 ─

    #[test]
    fn test_dict_meta_parity_with_legacy_api() {
        let samples = [
            "nihao",
            "zhongguo",
            "xian",
            "yuan",
            "hou",
            "lian",
            "w",
            "a",
            "qv",
            "suanfa",
            "youxianji",
            "shuru",
        ];
        for input in samples {
            let (old_words, old_exact) = crate::dictionary::query_with_split(input);
            let (meta_entries, meta_exact) = crate::dictionary::query_with_split_meta(input);
            let meta_words: Vec<String> = meta_entries.iter().map(|e| e.word.clone()).collect();
            assert_eq!(
                old_exact, meta_exact,
                "exact_len mismatch on input `{input}`"
            );
            assert_eq!(
                old_words, meta_words,
                "word order mismatch on input `{input}`"
            );
            // 精确段必须携带 Some(norm_key)
            let norm = crate::pinyin::normalize_v(&input.to_lowercase());
            for entry in meta_entries.iter().take(meta_exact) {
                assert_eq!(
                    entry.pinyin.as_deref(),
                    Some(norm.as_str()),
                    "exact entry `{}` missing pinyin on `{input}`",
                    entry.word
                );
            }

            // completion_candidates_meta 必须与 completion_candidates 完全同序
            let old_comp = crate::dictionary::completion_candidates(input, 5);
            let meta_comp = crate::dictionary::completion_candidates_meta(input, 5);
            let meta_comp_words: Vec<String> = meta_comp.iter().map(|e| e.word.clone()).collect();
            assert_eq!(
                old_comp, meta_comp_words,
                "completion_candidates mismatch on `{input}`"
            );
            for entry in &meta_comp {
                assert!(
                    entry.pinyin.is_some(),
                    "completion entry `{}` missing full pinyin on `{input}`",
                    entry.word
                );
            }
        }
    }

    // ── Phase C 验收：v2 默认启用，CandidateMeta.match_level 完整填充，重排幂等 ──

    #[test]
    fn test_shadow_mode_meta_and_diff_attribution() {
        let mut engine = crate::Engine::new();
        assert!(engine.ranking_v2(), "Phase C 后 ranking_v2 默认启用");
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() > 0);
        // 统一 v2 归约已把 match_level 写入 CandidateMeta
        let m0 = engine.candidate_explain(0).expect("meta[0] should exist");
        assert!(m0.match_level.is_some());

        let diff = engine
            .diff_ranking("nihao")
            .expect("diff_ranking should return Some");
        assert_eq!(
            diff.old_order, diff.new_order,
            "v2 已转正，再排序应完全幂等"
        );
        assert!(diff.changed.is_empty());
        assert!(diff.explanation.is_empty());
    }

    // ── Phase D：形态簇单次排序与公理 1（打乱不变性）─────────────────────────────

    #[test]
    fn test_cluster_sort_keeps_variants_adjacent_and_shuffle_invariant() {
        let exact_hi = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            is_common: true,
            user_tier: 1,
            freq: Some(5000),
            ..Default::default()
        };
        let exact_lo = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            is_common: true,
            user_tier: 1,
            freq: Some(2000),
            ..Default::default()
        };
        let variant_att = Attestation {
            match_level: Match::Foreign,
            freq: Some(100),
            ..Default::default()
        };
        let variant_att_lo = Attestation {
            match_level: Match::Foreign,
            freq: Some(99),
            ..Default::default()
        };
        let base: Vec<(&str, &str, Form, RankKey)> = vec![
            (
                "喜欢",
                "喜欢",
                Form::Text,
                exact_hi.rank_key(0, Form::Text, true),
            ),
            (
                "喜欢😍",
                "喜欢",
                Form::Emoji,
                variant_att.rank_key(0, Form::Emoji, true),
            ),
            (
                "喜欢💕",
                "喜欢",
                Form::Emoji,
                variant_att_lo.rank_key(0, Form::Emoji, true),
            ),
            (
                "(^▽^)ノ",
                "喜欢",
                Form::Symbol,
                variant_att.rank_key(0, Form::Symbol, true),
            ),
            (
                "西欢",
                "西欢",
                Form::Text,
                exact_lo.rank_key(0, Form::Text, true),
            ),
        ];

        fn run<'a>(items: &[(&'a str, &'a str, Form, RankKey)]) -> Vec<&'a str> {
            let ord = cluster_sort_order(items.len(), true, |i| items[i]);
            ord.into_iter().map(|i| items[i].0).collect()
        }

        let expected = vec!["喜欢", "喜欢😍", "喜欢💕", "(^▽^)ノ", "西欢"];
        assert_eq!(run(&base), expected);

        // 逆序与多种伪随机打乱下，簇锚定顺序必须严格一致（公理 1）
        let mut rev = base.clone();
        rev.reverse();
        assert_eq!(run(&rev), expected);

        let mut perm = base.clone();
        let mut seed = 0x517cc1b727220a95u64;
        for _ in 0..8 {
            for i in (1..perm.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let j = (seed as usize) % (i + 1);
                perm.swap(i, j);
            }
            assert_eq!(run(&perm), expected, "打乱输入后簇排序结果必须完全一致");
        }
    }

    #[test]
    fn test_low_freq_exact_multi_char_demotion() {
        // 1. 有可信精确词时，低频多字精确词（< 500）降权至 tier 6：位于前缀扩展(tier 5)之后，
        //    但仍严格优先于模糊音/纠错(tier 7)与外文(tier 9)
        let kankan_rare = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(401),
            user_tier: 3,
            ..Default::default()
        };
        let kankan_mid = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(1442),
            user_tier: 3,
            ..Default::default()
        };
        let kankan_ext = Attestation {
            match_level: Match::Extension,
            extent_rank: 2,
            char_count: 4,
            freq: Some(1678), // 侃侃而谈（>= CREDIBLE_EXACT_FREQ，可信音节边界扩展）
            user_tier: 3,
            ..Default::default()
        };
        let fuzzy = Attestation {
            match_level: Match::Inferred,
            char_count: 3,
            freq: Some(2000),
            user_tier: 3,
            is_variant: true,
            ..Default::default()
        };
        assert_eq!(kankan_mid.effective_match_tier(true), 4);
        assert_eq!(kankan_ext.effective_match_tier(true), 5);
        assert_eq!(kankan_rare.effective_match_tier(true), 6);
        assert_eq!(fuzzy.effective_match_tier(true), 7);
        assert!(
            kankan_mid.rank_key(0, Form::Text, true) < kankan_ext.rank_key(0, Form::Text, true)
        );
        assert!(
            kankan_ext.rank_key(0, Form::Text, true) < kankan_rare.rank_key(0, Form::Text, true)
        );
        assert!(kankan_rare.rank_key(0, Form::Text, true) < fuzzy.rank_key(0, Form::Text, true));

        // 2. 阈值边界：>= 500 保持 tier 4，不受影响
        let boundary = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(LOW_FREQ_EXACT_WORD_THRESHOLD),
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(boundary.effective_match_tier(true), 4);

        // 3. 单字豁免：即使词频很低也留在 tier 4，不降权
        let single_low = Attestation {
            match_level: Match::Exact,
            char_count: 1,
            freq: Some(30),
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(single_low.effective_match_tier(true), 4);

        // 4. 无可信精确词时（如长专名「机器学习=1」「神经网络=401」），保留 tier 4 不被整句/扩展压过
        assert_eq!(kankan_rare.effective_match_tier(false), 4);

        // 5. 领域词无系统词频（freq=None，如「中华人民共和国」），不降权
        let domain_only = Attestation {
            match_level: Match::Exact,
            char_count: 7,
            freq: None,
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(domain_only.effective_match_tier(true), 4);
    }

    #[test]
    fn test_low_freq_extension_demotion_and_tier6_order() {
        // 1. 高频扩展（看看有没有=2082, extent=3）保持 tier 5，压过低频精确（砍砍=401, tier 6, extent=0）
        //    与低频扩展（侃侃訚訚=401, tier 6, extent=2）；
        //    同落 tier 6 时，精确词（extent=0）必须严格优于扩展词（extent>=1），
        //    且低频扩展仍严格优于模糊音/纠错（tier 7）。
        let ext_high = Attestation {
            match_level: Match::Extension,
            extent_rank: 3,
            char_count: 5,
            freq: Some(2082),
            user_tier: 3,
            ..Default::default()
        };
        let exact_low = Attestation {
            match_level: Match::Exact,
            extent_rank: 0,
            char_count: 2,
            freq: Some(401),
            user_tier: 3,
            ..Default::default()
        };
        let ext_low = Attestation {
            match_level: Match::Extension,
            extent_rank: 2,
            char_count: 4,
            freq: Some(401),
            user_tier: 3,
            ..Default::default()
        };
        let ext_low_min_extent = Attestation {
            match_level: Match::Extension,
            extent_rank: 1,
            char_count: 3,
            freq: Some(499),
            user_tier: 3,
            ..Default::default()
        };
        let fuzzy = Attestation {
            match_level: Match::Inferred,
            char_count: 3,
            freq: Some(3000),
            user_tier: 3,
            is_variant: true,
            ..Default::default()
        };

        assert_eq!(ext_high.effective_match_tier(true), 5);
        assert_eq!(exact_low.effective_match_tier(true), 6);
        assert_eq!(ext_low.effective_match_tier(true), 6);
        assert_eq!(ext_low_min_extent.effective_match_tier(true), 6);
        assert_eq!(fuzzy.effective_match_tier(true), 7);

        let k_ext_hi = ext_high.rank_key(0, Form::Text, true);
        let k_ex_lo = exact_low.rank_key(0, Form::Text, true);
        let k_ext_lo_1 = ext_low_min_extent.rank_key(0, Form::Text, true);
        let k_ext_lo_2 = ext_low.rank_key(0, Form::Text, true);
        let k_fuzzy = fuzzy.rank_key(0, Form::Text, true);
        assert!(
            k_ext_hi < k_ex_lo,
            "高频扩展(tier 5) 应优于低频精确(tier 6)"
        );
        assert!(
            k_ex_lo < k_ext_lo_1,
            "同在 tier 6 时低频精确(extent=0) 必须优于低频扩展(extent=1，即便扩展词频更高)"
        );
        assert!(k_ext_lo_1 < k_ext_lo_2);
        assert!(
            k_ext_lo_2 < k_fuzzy,
            "低频扩展(tier 6) 仍必须优于模糊音/纠错(tier 7)"
        );

        // 2. 常用/用户前缀补全（tier 3）完全不受低频门槛影响
        let comp_common = Attestation {
            match_level: Match::Extension,
            extent_rank: 1,
            char_count: 2,
            freq: Some(3055),
            is_completion: true,
            is_common: true,
            user_tier: 1,
            ..Default::default()
        };
        let comp_user_low = Attestation {
            match_level: Match::Extension,
            extent_rank: 1,
            char_count: 2,
            freq: Some(100),
            is_completion: true,
            is_user: true,
            user_boosted: true,
            user_tier: 0,
            ..Default::default()
        };
        assert_eq!(comp_common.effective_match_tier(true), 3);
        assert_eq!(comp_user_low.effective_match_tier(true), 3);

        // 3. 阈值边界：可信门槛 CREDIBLE_EXACT_FREQ (1600) 留在 tier 5，中频非可信扩展与领域无频扩展落入 tier 6
        let ext_boundary = Attestation {
            match_level: Match::Extension,
            extent_rank: 1,
            char_count: 3,
            freq: Some(crate::CREDIBLE_EXACT_FREQ),
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(ext_boundary.effective_match_tier(true), 5);
        let ext_mid = Attestation {
            match_level: Match::Extension,
            extent_rank: 1,
            char_count: 3,
            freq: Some(1364), // 有鉴于：中频非可信扩展，不得反超精确词 右键(401, extent=0)
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(ext_mid.effective_match_tier(true), 6);
        assert!(
            exact_low.rank_key(0, Form::Text, true) < ext_mid.rank_key(0, Form::Text, true),
            "同在 tier 6 时精确词 右键(extent=0) 必须优于中频扩展 有鉴于(extent=1)"
        );

        // 4. 护栏：exact_has_credible == false、用户/常用/上下文提权均不降权；
        //    无系统词频冷门领域扩展(freq=None，如 油尖旺区/右键菜单)与非音节边界扩展(extent>=100，如 右江)落入 tier 6
        assert_eq!(ext_low.effective_match_tier(false), 5);
        let ext_domain = Attestation {
            match_level: Match::Extension,
            extent_rank: 2,
            char_count: 4,
            freq: None,
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(ext_domain.effective_match_tier(true), 6);
        assert!(
            exact_low.rank_key(0, Form::Text, true) < ext_domain.rank_key(0, Form::Text, true),
            "精确词 右键(extent=0) 必须优于冷门领域扩展 油尖旺区/右键菜单(freq=None)"
        );
        let ext_non_boundary = Attestation {
            match_level: Match::Extension,
            extent_rank: 101,
            char_count: 2,
            freq: Some(2000),
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(ext_non_boundary.effective_match_tier(true), 6);
        let mut ext_common = ext_low;
        ext_common.is_common = true;
        assert_eq!(ext_common.effective_match_tier(true), 5);
        let mut ext_ctx = ext_low;
        ext_ctx.context_lift = 4;
        assert_eq!(ext_ctx.effective_match_tier(true), 5);
    }

    #[test]
    fn test_variant_tier0_requires_common_or_user_boosted() {
        // chongzhi：精确词 充值=1128（!exact_has_credible，tier 4），
        // 非高频/非常用变体 弘治=2029 / 虫子=1910 不得借系统词频 >= 1600 跃迁 tier 0 反超精确词。
        let exact_chongzhi = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(1128),
            user_tier: 3,
            ..Default::default()
        };
        let non_common_variant = Attestation {
            match_level: Match::Inferred,
            char_count: 2,
            freq: Some(2029),
            user_tier: 3,
            is_variant: true,
            has_exact_word: true,
            ..Default::default()
        };
        let common_variant = Attestation {
            match_level: Match::Inferred,
            char_count: 2,
            freq: Some(4298),
            user_tier: 1,
            is_common: true,
            is_variant: true,
            has_exact_word: true,
            ..Default::default()
        };
        let no_exact_variant = Attestation {
            match_level: Match::Inferred,
            char_count: 2,
            freq: Some(2068),
            user_tier: 3,
            is_variant: true,
            has_exact_word: false,
            ..Default::default()
        };
        assert_eq!(exact_chongzhi.effective_match_tier(false), 4);
        assert_eq!(non_common_variant.effective_match_tier(false), 7);
        assert_eq!(common_variant.effective_match_tier(false), 0);
        assert_eq!(no_exact_variant.effective_match_tier(false), 0);
        assert!(
            exact_chongzhi.rank_key(0, Form::Text, false)
                < non_common_variant.rank_key(0, Form::Text, false),
            "精确词 充值 必须压过非常用变体 弘治/虫子"
        );
        assert!(
            common_variant.rank_key(0, Form::Text, false)
                < exact_chongzhi.rank_key(0, Form::Text, false),
            "常用纠错词（如 zhonggou→中国）在无可信精确命中时仍可补位"
        );
    }

    #[test]
    fn test_non_complete_overlong_alias_falls_back_to_extension() {
        let sh_ces = InputShape::build("ces");
        assert!(!sh_ces.splits_clean);

        // 非完整拼音下命中目标字数（2 字）归 Shape
        let shape_2 = match_of(
            &sh_ces,
            &MatchInput {
                source: Source::Dictionary,
                reasons: reason::EXACT_PINYIN | reason::USER_WORD,
                pinyin: Some("ces"),
                pinyin_len: 3,
                char_count: 2,
                total_chars: 2,
                clean_coverage: false,
                is_loose_combo: false,
            },
        );
        assert_eq!(shape_2, Match::Shape);

        // 非完整拼音下超长历史别名（如 ces -> 测识别，3 字不满足目标字数）必须归 Extension
        let alias_3_with_py = match_of(
            &sh_ces,
            &MatchInput {
                source: Source::Dictionary,
                reasons: reason::EXACT_PINYIN | reason::USER_WORD,
                pinyin: Some("ces"),
                pinyin_len: 3,
                char_count: 3,
                total_chars: 3,
                clean_coverage: false,
                is_loose_combo: false,
            },
        );
        assert_eq!(alias_3_with_py, Match::Extension);

        let alias_3_no_py = match_of(
            &sh_ces,
            &MatchInput {
                source: Source::Dictionary,
                reasons: reason::EXACT_PINYIN | reason::USER_WORD,
                pinyin: None,
                pinyin_len: 3,
                char_count: 3,
                total_chars: 3,
                clean_coverage: false,
                is_loose_combo: false,
            },
        );
        assert_eq!(alias_3_no_py, Match::Extension);

        // 完整拼音下目标字数 2 字词仍归 Exact
        let sh_ceshi = InputShape::build("ceshi");
        assert!(sh_ceshi.splits_clean);
        let full_2 = match_of(
            &sh_ceshi,
            &MatchInput {
                source: Source::Dictionary,
                reasons: reason::EXACT_PINYIN | reason::USER_WORD,
                pinyin: Some("ceshi"),
                pinyin_len: 5,
                char_count: 2,
                total_chars: 2,
                clean_coverage: false,
                is_loose_combo: false,
            },
        );
        assert_eq!(full_2, Match::Exact);
    }

    #[test]
    fn test_unboosted_user_word_does_not_take_tier0_or_completion_tier3() {
        let mut att_exact_low = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(1),
            is_user: true,
            user_boosted: false,
            user_tier: 3,
            ..Default::default()
        };
        assert!(!att_exact_low.credible(), "未提权低频用户词不得视为可信");
        assert_eq!(
            att_exact_low.effective_match_tier(true),
            6,
            "未提权且低频用户词在有可信精确词时应让位"
        );

        let mut att_comp_unboosted = Attestation {
            match_level: Match::Extension,
            extent_rank: 1,
            char_count: 2,
            freq: Some(100),
            is_completion: true,
            is_user: true,
            user_boosted: false,
            user_tier: 3,
            ..Default::default()
        };
        assert_eq!(
            att_comp_unboosted.effective_match_tier(true),
            6,
            "未提权且低频用户补全词不应升入 tier 3"
        );

        att_exact_low.user_boosted = true;
        att_exact_low.user_tier = 0;
        att_comp_unboosted.user_boosted = true;
        att_comp_unboosted.user_tier = 0;
        assert!(att_exact_low.credible());
        assert_eq!(att_exact_low.effective_match_tier(true), 0);
        assert_eq!(att_comp_unboosted.effective_match_tier(true), 3);
    }

    #[test]
    fn pure_initial_sentence_extent_accepts_digraph_ambiguity_range() {
        let shape = InputShape::build("zhrmghg");
        assert_eq!(shape.syllable_count, 6);
        let mk = |char_count: usize| MatchInput {
            source: Source::Sentence,
            reasons: 0,
            pinyin: None,
            pinyin_len: 0,
            char_count,
            total_chars: char_count,
            clean_coverage: false,
            is_loose_combo: false,
        };
        assert_eq!(extent_of(&shape, &mk(6), Match::Composed), 0);
        assert_eq!(extent_of(&shape, &mk(7), Match::Composed), 0);
        assert_eq!(extent_of(&shape, &mk(8), Match::Composed), 2);
    }

    #[test]
    fn clean_sentence_prevents_inferred_correction_tier0_override() {
        let corr_common = Attestation {
            match_level: Match::Inferred,
            extent_rank: 2,
            char_count: 2,
            freq: Some(3000),
            is_common: true,
            is_variant: true,
            has_clean_sentence: true,
            ..Default::default()
        };
        assert_eq!(
            corr_common.effective_match_tier(false),
            7,
            "存在全精确整句时，非截断纠错退至 tier 7，不得抢占首屏及合法扩展词槽位"
        );
        let corr_non_common = Attestation {
            is_common: false,
            ..corr_common
        };
        assert_eq!(
            corr_non_common.effective_match_tier(false),
            7,
            "存在全精确整句时，非常用非截断纠错应退回 tier 7"
        );
        let corr_with_shape = Attestation {
            match_level: Match::Inferred,
            char_count: 2,
            freq: Some(3000),
            is_common: true,
            is_variant: true,
            has_credible_shape: true,
            ..Default::default()
        };
        assert_eq!(
            corr_with_shape.effective_match_tier(false),
            7,
            "存在可信 Shape 词时，Inferred 纠错不得升至 tier 0"
        );
        let trunc_with_shape = Attestation {
            match_level: Match::Truncation,
            char_count: 2,
            freq: Some(3000),
            is_common: true,
            is_variant: true,
            has_credible_shape: true,
            ..Default::default()
        };
        assert_eq!(
            trunc_with_shape.effective_match_tier(false),
            6,
            "存在可信 Shape 词时，Truncation 变体不得升至 tier 0"
        );
        let trunc_prefix = Attestation {
            match_level: Match::Truncation,
            char_count: 4,
            freq: Some(3000),
            is_common: true,
            is_variant: true,
            is_variant_prefix: true,
            ..Default::default()
        };
        assert_eq!(
            trunc_prefix.effective_match_tier(false),
            6,
            "前缀扩展变体不得冒充精确截断升至 tier 0"
        );
    }
}
