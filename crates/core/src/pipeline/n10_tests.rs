//! N10 属性测试：任意权重组合下，用户的 pin / demote 永不被自动策略覆写。
//!
//! N10（ARCHITECTURE-OMNIPLATFORM §9 结构不变量）：用户的显式操作
//! （pin / demote / delete）永远优先于任何自动策略（D7 反射锁定、慢脑补丁）。
//!
//! 方法：固定种子 LCG 生成 100 组 `DecodeConfig`（全部权重字段在各自类型的
//! 合理区间内随机化），每组跑一次完整解码管线，断言三条不变式：
//!   ① pinned 词恒为首选候选（位置 0）；
//!   ② demoted 词恒排在所有非 demoted 词之后；
//!   ③ pinned 词的 `RankKey` 恒小于任何非 pinned 词。
//!
//! fixture 刻意构造反向张力：pinned 词给低词频（自动策略下它自然垫底），
//! demoted 词给高词频（自动策略下它自然居首）——若用户标记被权重覆写，
//! 断言必然失败。全程只用 `MockLexicon` / `MockMemory`，不依赖真实词库/LM 文件。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use protocol::EditState;

use crate::pipeline::{DecodeConfig, PipelineCandidate, decode_pinyin_candidates};
use crate::sentence::SentenceTuning;
use crate::test_support::{MockLexicon, MockMemory};

/// 固定种子：保证 100 组权重跨运行、跨平台可复现。
const SEED: u64 = 0x1234_5678;
/// 属性测试组数。
const GROUPS: usize = 100;
/// Q20 定点单位（1.0 = 1 << 20）。
const Q20: i64 = 1_048_576;

/// 置顶词：低词频——自动策略下它自然垫底，pin 必须把它提到首位。
const PIN_WORD: &str = "拟好";
/// 降权词：高词频——自动策略下它自然居首，demote 必须把它压到非降权词之后。
const DEMOTE_WORD: &str = "你号";
/// 普通词：中频，作对照组。
const NORMAL_WORD: &str = "你好";
/// 输入拼音：非内置短语码、非日期触发词、非符号提示键，且词库中无以它为前缀的更长词。
const INPUT: &str = "nihao";

/// 确定性 LCG（零依赖，可复现）。
struct Lcg(u64);

impl Lcg {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    fn bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }

    /// [lo, hi] 闭区间均匀取值。
    fn u32_in(&mut self, lo: u32, hi: u32) -> u32 {
        let span = u64::from(hi) - u64::from(lo) + 1;
        lo + (self.next_u64() % span) as u32
    }

    fn usize_in(&mut self, lo: usize, hi: usize) -> usize {
        let span = hi as u64 - lo as u64 + 1;
        lo + (self.next_u64() % span) as usize
    }

    fn i64_in(&mut self, lo: i64, hi: i64) -> i64 {
        let span = (hi as i128 - lo as i128 + 1) as u64;
        let v = (self.next_u64() % span) as i128 + lo as i128;
        v as i64
    }
}

/// 生成一组全字段随机化的权重（各字段在类型合理区间内）。
fn random_config(lcg: &mut Lcg) -> DecodeConfig {
    DecodeConfig {
        page_size: lcg.usize_in(5, 9),
        max_pages: lcg.usize_in(1, 8),
        fuzzy_flags: lcg.u32_in(0, 0x3FF),
        correction_enabled: lcg.bool(),
        polyphone_correction_enabled: lcg.bool(),
        mix_mode_enabled: lcg.bool(),
        completion_enabled: lcg.bool(),
        phrase_enabled: lcg.bool(),
        context_enabled: lcg.bool(),
        emoji_enabled: lcg.bool(),
        use_builtin_phrases: lcg.bool(),
        use_builtin_pins: lcg.bool(),
        sort_mode: lcg.u32_in(0, 3) as u8,
        cluster_slot_limit: lcg.usize_in(1, 5),
        credible_exact_freq: lcg.u32_in(200, 10_000),
        context_weight_cap: lcg.u32_in(0, 64),
        context_builtin_weight: lcg.u32_in(0, 64),
        english_prefix_demote_oov: lcg.u32_in(0, 4),
        sentence_delta_limit_q20: lcg.i64_in(0, 6 * Q20),
        sentence_abbrev_delta_limit_q20: lcg.i64_in(0, 8 * Q20),
        sentence_lm_floor_q20: lcg.i64_in(-12 * Q20, 0),
        neural_sentence_lm_floor_q20: lcg.i64_in(-20 * Q20, 0),
        sentence_tuning: SentenceTuning {
            abbrev_penalty_q20: lcg.i64_in(0, 8 * Q20),
            edit_cost_q20: lcg.i64_in(0, 16 * Q20),
            low_freq_cutoff: lcg.u32_in(0, 1_000),
            low_freq_penalty_q20: lcg.i64_in(-4 * Q20, 4 * Q20),
            bigram_min_count: lcg.u32_in(0, 10),
            two_char_strong_score_q20: lcg.i64_in(-24 * Q20, 0),
            two_char_margin_score_q20: lcg.i64_in(-24 * Q20, 0),
            neural_lm_weight_milli: lcg.i64_in(0, 3_000),
            neural_rerank_top_n: lcg.usize_in(1, 64),
            neural_beam_width: lcg.usize_in(4, 64),
            neural_context_chars: lcg.usize_in(0, 32),
            neural_short_rerank_top_k: lcg.usize_in(0, 16),
        },
    }
}

/// 小词库 + 用户记忆：同一拼音下三个词（普通 / 置顶 / 降权）。
fn fixture() -> (MockLexicon, MockMemory) {
    let mut lex = MockLexicon::new().with_full_dict_ready();
    lex.add_sys(INPUT, NORMAL_WORD, 3700);
    lex.add_sys(INPUT, PIN_WORD, 300);
    lex.add_sys(INPUT, DEMOTE_WORD, 3800);
    lex.add_common(INPUT, NORMAL_WORD, 5);

    let mut mem = MockMemory::new();
    mem.pins.insert(PIN_WORD.to_string());
    mem.demotes.insert(DEMOTE_WORD.to_string());
    (lex, mem)
}

/// 候选序列的可读快照（位置:词[explicit_rank/demoted]），用于失败复现。
fn listing(cands: &[PipelineCandidate]) -> String {
    cands
        .iter()
        .enumerate()
        .map(|(i, c)| {
            format!(
                "{i}:{}[rank={},demoted={}]",
                c.raw_word, c.score_trace.explicit_rank, c.score_trace.demoted
            )
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn n10_user_marks_survive_arbitrary_weight_combinations() {
    let (lex, mem) = fixture();
    let state = EditState::default();
    let raw: Vec<char> = INPUT.chars().collect();
    let mut lcg = Lcg(SEED);

    for group in 0..GROUPS {
        let cfg = random_config(&mut lcg);
        let cands = decode_pinyin_candidates(&lex, &mem, &state, &raw, &cfg);
        let ctx = || {
            format!(
                "group={group} seed={SEED:#X}\nweights={cfg:?}\ncandidates: {}",
                listing(&cands)
            )
        };

        // 健全性：三个词都必须出现，否则属性测试失去意义
        let pin_pos = cands.iter().position(|c| c.raw_word == PIN_WORD);
        let demote_pos = cands.iter().position(|c| c.raw_word == DEMOTE_WORD);
        let normal_pos = cands.iter().position(|c| c.raw_word == NORMAL_WORD);
        assert!(pin_pos.is_some(), "pinned 词缺失：{}", ctx());
        assert!(demote_pos.is_some(), "demoted 词缺失：{}", ctx());
        assert!(normal_pos.is_some(), "普通词缺失：{}", ctx());

        // 不变式①：pinned 词恒为首选候选
        assert_eq!(
            pin_pos,
            Some(0),
            "不变式①被破坏：pinned 词不是首选——{}",
            ctx()
        );

        // 不变式②：demoted 词恒排在所有非 demoted 词之后
        let demote_pos = demote_pos.unwrap();
        for (i, c) in cands.iter().enumerate().take(demote_pos) {
            assert!(
                !c.score_trace.demoted,
                "不变式②被破坏：位置 {i} 的 {} 出现在 demoted 词之前——{}",
                c.raw_word,
                ctx()
            );
        }

        // 不变式③：pinned 词的 RankKey 恒小于任何非 pinned 词
        let pin_key = cands[0].score_trace.to_rank_key();
        for (i, c) in cands.iter().enumerate().skip(1) {
            assert!(
                pin_key < c.score_trace.to_rank_key(),
                "不变式③被破坏：位置 {i} 的 {} RankKey 不大于 pinned 词——{}",
                c.raw_word,
                ctx()
            );
        }
    }
}
