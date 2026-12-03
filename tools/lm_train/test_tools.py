"""tools/lm_train 工具链单元测试。"""

from __future__ import annotations

import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_disc_dataset
import build_eval_sets
import build_ngram
import clean_corpus
import decontaminate
import eval_diff
import export_tsnl
import models
import pack_train_kit
import pinyin_align
import prepare_corpus
import prepare_t0_sample
import rerank_eval
import score_t0
import score_teacher_local
import train
import train_disc
import vocab


class TestEvalDiff(unittest.TestCase):
    def test_mcnemar_exact_p_and_chi2(self) -> None:
        m7 = eval_diff.mcnemar_test(7, 0)
        self.assertAlmostEqual(m7["p_exact"], 0.015625, places=10)
        self.assertIsNone(m7["chi2"])
        self.assertTrue(m7["significant_005"])

        m_tie = eval_diff.mcnemar_test(12, 12)
        self.assertEqual(m_tie["p_exact"], 1.0)
        self.assertFalse(m_tie["significant_005"])

        m_large = eval_diff.mcnemar_test(30, 5)
        expected_chi2 = ((abs(30 - 5) - 1) ** 2) / 35
        self.assertAlmostEqual(m_large["chi2"], expected_chi2, places=10)
        self.assertTrue(m_large["significant_005"])

    def test_compare_eval_runs_counts_and_regressions(self) -> None:
        header = "case_id\tcategory\tpinyin\texpected\teng_rank\teng_full_rank\teng_total\teng_top1\teng_top1_full\teng_edit_dist\tref_len\tdec_rank\tdec_count\tdec_top1\tdec_top1_score\tdec_edit_dist\telapsed_us\n"
        base_rows = [
            "C1\tdaily\tp1\t甲乙丙\t1\t1\t5\t甲乙丙\t1\t0\t3\t1\t5\t甲乙丙\t-10.0\t0\t100",
            "C2\tdaily\tp2\t丁戊己\t2\t2\t5\t错词\t1\t2\t3\t2\t5\t错词\t-11.0\t2\t100",
            "C3\twork\tp3\t庚辛壬\tINF\tINF\t5\t错词\t1\t3\t3\tINF\t5\t错词\t-12.0\t3\t100",
        ]
        cand_rows = [
            "C1\tdaily\tp1\t甲乙丙\t2\t2\t5\t错了\t1\t2\t3\t2\t5\t错了\t-10.0\t2\t100",
            "C2\tdaily\tp2\t丁戊己\t1\t1\t5\t丁戊己\t1\t0\t3\t1\t5\t丁戊己\t-11.0\t0\t100",
            "C3\twork\tp3\t庚辛壬\t1\t1\t5\t庚辛壬\t1\t0\t3\t1\t5\t庚辛壬\t-12.0\t0\t100",
        ]
        with tempfile.TemporaryDirectory() as td:
            p_base = Path(td) / "base.tsv"
            p_cand = Path(td) / "cand.tsv"
            p_base.write_text(header + "\n".join(base_rows) + "\n", encoding="utf-8")
            p_cand.write_text(header + "\n".join(cand_rows) + "\n", encoding="utf-8")

            res = eval_diff.compare_eval_runs(p_base, p_cand, rank_col="eng_rank", top_k=1)
            paired = res["overall"]["paired"]
            self.assertEqual(paired["improved"], 2)
            self.assertEqual(paired["regressed"], 1)
            self.assertEqual(paired["both_hit"], 0)
            self.assertEqual(paired["both_miss"], 0)
            self.assertEqual(paired["net"], 1)
            self.assertEqual(len(res["overall"]["regressed_cases"]), 1)
            self.assertEqual(res["overall"]["regressed_cases"][0][0].case_id, "C1")


class TestDecontaminate(unittest.TestCase):
    def test_sixgram_and_short_exact_and_exam_skip(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            blind = Path(td) / "blind.tsv"
            blind.write_text(
                "# comment\n"
                "B001\tdaily\tjintian\t今天早上出门有点冷\n",
                encoding="utf-8",
            )
            exam = Path(td) / "exam.tsv"
            exam.write_text(
                "[L1-A]\n"
                "shi\t是\t3\n"
                "lu\t!胪贼\t5\n"
                "zh\t@no_src=Combo\t5\n"
                "zg\t>中国>这个\t9\n"
                "suanfa\t算法\t1\n",
                encoding="utf-8",
            )
            dec = decontaminate.Decontaminator.from_eval_files([blind], exam)
            self.assertEqual(dec.is_contaminated("听说今天早上出门真不错"), "6gram")
            self.assertEqual(dec.is_contaminated("今天，早上出门有点冷。"), "6gram")
            self.assertEqual(dec.is_contaminated("算法"), "exact")
            self.assertIsNone(dec.is_contaminated("学习算法设计与分析"))
            # 反向断言 !胪贼 与单字 是 不应误杀正常文本
            self.assertIsNone(dec.is_contaminated("胪贼"))
            self.assertIsNone(dec.is_contaminated("这是一个普通句子"))
            # >中国>这个 中的短词应进 short_exact
            self.assertEqual(dec.is_contaminated("中国"), "exact")


class TestBuildNgramFixes(unittest.TestCase):
    def test_three_defect_fixes_and_decontam(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            db_path = root / "dict.db"
            con = sqlite3.connect(str(db_path))
            con.execute("CREATE TABLE system_dict (word TEXT, frequency INT)")
            words = [("的", 5000), ("了", 4000), ("今天", 3000), ("天气", 2500), ("不错", 2000)]
            extra_words = [chr(0x5000 + i) for i in range(120)]
            for w in extra_words:
                words.append((w, 10))
            con.executemany("INSERT INTO system_dict VALUES (?, ?)", words)
            con.commit()
            con.close()

            corpus_path = root / "corpus.txt"
            lines = []
            # High freq "的" vs "了" so max > 99.9%
            for _ in range(50):
                lines.append("今天天气不错。的了。\n")
            for _ in range(200):
                lines.append("的的的的的的的，今天天气。\n")
            # Cross-punctuation "不错" followed by "的" must NOT produce ("不错", "的") bigram
            # Over 70 distinct successors of "的" with count>=2 to test per_prev=0
            for i in range(75):
                w = extra_words[i]
                lines.append(f"的{w}\n" * 2)
            # Contaminated line matching eval_tsv
            eval_tsv = root / "eval.tsv"
            eval_tsv.write_text("E1\tdaily\tp\t今天天气真的好\n", encoding="utf-8")
            lines.append("今天天气真的好\n" * 5)

            corpus_path.write_text("".join(lines), encoding="utf-8")

            out_dir = root / "out"
            tables = build_ngram.build_ngram_artifacts(
                dict_db=db_path,
                corpus_inputs=[corpus_path],
                out_dir=out_dir,
                min_bigram=2,
                per_prev=0,
                use_decontam=True,
                extra_eval_tsvs=[eval_tsv],
            )
            # 1. 去污染应剔除 5 行
            self.assertEqual(tables["decontamination"]["removed_lines"], 5)
            # 2. <bos> 边必须大于 0（"今天"、"的" 等句首词）
            self.assertGreater(tables["stats"]["bos_edges"], 0)
            # 3. 检查 seg_a 布局：node 0 (<bos>) 出度 > 0，且“的”的出度 > 64
            seg_a = (out_dir / "seg_a.bin").read_bytes()
            seg_b = (out_dir / "seg_b.bin").read_bytes()
            vocab = (out_dir / "vocab.txt").read_text(encoding="utf-8").splitlines()
            wid_de = vocab.index("的")
            wid_le = vocab.index("了")
            wid_bucuo = vocab.index("不错")
            def start_of(nid: int) -> int:
                v = int.from_bytes(seg_a[nid * 5 : nid * 5 + 4], "little")
                return v & 0x7FFFFF
            def uni_idx_of(nid: int) -> int:
                v = int.from_bytes(seg_a[nid * 5 : nid * 5 + 4], "little")
                return (v >> 23) & 0xFF
            de_deg = start_of(wid_de + 1) - start_of(wid_de)
            self.assertGreater(de_deg, 64)
            # “不错”后继不应有跨标点的“的”
            bc_lo, bc_hi = start_of(wid_bucuo), start_of(wid_bucuo + 1)
            bc_succs = {
                int.from_bytes(seg_b[k * 3 : k * 3 + 3], "little") & 0xFFFFF
                for k in range(bc_lo, bc_hi)
            }
            self.assertNotIn(wid_de, bc_succs)
            # 头部最高频词“的”和“了”的 uni_idx 不应被同时截平到 255
            self.assertEqual(uni_idx_of(wid_de), 255)
            self.assertLess(uni_idx_of(wid_le), 255)


class TestT0Scripts(unittest.TestCase):
    def test_prepare_and_score_t0_blinding_stratification_and_bounds(self) -> None:
        import json

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            nbest_path = root / "nbest.jsonl"
            cats = [
                ("daily_chat", 100),
                ("work_office", 80),
                ("tech_dev", 70),
                ("homophone_de", 60),
                ("homophone_zai", 50),
                ("news_knowledge", 50),
                ("abbrev_mixed", 50),
                ("homophone_misc", 40),
            ]
            seq = 1
            with nbest_path.open("w", encoding="utf-8") as f:
                for cat, cnt in cats:
                    for i in range(cnt):
                        cid = f"B{seq:03d}"
                        seq += 1
                        expected = f"期望文本{cid}"
                        # 偶数条 B1.1 排第 1，奇数条排第 2（均在 Top-20 内）
                        cands = (
                            [
                                {"rank": 1, "text": expected, "score": -10.0},
                                {"rank": 2, "text": f"错项{cid}", "score": -10.5},
                            ]
                            if i % 2 == 0
                            else [
                                {"rank": 1, "text": f"错项{cid}", "score": -10.0},
                                {"rank": 2, "text": expected, "score": -10.5},
                            ]
                        )
                        row = {
                            "case_id": cid,
                            "category": cat,
                            "pinyin": "mtceshi" if cat == "abbrev_mixed" else "ceshipinyin",
                            "expected": expected,
                            "eng_rank": 1 if i % 2 == 0 else 2,
                            "dec_rank": 1 if i % 2 == 0 else 2,
                            "candidates": cands,
                        }
                        f.write(json.dumps(row, ensure_ascii=False) + "\n")

            out_dir = root / "t0"
            meta = prepare_t0_sample.prepare_t0_batches(
                nbest_path=nbest_path,
                out_dir=out_dir,
                sample_ratio=0.30,
                top_n=20,
                batch_size=10,
                seed=42,
            )
            self.assertEqual(meta["total_sampled"], 150)
            self.assertEqual(meta["num_batches"], 15)
            self.assertEqual(meta["by_category_counts"]["daily_chat"], 30)
            self.assertEqual(meta["by_category_counts"]["homophone_misc"], 12)

            # 严禁在任何 batch 文件泄露 expected/答案标签/score/coarse_rank
            for bf in out_dir.glob("batch_*.txt"):
                txt = bf.read_text(encoding="utf-8")
                self.assertNotIn("expected", txt)
                self.assertNotIn("coarse_rank", txt)
                self.assertNotIn("dec_rank", txt)
                self.assertNotIn("-10.", txt)

            perm_map = json.loads((out_dir / "perm_map.json").read_text(encoding="utf-8"))
            self.assertEqual(len(perm_map), 150)
            # 确认洗牌确实打乱了 coarse_rank=1 的位置
            first_slot_ranks = {v["choices"]["1"]["coarse_rank"] for v in perm_map.values()}
            self.assertEqual(first_slot_ranks, {1, 2})

            # 构造满分 T0 选择并验证打分 & McNemar
            choices_file = root / "choices.tsv"
            lines = []
            for cid, entry in sorted(perm_map.items()):
                picked = None
                for k, v in entry["choices"].items():
                    if v["text"] == entry["expected"]:
                        picked = k
                        break
                self.assertIsNotNone(picked)
                lines.append(f"{cid}\t{picked}\n")
            choices_file.write_text("".join(lines), encoding="utf-8")

            res = score_t0.score_t0_results(out_dir / "perm_map.json", [choices_file])
            ov = res["overall"]
            self.assertEqual(ov["n"], 150)
            self.assertAlmostEqual(ov["t0_top1_pct"], 100.0)
            self.assertEqual(ov["regressed"], 0)
            self.assertGreater(ov["improved"], 0)
            self.assertTrue(ov["mcnemar"]["significant_005"])

            # UTF-8 BOM 兼容校验
            bom_choices = root / "choices_bom.tsv"
            bom_choices.write_text("".join(lines), encoding="utf-8-sig")
            parsed_bom = score_t0.load_choices([bom_choices])
            self.assertEqual(len(parsed_bom), 150)
            self.assertNotIn("\ufeffB001", parsed_bom)
            self.assertIn("B001", parsed_bom)

            # 越界校验
            bad_choices = root / "bad.tsv"
            lines[0] = f"{sorted(perm_map.keys())[0]}\t99\n"
            bad_choices.write_text("".join(lines), encoding="utf-8")
            with self.assertRaises(ValueError):
                score_t0.score_t0_results(out_dir / "perm_map.json", [bad_choices])


class TestVocab(unittest.TestCase):
    def test_synthetic_vocab_save_load_and_nbest_unk_counts(self) -> None:
        import json

        chars = list("今天气不错感谢站")
        v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + chars)
        self.assertEqual(vocab.PAD_ID, 0)
        self.assertEqual(vocab.BOS_ID, 1)
        self.assertEqual(vocab.EOS_ID, 2)
        self.assertEqual(vocab.UNK_ID, 3)
        self.assertEqual(v.id_to_char[:4], ["<pad>", "<bos>", "<eos>", "<unk>"])
        self.assertEqual(v.vocab_size, 4 + len(chars))

        with tempfile.TemporaryDirectory() as td:
            v_path = Path(td) / "vocab.json"
            v.save(v_path)
            v2 = vocab.CharVocab.load(v_path)
            self.assertEqual(v2.vocab_size, v.vocab_size)
            self.assertEqual(v2.vocab_sha256, v.vocab_sha256)
            ids = v2.encode("今天天气不错")
            self.assertEqual(len(ids), 6)
            self.assertNotIn(vocab.UNK_ID, ids)
            self.assertEqual(v2.decode(ids), "今天天气不错")

            nb = Path(td) / "nbest.jsonl"
            nb.write_text(
                json.dumps(
                    {
                        "case_id": "X1",
                        "expected": "今天天气不错",
                        "candidates": [{"text": "感谢b站", "rank": 1, "score": -1.0}],
                    },
                    ensure_ascii=False,
                )
                + "\n",
                encoding="utf-8",
            )
            stats = vocab.check_nbest_unk(v, [nb])
            self.assertEqual(stats["cjk_unk"], 0)
            self.assertEqual(stats["non_cjk_unk"], 1)

    def test_from_system_dict_save_load_and_blind_coverage(self) -> None:
        repo_root = Path(__file__).resolve().parents[2]
        db_path = repo_root / "resources" / "system_dict.db"
        blind_path = repo_root / "engine" / "tests" / "sentence-blind-500.tsv"
        if not db_path.exists() or not blind_path.exists():
            self.skipTest("standalone train_kit environment")

        v = vocab.CharVocab.from_dict_db(db_path)
        self.assertEqual(v.vocab_size, 7396)
        blind_texts = decontaminate.extract_blind_texts(blind_path)
        self.assertEqual(len(blind_texts), 500)
        total_unk = 0
        for txt in blind_texts:
            _, unk = v.encode_with_unk_count(txt)
            total_unk += unk
        self.assertEqual(total_unk, 0)


class TestPrepareCorpus(unittest.TestCase):
    def test_decontam_unk_filter_split_and_memmap_roundtrip(self) -> None:
        import json

        chars = [chr(0x4E00 + i) for i in range(60)]
        v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + chars)

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            blind_tsv = root / "blind.tsv"
            black_6g = "".join(chars[0:8])
            short_blk = "".join(chars[10:13])
            blind_tsv.write_text(
                f"B1\tdaily\tpinyin\t{black_6g}\nB2\tdaily\tpinyin\t{short_blk}\n",
                encoding="utf-8",
            )

            corpus_file = root / "corpus.txt"
            clean_a = "".join(chars[20:26])
            clean_b = "".join(chars[26:32])
            clean_c = "".join(chars[32:40])
            # 含高 <unk> 占比的汉字行（超出词表的字符 \u9fa0）
            high_unk = chars[20] + "\u9fa0\u9fa1\u9fa2\u9fa3\u9fa4"
            raw_lines = [
                f"{black_6g}，{clean_a}\n",        # 命中 6-gram 黑名单，应整行剔除
                f"{short_blk}！{clean_b}\n",       # 命中短精确黑名单，应整行剔除
                f"{high_unk}\n",                   # unk 占比 5/6 > 0.10，应过滤
            ]
            # 构造较多干净两段行以便 train/val 均有数据且跨段同属同切分
            for k in range(80):
                s1 = "".join(chars[20 + (k % 10) : 26 + (k % 10)])
                s2 = "".join(chars[30 + (k % 10) : 36 + (k % 10)])
                raw_lines.append(f"{s1}，{s2}！{clean_c}\n")
            corpus_file.write_text("".join(raw_lines), encoding="utf-8")

            out_dir = root / "bin"
            manifest = prepare_corpus.prepare_corpus(
                vocab=v,
                corpus_inputs=[corpus_file],
                out_dir=out_dir,
                blacklist_sources=[blind_tsv],
                val_ratio=0.20,
                max_unk_ratio=0.10,
                min_span_len=2,
            )
            dec_info = manifest["decontamination"]
            self.assertEqual(dec_info["lines_scanned"], 83)
            self.assertEqual(dec_info["lines_removed_ngram"], 1)
            self.assertEqual(dec_info["lines_removed_exact"], 1)
            self.assertGreaterEqual(manifest["filtering"]["spans_skipped_unk"], 1)
            self.assertGreater(manifest["train_spans"], 0)
            self.assertGreater(manifest["val_spans"], 0)

            tr = train.MemmapSpanCorpus(out_dir, "train")
            va = train.MemmapSpanCorpus(out_dir, "val")
            try:
                tr_lids = set(int(x) for x in tr.line_ids)
                va_lids = set(int(x) for x in va.line_ids)
                self.assertEqual(tr_lids & va_lids, set())

                # 校验没有任何黑名单片段进入 memmap，并抽查第一条可读回完整汉字
                first_ids = tr.tokens[int(tr.offsets[0]) : int(tr.offsets[1])].tolist()
                first_txt = v.decode(first_ids)
                self.assertEqual(len(first_txt), len(first_ids))
                self.assertNotIn(black_6g[:6], first_txt)
            finally:
                tr.close()
                va.close()

    def test_clean_wiki_and_same_line_stitching(self) -> None:
        import numpy as np

        chars = [chr(0x4E00 + i) for i in range(60)]
        v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + chars)

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            corpus_file = root / "wiki_like.txt"
            seg_a1 = "".join(chars[0:6])
            seg_a2 = "".join(chars[6:12])
            seg_b1 = "".join(chars[20:26])
            lines = [
                f"{seg_a1}，此处插入非格式化文本\n",
                f"已删除{seg_b1}\n",
            ]
            # 同行两个短句 + 独立不同行
            for k in range(30):
                lines.append(f"{seg_a1}，{seg_a2}\n")
                lines.append(f"{seg_b1}\n")
            corpus_file.write_text("".join(lines), encoding="utf-8")

            out_dir = root / "clean_bin"
            manifest = prepare_corpus.prepare_corpus(
                vocab=v,
                corpus_inputs=[corpus_file],
                out_dir=out_dir,
                val_ratio=0.10,
                min_span_len=6,
                use_decontam=False,
                clean_wiki=True,
            )
            self.assertEqual(manifest["filtering"]["lines_skipped_wiki_junk"], 2)

            tr = train.MemmapSpanCorpus(out_dir, "train")
            try:
                rng = np.random.default_rng(0)
                x, _, _ = tr.sample_batch(rng, batch_size=64, seq_len=32, single_prob=0.0)
                for row in x.tolist():
                    decoded = v.decode(row)
                    # seg_a1 与 seg_b1 位于不同行，绝不能在同一行内同时出现
                    self.assertFalse((seg_a1 in decoded) and (seg_b1 in decoded), msg=f"Cross-line stitch: {decoded}")
            finally:
                tr.close()


class TestModelsAndTrie(unittest.TestCase):
    def test_trie_matches_naive_within_1e5(self) -> None:
        import torch

        chars = [chr(0x5000 + i) for i in range(60)]
        v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + chars)
        # 包含共享前缀、不同长度、单字以及重复候选的 12 条模拟句
        candidates = [
            "".join(chars[0:6]),
            "".join(chars[0:5] + [chars[10]]),
            "".join(chars[0:4] + [chars[11], chars[12]]),
            "".join(chars[0:3] + [chars[13], chars[14], chars[15], chars[16]]),
            "".join(chars[0:2] + [chars[17]]),
            "".join([chars[20], chars[21], chars[22]]),
            "".join([chars[20], chars[21], chars[23], chars[24]]),
            "".join([chars[25]]),
            "".join(chars[0:6]),
            "".join(chars[30:38]),
            "".join([chars[30], chars[31], chars[39]]),
            "".join(chars[40:44]),
        ]
        ctx = "".join(chars[45:49])

        torch.manual_seed(123)
        test_configs = [
            {"arch": "gru", "vocab_size": v.vocab_size, "d_model": 16, "num_layers": 1, "dropout": 0.1},
            {"arch": "gru", "vocab_size": v.vocab_size, "d_model": 16, "num_layers": 2, "dropout": 0.1},
            {
                "arch": "transformer",
                "vocab_size": v.vocab_size,
                "d_model": 16,
                "num_layers": 2,
                "n_heads": 4,
                "max_len": 32,
                "dropout": 0.1,
            },
        ]
        for cfg in test_configs:
            m = models.build_model(cfg)
            m.eval()
            for prefix in ("", ctx):
                s_naive = rerank_eval.score_candidates_naive(m, v, candidates, context_prefix=prefix)
                s_trie, m_nodes = rerank_eval.score_candidates_trie_with_stats(m, v, candidates, context_prefix=prefix)
                self.assertGreater(m_nodes, 0)
                self.assertEqual(len(s_naive), len(s_trie))
                max_diff = max(abs(a - b) for a, b in zip(s_naive, s_trie))
                self.assertLess(max_diff, 1e-5, msg=f"cfg={cfg}, prefix={prefix!r}, max_diff={max_diff}")

    def test_active_ce_loss_matches_full_projection_within_1e6(self) -> None:
        import torch
        import torch.nn.functional as F

        torch.manual_seed(99)
        v_size = 64
        x = torch.tensor(
            [
                [1, 5, 6, 7, 2, 0, 0, 0, 0, 0],
                [1, 8, 9, 2, 0, 0, 0, 0, 0, 0],
                [1, 10, 11, 12, 13, 14, 15, 2, 0, 0],
            ],
            dtype=torch.long,
        )
        y = torch.tensor(
            [
                [5, 6, 7, 2, 0, 0, 0, 0, 0, 0],
                [8, 9, 2, 0, 0, 0, 0, 0, 0, 0],
                [10, 11, 12, 13, 14, 15, 2, 0, 0, 0],
            ],
            dtype=torch.long,
        )
        for cfg in (
            {"arch": "gru", "vocab_size": v_size, "d_model": 16, "num_layers": 2, "dropout": 0.0},
            {"arch": "transformer", "vocab_size": v_size, "d_model": 16, "num_layers": 2, "n_heads": 4, "max_len": 32, "dropout": 0.0},
        ):
            m = models.build_model(cfg)
            m.eval()
            out = m(x)
            logits = out[0] if isinstance(out, tuple) else out
            full_mean = F.cross_entropy(logits.view(-1, v_size), y.view(-1), ignore_index=vocab.PAD_ID, reduction="mean")
            full_sum = F.cross_entropy(logits.view(-1, v_size), y.view(-1), ignore_index=vocab.PAD_ID, reduction="sum")
            act_mean, n_act = train.compute_active_ce_loss(m, x, y, reduction="mean")
            act_sum, _ = train.compute_active_ce_loss(m, x, y, reduction="sum")
            self.assertEqual(n_act, int((y != vocab.PAD_ID).sum().item()))
            self.assertLess(abs(float(full_mean.item()) - float(act_mean.item())), 1e-6)
            self.assertLess(abs(float(full_sum.item()) - float(act_sum.item())), 1e-6)


class TestRerankEvalAndTrainSmoke(unittest.TestCase):
    def test_train_smoke_rerank_5fold_oof_and_t0_recovery(self) -> None:
        import argparse
        import json
        import torch

        chars = [chr(0x6000 + i) for i in range(60)]
        v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + chars)

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            data_dir = root / "data"
            out_dir = root / "run"
            corpus_file = root / "tiny.txt"
            vocab_path = root / "vocab.json"
            v.save(vocab_path)

            # 偏好模式：good_sent 多次高频出现，每行带不同前缀变体以确保 val_ratio 能切出非空验证集
            good_sent = "".join(chars[0:5])
            bad_sent = "".join(chars[10:15])
            lines = [
                f"{good_sent}，{chars[20 + (i % 25)]}{chars[21 + (i % 25)]}{good_sent}\n"
                for i in range(120)
            ]
            lines.extend(f"{bad_sent}，{chars[20 + (i % 15)]}{chars[22 + (i % 15)]}\n" for i in range(25))
            corpus_file.write_text("".join(lines), encoding="utf-8")

            prepare_corpus.prepare_corpus(
                vocab=v,
                corpus_inputs=[corpus_file],
                out_dir=data_dir,
                val_ratio=0.10,
                use_decontam=False,
            )

            # 构造 10 条模拟 nbest 用例 + T0 子集（6 条，B2=2, T0=6 -> headroom=4）
            nbest_path = root / "nbest.jsonl"
            perm_map: dict[str, dict[str, object]] = {}
            with nbest_path.open("w", encoding="utf-8") as nf:
                for i in range(10):
                    cid = f"T{i+1:03d}"
                    cands = (
                        [
                            {"rank": 1, "text": good_sent, "score": -10.0},
                            {"rank": 2, "text": bad_sent, "score": -11.0},
                        ]
                        if i < 4
                        else [
                            {"rank": 1, "text": bad_sent, "score": -10.0},
                            {"rank": 2, "text": good_sent, "score": -10.2},
                        ]
                    )
                    nf.write(
                        json.dumps(
                            {
                                "case_id": cid,
                                "category": "daily_chat",
                                "pinyin": "ceshi",
                                "expected": good_sent,
                                "candidates": cands,
                            },
                            ensure_ascii=False,
                        )
                        + "\n"
                    )
                    if i < 6:
                        perm_map[cid] = {"expected": good_sent}
            perm_path = root / "perm_map.json"
            perm_path.write_text(json.dumps(perm_map, ensure_ascii=False), encoding="utf-8")
            t0_rep_path = root / "t0_rep.json"
            t0_rep_path.write_text(json.dumps({"overall": {"t0_top1": 6}}), encoding="utf-8")

            ns = argparse.Namespace(
                data_dir=data_dir,
                vocab=vocab_path,
                out_dir=out_dir,
                arch="gru",
                d_model=16,
                num_layers=1,
                n_heads=4,
                dropout=0.05,
                seq_len=16,
                batch_size=8,
                tokens=600,
                lr=5e-3,
                single_prob=0.5,
                eval_every_tokens=300,
                max_val_spans=64,
                eval_nbest=[nbest_path],
                top_n=16,
                t0_perm_map=perm_path,
                t0_report=t0_rep_path,
                log_every_steps=100,
                seed=7,
                threads=1,
            )
            summary = train.run_training(ns)
            self.assertGreaterEqual(summary["tokens_seen"], 600)
            self.assertGreaterEqual(summary["steps"], 5)
            self.assertTrue((out_dir / "best.pt").exists())
            self.assertTrue((out_dir / "last.pt").exists())
            self.assertTrue((out_dir / "history.jsonl").exists())

            ckpt = torch.load(out_dir / "best.pt", map_location="cpu", weights_only=False)
            for req_key in (
                "git_commit",
                "seed",
                "config",
                "vocab_sha256",
                "corpus_manifest_sha256",
                "tokens_seen",
                "step",
                "val_ppl",
                "eval_metrics",
                "model_state_dict",
            ):
                self.assertIn(req_key, ckpt)

            ev = summary["final_eval"]["eval"]["run" if "run" in summary["final_eval"]["eval"] else nbest_path.parent.name]
            self.assertEqual(ev["oof"]["n"], 10)
            self.assertEqual(len(ev["fold_weights"]), 5)
            self.assertIsNotNone(ev["t0_subset"])
            self.assertEqual(ev["t0_subset"]["n"], 6)
            self.assertAlmostEqual(ev["t0_subset"]["best_w"]["t0_top1_pct"], 100.0)
            # 额外直接调用 rerank_eval 验证模型加载与 T0 回收率公式
            m = models.build_model(ckpt["config"])
            m.load_state_dict(ckpt["model_state_dict"])
            res2 = rerank_eval.evaluate_rerank(
                model=m,
                vocab=v,
                nbest_path=nbest_path,
                top_n=16,
                t0_perm_map_path=perm_path,
                t0_hits_override=6,
            )
            sub = res2["t0_subset"]["best_w"]
            # B2_150=2/6, T0=6/6 -> expected recovery = (hits - 2) / 4 * 100
            expected_rec = (sub["nn_hits"] - sub["base_hits"]) * 100.0 / (6 - sub["base_hits"])
            self.assertAlmostEqual(sub["t0_gap_recovery_pct"], expected_rec, places=6)


class TestCleanCorpus(unittest.TestCase):
    def test_bloom_lccc_c4_wiki_clean_and_no_abs_paths(self) -> None:
        import gzip
        import json

        bloom = clean_corpus.BloomDedup(num_bytes=8192, num_hashes=4)
        self.assertFalse(bloom.check_and_add("今天天气真不错"))
        self.assertTrue(bloom.check_and_add("今天天气真不错"))

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            blind = root / "blind.tsv"
            blind.write_text("B1\tdaily\tp\t今天下午去超市买水果\n", encoding="utf-8")

            lccc_gz = root / "lccc_large.jsonl.gz"
            with gzip.open(lccc_gz, "wt", encoding="utf-8") as f:
                f.write(json.dumps(["你好 呀", "今天 天气 真好 啊"], ensure_ascii=False) + "\n")
                f.write(json.dumps(["你好 呀", "今天 天气 真好 啊"], ensure_ascii=False) + "\n")  # 重复
                f.write(json.dumps(["联系 我 13800138000", "好的"], ensure_ascii=False) + "\n")  # PII + 短
                f.write(json.dumps(["我 今天下午去超市买水果 了"], ensure_ascii=False) + "\n")  # 6-gram 污染

            c4_gz = root / "c4-zh.tfrecord-00000-of-01024.json.gz"
            good_text = (
                "新闻快讯今天上午发布\n"
                "新闻快讯今天上午发布\n"
                "这是一个非常正常而且完整的新闻正文段落，用来测试中文网页语料的清洗效果。\n"
                "我们在工作日通常按计划完成各项开发与测试任务，保证系统稳定上线运行。\n"
                "当前位置：首页 > 新闻中心 > 正文\n"
            )
            spam_text = (
                "北京赛车PK10开奖结果走势图\n"
                "欢迎来到澳门威尼斯人娱乐城官网注册送彩金，这是一个非常正常长度的句子用来骗过汉字占比检测。\n"
                "我们在工作的时候也要注意不要进入这种低质量的赌博站群页面，大家一起防范风险。\n"
            )
            with gzip.open(c4_gz, "wt", encoding="utf-8") as f:
                f.write(json.dumps({"url": "https://example.com/a.html", "text": good_text}, ensure_ascii=False) + "\n")
                f.write(json.dumps({"url": "https://bad.bet/1.html", "text": spam_text}, ensure_ascii=False) + "\n")
                f.write(json.dumps({"url": "https://seo.com/2.html", "text": spam_text}, ensure_ascii=False) + "\n")

            wiki_txt = root / "wiki_src.txt"
            wiki_txt.write_text(
                "2020 年 5 月 1 日\n"
                "此处插入非格式化文本，今天天气非常不错\n"
                "这是一条正常的现代汉语百科句子，包含足够多的有效汉字。\n"
                "繁體中文測試這是一個包含大量繁體字的無效句子應該被過濾掉。\n",
                encoding="utf-8",
            )

            out_dir = root / "cleaned"
            manifest = clean_corpus.run_clean(
                out_dir=out_dir,
                lccc_path=lccc_gz,
                c4_inputs=[c4_gz],
                wiki_inputs=[wiki_txt],
                blacklist_sources=[blind],
                use_decontam=True,
                bloom_bytes=8192,
            )

            manifest_txt = (out_dir / "clean_manifest.json").read_text(encoding="utf-8")
            self.assertNotIn(str(root), manifest_txt)

            lccc_lines = (out_dir / "lccc.txt").read_text(encoding="utf-8").splitlines()
            self.assertEqual(lccc_lines, ["你好呀。今天天气真好啊"])

            c4_lines = (out_dir / "c4.txt").read_text(encoding="utf-8").splitlines()
            # 丢弃首行 <title> 及其复读标题，并强制含句末标点，最终保留 2 条干净正文行
            self.assertEqual(len(c4_lines), 2)
            self.assertEqual(c4_lines[0], "这是一个非常正常而且完整的新闻正文段落，用来测试中文网页语料的清洗效果。")
            self.assertTrue(all("澳门" not in ln and "当前位置" not in ln for ln in c4_lines))

            wiki_lines = (out_dir / "wiki.txt").read_text(encoding="utf-8").splitlines()
            self.assertEqual(wiki_lines, ["这是一条正常的现代汉语百科句子，包含足够多的有效汉字。"])
            self.assertEqual(manifest["domains"][0]["stats"]["lines_removed_6gram"], 1)


class TestBuildNgramSpill(unittest.TestCase):
    def test_spill_merge_matches_in_memory_byte_for_byte(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            db_path = root / "dict.db"
            con = sqlite3.connect(str(db_path))
            con.execute("CREATE TABLE system_dict (word TEXT, frequency INT)")
            words = [("的", 5000), ("了", 4000), ("今天", 3000), ("天气", 2500), ("不错", 2000), ("我们", 1500)]
            extra = [chr(0x5200 + i) for i in range(40)]
            for w in extra:
                words.append((w, 20))
            con.executemany("INSERT INTO system_dict VALUES (?, ?)", words)
            con.commit()
            con.close()

            corpus_path = root / "corpus.txt"
            lines = ["今天天气不错。我们今天很好。\n" * 15]
            for i in range(25):
                lines.append(f"今天{extra[i]}，我们{extra[i+1]}。\n" * 3)
            corpus_path.write_text("".join(lines), encoding="utf-8")

            out_mem = root / "mem"
            out_spill = root / "spill"
            t_mem = build_ngram.build_ngram_artifacts(
                dict_db=db_path,
                corpus_inputs=[corpus_path],
                out_dir=out_mem,
                min_bigram=2,
                use_decontam=False,
                spill_buffer_size=0,
            )
            t_spill = build_ngram.build_ngram_artifacts(
                dict_db=db_path,
                corpus_inputs=[corpus_path],
                out_dir=out_spill,
                min_bigram=2,
                use_decontam=False,
                spill_buffer_size=16,
            )

            self.assertEqual((out_mem / "seg_a.bin").read_bytes(), (out_spill / "seg_a.bin").read_bytes())
            self.assertEqual((out_mem / "seg_b.bin").read_bytes(), (out_spill / "seg_b.bin").read_bytes())
            self.assertEqual(t_mem["uni_tab"], t_spill["uni_tab"])
            self.assertEqual(t_mem["bg_tab"], t_spill["bg_tab"])
            self.assertEqual(t_mem["bo_tab"], t_spill["bo_tab"])
            self.assertEqual(t_mem["stats"], t_spill["stats"])
            self.assertFalse((out_spill / "_spill_tmp").exists())


class TestMultiDomainAndGpuTrain(unittest.TestCase):
    def test_multidomain_prefetch_determinism_resume_and_pack_kit(self) -> None:
        import argparse
        import json
        import numpy as np
        import torch

        chars = [chr(0x6200 + i) for i in range(50)]
        v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + chars)

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            vocab_path = root / "vocab.json"
            v.save(vocab_path)

            dom_a = root / "dom_a"
            dom_b = root / "dom_b"
            txt_a = root / "a.txt"
            txt_b = root / "b.txt"
            s_a = "".join(chars[0:6])
            s_b = "".join(chars[20:26])
            txt_a.write_text(
                "".join(f"{s_a}，{chars[10 + (i % 10)]}{chars[11 + (i % 10)]}\n" for i in range(80)),
                encoding="utf-8",
            )
            txt_b.write_text(
                "".join(f"{s_b}，{chars[30 + (i % 10)]}{chars[31 + (i % 10)]}\n" for i in range(80)),
                encoding="utf-8",
            )
            prepare_corpus.prepare_corpus(v, [txt_a], dom_a, val_ratio=0.15, use_decontam=False)
            prepare_corpus.prepare_corpus(v, [txt_b], dom_b, val_ratio=0.15, use_decontam=False)

            # 1. 验证 prefetch=2 与 prefetch=0 生成完全一致的 batch 序列
            ca0 = train.MemmapSpanCorpus(dom_a, "train")
            cb0 = train.MemmapSpanCorpus(dom_b, "train")
            ca1 = train.MemmapSpanCorpus(dom_a, "train")
            cb1 = train.MemmapSpanCorpus(dom_b, "train")
            try:
                m0 = train.MultiDomainSpanCorpus({"a": ca0, "b": cb0}, {"a": 0.7, "b": 0.3})
                m1 = train.MultiDomainSpanCorpus({"a": ca1, "b": cb1}, {"a": 0.7, "b": 0.3})
                p0 = train._DeterministicBatchPrefetcher(m0, np.random.default_rng(123), 8, 16, 0.5, 0, False)
                p1 = train._DeterministicBatchPrefetcher(m1, np.random.default_rng(123), 8, 16, 0.5, 2, False)
                try:
                    for _ in range(5):
                        x0, y0, n0 = p0.next_batch()
                        x1, y1, n1 = p1.next_batch()
                        self.assertEqual(n0, n1)
                        self.assertTrue(torch.equal(x0, x1))
                        self.assertTrue(torch.equal(y0, y1))
                finally:
                    p0.close()
                    p1.close()
            finally:
                ca0.close()
                cb0.close()
                ca1.close()
                cb1.close()

            # 2. 验证多域训练 + grad_accum + resume 断点续训
            nbest_path = root / "nbest.jsonl"
            nbest_path.write_text(
                json.dumps(
                    {
                        "case_id": "M1",
                        "category": "daily_chat",
                        "pinyin": "ceshi",
                        "expected": s_a,
                        "candidates": [
                            {"rank": 1, "text": s_b, "score": -10.0},
                            {"rank": 2, "text": s_a, "score": -10.2},
                        ],
                    },
                    ensure_ascii=False,
                )
                + "\n",
                encoding="utf-8",
            )
            out_run = root / "run"
            ns1 = argparse.Namespace(
                data_dir=None,
                domain_dirs=[f"a={dom_a}", f"b={dom_b}"],
                domain_weights="a=0.7,b=0.3",
                vocab=vocab_path,
                out_dir=out_run,
                arch="tf",
                d_model=16,
                num_layers=1,
                n_heads=4,
                dropout=0.05,
                seq_len=16,
                batch_size=4,
                grad_accum=2,
                tokens=300,
                lr=3e-3,
                warmup_frac=0.05,
                weight_decay=0.01,
                min_lr_ratio=0.1,
                single_prob=0.5,
                eval_every_tokens=200,
                max_val_spans=32,
                eval_nbest=[nbest_path],
                top_n=16,
                t0_perm_map=None,
                t0_report=None,
                log_every_steps=10,
                seed=9,
                threads=1,
                device="cpu",
                amp="none",
                compile=False,
                prefetch=2,
                resume=None,
            )
            sum1 = train.run_training(ns1)
            self.assertIn("a", sum1["final_eval"]["val_ppl_by_domain"])
            self.assertIn("b", sum1["final_eval"]["val_ppl_by_domain"])
            steps_before = sum1["steps"]

            # 续训到 500 tokens
            ns1.tokens = 500
            ns1.resume = out_run / "last.pt"
            sum2 = train.run_training(ns1)
            self.assertGreater(sum2["steps"], steps_before)
            self.assertGreaterEqual(sum2["tokens_seen"], 500)

            # 3. 验证 pack_train_kit 打包与完整性校验
            kit_dir = root / "kit"
            pack_train_kit.pack_kit(
                out_dir=kit_dir,
                vocab_path=vocab_path,
                domain_dirs={"a": dom_a, "b": dom_b},
                nbest_files={"pool": nbest_path},
            )
            ver = pack_train_kit.verify_kit(kit_dir)
            self.assertTrue(ver["ok"])
            self.assertGreater(ver["checked_files"], 10)


class TestPinyinAlignAndEvalSets(unittest.TestCase):
    def _make_mini_aligner(self) -> pinyin_align.DictPinyinAligner:
        readings = {
            "今": [(("jin",), 3000)],
            "天": [(("tian",), 4000)],
            "今天": [(("jin", "tian"), 4500)],
            "晚": [(("wan",), 2500)],
            "上": [(("shang",), 4000)],
            "晚上": [(("wan", "shang"), 4200)],
            "一": [(("yi",), 4800)],
            "起": [(("qi",), 3200)],
            "一起": [(("yi", "qi"), 4100)],
            "吃": [(("chi",), 3500)],
            "饭": [(("fan",), 3100)],
            "吃饭": [(("chi", "fan"), 4000)],
            "去": [(("qu",), 4200)],
            "银": [(("yin",), 2400)],
            "行": [(("xing",), 3600), (("hang",), 2300)],
            "银行": [(("yin", "hang"), 3900)],
            "旅": [(("lv",), 2000)],
            "游": [(("you",), 2500)],
            "旅游": [(("lv", "you"), 3500)],
            "跑": [(("pao",), 2800)],
            "得": [(("de",), 4300), (("dei",), 3000)],
            "快": [(("kuai",), 3400)],
            "我": [(("wo",), 4600)],
            "们": [(("men",), 4500)],
            "我们": [(("wo", "men"), 4600)],
            "明": [(("ming",), 3200)],
            "明天": [(("ming", "tian"), 4300)],
            "开": [(("kai",), 3600)],
            "会": [(("hui",), 4100)],
            "开会": [(("kai", "hui"), 3800)],
            "下": [(("xia",), 4100)],
            "午": [(("wu",), 2900)],
            "下午": [(("xia", "wu"), 4000)],
            "去": [(("qu",), 4200)],
            "公": [(("gong",), 3300)],
            "司": [(("si",), 3000)],
            "公司": [(("gong", "si"), 4200)],
            "打": [(("da",), 3500)],
            "算": [(("suan",), 3000)],
            "打算": [(("da", "suan"), 3700)],
            "看": [(("kan",), 3800)],
            "书": [(("shu",), 3300)],
            "看书": [(("kan", "shu"), 3500)],
            "喝": [(("he",), 3200)],
            "水": [(("shui",), 3600)],
            "喝水": [(("he", "shui"), 3500)],
            "休": [(("xiu",), 2600)],
            "息": [(("xi",), 2700)],
            "休息": [(("xiu", "xi"), 3900)],
            "学": [(("xue",), 3500)],
            "习": [(("xi",), 3100)],
            "学习": [(("xue", "xi"), 4100)],
            "办": [(("ban",), 2900)],
            "办": [(("ban",), 2900)],
            "事": [(("shi",), 3700)],
            "办事": [(("ban", "shi"), 3400)],
        }
        vocab_chars = frozenset(ch for w in readings for ch in w)
        return pinyin_align.DictPinyinAligner(readings, vocab_chars=vocab_chars)

    def test_pinyin_align_dp_polyphone_and_abbrev(self) -> None:
        aligner = self._make_mini_aligner()

        # 多字词「银行」「旅游」应由词库准确消歧并统一使用 v
        r1 = aligner.align("今天去银行旅游", use_pypinyin=False)
        self.assertTrue(r1.ok)
        self.assertEqual(r1.pinyin, "jintianquyinhanglvyou")
        self.assertEqual(r1.risk_level, "low")

        # 未被多字词覆盖的真多音单字「行」必须标为 high 风险
        r2 = aligner.align("今天行", use_pypinyin=False)
        self.assertTrue(r2.ok)
        self.assertEqual(r2.risk_level, "high")

        # homophone_de 助词覆盖模式下「得」记为 de 且标为 med 待人工确认
        r3 = aligner.align("跑得快", use_pypinyin=False, allow_particle_de_override=True)
        self.assertTrue(r3.ok)
        self.assertEqual(r3.pinyin, "paodekuai")
        self.assertEqual(r3.risk_level, "med")

        # 词表外字应直接拒收
        r4 = aligner.align("今天去𪚥", use_pypinyin=False)
        self.assertFalse(r4.ok)

        # 混拼与纯声母派生
        r5 = aligner.align("今天晚上一起吃饭", use_pypinyin=False)
        self.assertEqual(aligner.derive_abbrev(r5, "mixed"), "jtwanshangyiqichifan")
        self.assertEqual(aligner.derive_abbrev(r5, "pure_initial"), "jtwsyqcf")

    def test_build_eval_sets_reverse_decontam_review_and_finalize(self) -> None:
        import csv
        import json

        aligner = self._make_mini_aligner()
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            # 构造一批词库可覆盖的纯汉字句子
            pool = root / "pool.jsonl"
            sents_chat = [
                "今天晚上一起吃饭",
                "明天下午一起吃饭",
                "我们今天一起看书",
                "我们明天一起喝水",
                "今天下午去公司看书",
                "明天晚上去银行办事",
                "我们晚上打算去休息",
                "今天打算去公司学习",
                "明天打算去银行旅游",
                "晚上吃饭后一起喝水",
            ]
            sents_abbr = [
                "今天晚上看书",
                "明天下午休息",
                "我们一起学习",
                "明天去公司办事",
                "今天去银行喝水",
                "下午去公司开会",
                "晚上打算去旅游",
                "我们下午去开会",
            ]
            with pool.open("w", encoding="utf-8") as f:
                for s in sents_chat:
                    f.write(json.dumps({"text": s, "category": "daily_chat", "source": "mock"}, ensure_ascii=False) + "\n")
                for s in sents_abbr:
                    f.write(json.dumps({"text": s, "category": "abbrev_mixed", "source": "mock"}, ensure_ascii=False) + "\n")

            # 训练语料命中其中一条 6-gram，历史评测命中另一条 6-gram
            train_txt = root / "train.txt"
            train_txt.write_text("前缀今天晚上一起吃饭后缀\n", encoding="utf-8")
            hist_tsv = root / "hist.tsv"
            hist_tsv.write_text("H001\tdaily_chat\tmingtianxiawuyiqichifan\t明天下午一起吃饭\n", encoding="utf-8")

            out_dir = root / "out"
            quotas = {k: 0 for k in build_eval_sets.DEFAULT_QUOTAS}
            quotas["daily_chat"] = 2
            quotas["abbrev_mixed"] = 2

            manifest = build_eval_sets.build_candidate_splits(
                pool_paths=[pool],
                out_dir=out_dir,
                aligner=aligner,
                train_corpus_files=[train_txt],
                existing_eval_tsvs=[hist_tsv],
                exam_tsv=None,
                quotas=quotas,
                blind_buffer_ratio=1.5,
                batch_size=10,
                seed=7,
            )
            self.assertEqual(manifest["dev"]["count"], 4)
            self.assertEqual(manifest["reverse_decontam"]["removed_candidates"], 1)
            # 确认 abbrev_mixed 在 dev 与 blind 两侧均同时包含混拼与纯声母
            self.assertEqual(manifest["dev"]["by_sub_bucket"].get("abbrev:mixed"), 1)
            self.assertEqual(manifest["dev"]["by_sub_bucket"].get("abbrev:pure_initial"), 1)
            self.assertGreaterEqual(manifest["blind_review_pool"]["by_sub_bucket"].get("abbrev:mixed", 0), 1)
            self.assertGreaterEqual(manifest["blind_review_pool"]["by_sub_bucket"].get("abbrev:pure_initial", 0), 1)

            dev_tsv = out_dir / manifest["dev"]["file"]
            dev_text = dev_tsv.read_text(encoding="utf-8")
            self.assertNotIn("今天晚上一起吃饭", dev_text)
            self.assertNotIn("明天下午一起吃饭", dev_text)

            review_csv = out_dir / "review" / "blind_review_all.csv"
            self.assertTrue(review_csv.is_file())
            self.assertTrue((out_dir / "review" / "blind_reviewer.html").is_file())

            # 模拟人工审核：首条标 DROP，其余标 PASS，其中一条改为 EDIT 验证拼音覆盖
            with review_csv.open("r", encoding="utf-8-sig", newline="") as rf:
                rows = list(csv.DictReader(rf))
            self.assertGreaterEqual(len(rows), 5)
            edited_one = False
            for idx, r in enumerate(rows):
                if idx == 0:
                    r["review_status"] = "DROP"
                elif not edited_one and r["category"] == "daily_chat":
                    r["review_status"] = "EDIT"
                    r["edited_pinyin"] = r["pinyin"]
                    r["review_note"] = "人工复核确认"
                    edited_one = True
                else:
                    r["review_status"] = "PASS"
            reviewed_csv = out_dir / "review" / "blind_reviewed.csv"
            with reviewed_csv.open("w", encoding="utf-8-sig", newline="") as f:
                w = csv.DictWriter(f, fieldnames=build_eval_sets.REVIEW_CSV_FIELDS)
                w.writeheader()
                w.writerows(rows)

            fin_dir = root / "final"
            fin_manifest = build_eval_sets.finalize_reviewed_blind(
                reviewed_csvs=[reviewed_csv],
                dev_tsv=dev_tsv,
                out_dir=fin_dir,
                existing_eval_tsvs=[hist_tsv],
                exam_tsv=None,
                train_corpus_files=[train_txt],
                quotas=quotas,
                require_full_quota=True,
            )
            self.assertEqual(fin_manifest["final_count"], 4)
            blind_tsv = fin_dir / fin_manifest["blind_tsv"]
            self.assertTrue(blind_tsv.is_file())

            # 复检 dev 与 blind 之间零 6-gram 重合
            dec_dev = decontaminate.Decontaminator.from_eval_files(eval_tsvs=[dev_tsv, hist_tsv])
            for txt in decontaminate.extract_blind_texts(blind_tsv):
                self.assertIsNone(dec_dev.is_contaminated(txt))

    def test_finalize_drops_edited_sentence_colliding_with_train_corpus(self) -> None:
        import csv

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            dev_tsv = root / "dev.tsv"
            dev_tsv.write_text(
                "# comment\nD0001\tdaily_chat\tmingtianzaoshangchumenyoudianleng\t明天早上出门有点冷\n",
                encoding="utf-8",
            )
            train_txt = root / "train.txt"
            train_txt.write_text("前缀今天晚上一起吃饭后缀\n", encoding="utf-8")

            reviewed = root / "reviewed.csv"
            with reviewed.open("w", encoding="utf-8-sig", newline="") as f:
                w = csv.DictWriter(f, fieldnames=build_eval_sets.REVIEW_CSV_FIELDS)
                w.writeheader()
                row = {k: "" for k in build_eval_sets.REVIEW_CSV_FIELDS}
                row.update(
                    {
                        "case_id": "B2K0001",
                        "batch": "batch_01",
                        "category": "daily_chat",
                        "abbrev_kind": "full",
                        "risk_level": "low",
                        "expected": "今天晚上一起吃饭",
                        "pinyin": "jintianwanshangyiqichifan",
                        "review_status": "EDIT",
                        "edited_expected": "今天晚上一起吃饭",
                        "edited_pinyin": "jintianwanshangyiqichifan",
                    }
                )
                w.writerow(row)

            quotas = {k: 0 for k in build_eval_sets.DEFAULT_QUOTAS}
            quotas["daily_chat"] = 1
            fin = build_eval_sets.finalize_reviewed_blind(
                reviewed_csvs=[reviewed],
                dev_tsv=dev_tsv,
                out_dir=root / "final",
                train_corpus_files=[train_txt],
                quotas=quotas,
                require_full_quota=False,
            )
            # EDIT 后的句子与训练语料共享 6-gram，必须被二次反向去污染剔除
            self.assertEqual(fin["reverse_decontam"]["removed_candidates"], 1)
            self.assertEqual(fin["final_count"], 0)
            self.assertEqual(fin["shortfalls"]["daily_chat"]["approved"], 0)
            self.assertEqual(fin["train_corpus_used"], ["train.txt"])

    def test_mine_c4_shards_filters_and_subbuckets(self) -> None:
        import gzip
        import json

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            shard = root / "c4-zh.tfrecord-00020-of-01024.json.gz"
            prose_pad = "这是一段正常的现代汉语正文内容，里面包含很多常见汉字，用于确保文档通过散文质量和高频字比例检查。" * 3
            docs = [
                {
                    "url": "https://example.org/article/1",
                    "text": (
                        "网页标题应该被跳过\n"
                        + prose_pad
                        + "\n"
                        + "他们几乎会重构所有经手的代码。今天晚上天气不错我们去散步吧。他认真地看完了整份项目方案。我们明天再一起讨论这件事。"
                    ),
                },
                {
                    "url": "https://spam.xyz/bad",
                    "text": "澳门威尼斯线上娱乐首存注册送彩金" + prose_pad,
                },
            ]
            with gzip.open(shard, "wt", encoding="utf-8") as gz:
                for d in docs:
                    gz.write(json.dumps(d, ensure_ascii=False) + "\n")

            out_jsonl = root / "mined.jsonl"
            rep = build_eval_sets.mine_c4_shards([shard], out_jsonl, workers=1, seed=11)
            self.assertGreaterEqual(rep["total_written"], 3)
            texts = [json.loads(ln)["text"] for ln in out_jsonl.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertIn("他们几乎会重构所有经手的代码", texts)
            self.assertTrue(all("威尼斯" not in t for t in texts))


class TestExportTsnl(unittest.TestCase):
    def test_tsnl_fp32_and_int8_roundtrip_alignment_and_golden(self) -> None:
        import json
        import numpy as np
        import torch

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            rep = export_tsnl.export_tiny_ci_fixture(root, seed=123)
            self.assertLess(rep["golden_bytes"], 50 * 1024)

            fp32_path = root / "tiny_tf_fp32.tsnl"
            hybrid_path = root / "tiny_tf_hybrid.tsnl"
            golden_path = root / "neural_lm_golden.json"
            self.assertTrue(fp32_path.is_file())
            self.assertTrue(hybrid_path.is_file())
            self.assertLess(hybrid_path.stat().st_size, fp32_path.stat().st_size)

            # 1. 验证容器头、64B 对齐、vocab_sha256 与回读重构
            m_fp32, v_fp32, meta_fp32 = export_tsnl.build_model_from_tsnl(fp32_path)
            m_hyb, v_hyb, meta_hyb = export_tsnl.build_model_from_tsnl(hybrid_path)
            self.assertEqual(meta_fp32["quant_scheme"], export_tsnl.QUANT_FP32)
            self.assertEqual(meta_hyb["quant_scheme"], export_tsnl.QUANT_HYBRID_FP16_I8G32)
            self.assertEqual(v_fp32.vocab_sha256, v_hyb.vocab_sha256)

            # 2. 验证黄金向量与回读模型 1e-5 一致
            bundle = json.loads(golden_path.read_text(encoding="utf-8"))
            self.assertEqual(len(bundle["fp32_golden"]["sequences"]), 20)
            self.assertEqual(len(bundle["hybrid_golden"]["trie_batches"]), 3)
            re_fp32 = export_tsnl.compute_golden_outputs(m_fp32, v_fp32)
            for s1, s2 in zip(bundle["fp32_golden"]["sequences"], re_fp32["sequences"]):
                self.assertAlmostEqual(s1["total_logprob"], s2["total_logprob"], places=5)
            re_hyb = export_tsnl.compute_golden_outputs(m_hyb, v_hyb)
            for s1, s2 in zip(bundle["hybrid_golden"]["sequences"], re_hyb["sequences"]):
                self.assertAlmostEqual(s1["total_logprob"], s2["total_logprob"], places=5)

            # 3. 篡改容器字节后 read_tsnl 必须 fail-closed 报错
            corrupt = bytearray(hybrid_path.read_bytes())
            corrupt[0] ^= 0xFF
            bad_path = root / "bad.tsnl"
            bad_path.write_bytes(bytes(corrupt))
            with self.assertRaises(ValueError):
                export_tsnl.read_tsnl(bad_path)

            # 4. 校验 per-row 与 group-32 对称 INT8 量化全零行不除零且误差 <= 0.5 * scale
            w = np.array([[0.0, 0.0, 0.0], [1.27, -0.64, 0.0]], dtype=np.float32)
            q, scales, err = export_tsnl.quantize_per_row_int8(w)
            self.assertEqual(scales[0], 0.0)
            self.assertTrue(np.all(q[0] == 0))
            self.assertLessEqual(err["max_abs_err"], 0.5 * float(scales[1]) + 1e-6)

            w32 = np.zeros((2, 64), dtype=np.float32)
            w32[1, :32] = np.linspace(-1.27, 1.27, 32, dtype=np.float32)
            w32[1, 32:] = np.linspace(-0.254, 0.254, 32, dtype=np.float32)
            qg, sg, errg = export_tsnl.quantize_group32_int8(w32, 32)
            self.assertEqual(sg.shape, (2, 2))
            self.assertEqual(sg[0, 0], 0.0)
            self.assertLessEqual(errg["max_abs_err"], 0.5 * float(np.max(sg)) + 1e-6)


class TestPhase2DiscAndKD(unittest.TestCase):
    def test_classify_and_decontam_disc_dataset(self) -> None:
        self.assertEqual(build_disc_dataset.classify_sentence_bucket("他认真地看完了方案", "c4"), "homophone_de:de_adv")
        self.assertEqual(build_disc_dataset.classify_sentence_bucket("你今天跑得很快啊", "lccc"), "homophone_de:de_comp")
        self.assertEqual(build_disc_dataset.classify_sentence_bucket("我们明天再去吃饭吧", "lccc"), "homophone_zai:zai_again")
        self.assertEqual(build_disc_dataset.classify_sentence_bucket("她说今天下午有空", "lccc"), "homophone_pronoun:pron_ta_f")
        self.assertEqual(build_disc_dataset.classify_sentence_bucket("它可以大幅提升效率", "c4"), "homophone_pronoun:pron_ta_it")
        self.assertEqual(build_disc_dataset.classify_sentence_bucket("我们必须尽快解决", "c4"), "homophone_misc:misc")

        # 校验 fail-closed 缺失评测集报错与去污染过滤
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            lccc = root / "lccc.txt"
            c4 = root / "c4.txt"
            lccc.write_text("今天天气非常好。\n明天我们去公园散步。\n", encoding="utf-8")
            c4.write_text("他认真地看完了报告。\n", encoding="utf-8")
            eval_tsv = root / "eval.tsv"
            eval_tsv.write_text("E1\tdaily\tjintian\t今天天气非常好\n", encoding="utf-8")
            chars = sorted(set("今天天气非常好明天我们去公园散步他认真地看完了报告"))
            v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + chars)
            vpath = root / "vocab.json"
            v.save(vpath)
            valid = frozenset(ch for ch, idx in v.char_to_id.items() if idx >= 4)
            dec = decontaminate.Decontaminator.from_eval_files([eval_tsv], None)
            pools, stats = build_disc_dataset.mine_corpus_candidates(
                sources=[("lccc", lccc), ("c4", c4)],
                valid_chars=valid,
                decontam=dec,
                sub_quotas=build_disc_dataset.compute_subbucket_quotas(20),
                seed=7,
            )
            all_mined = [s for lst in pools.values() for s in lst]
            self.assertNotIn("今天天气非常好", all_mined)
            self.assertIn("明天我们去公园散步", all_mined)
            self.assertIn("他认真地看完了报告", all_mined)
            self.assertGreaterEqual(stats["contaminated_dropped"], 1)

            with self.assertRaises(FileNotFoundError):
                build_disc_dataset.build_dataset(
                    lccc_path=lccc,
                    c4_path=c4,
                    vocab_path=vpath,
                    dict_db_path=root / "missing.db",
                    eval_tsvs=[root / "nonexistent_blind.tsv"],
                    exam_tsv=None,
                    out_tsv=root / "out.tsv",
                    target=10,
                )

    def test_score_disc_batch_parity_and_kd_gradients(self) -> None:
        import json
        import torch

        torch.manual_seed(17)
        texts = ["今天天气不错", "今天天起不错", "他认真地写代码", "他认真的写代码", "我们明天再去", "我们明天在去"]
        v = vocab.CharVocab(list(vocab.SPECIAL_TOKENS) + sorted(set("".join(texts))))
        cfg = {"arch": "tf", "vocab_size": v.vocab_size, "d_model": 32, "num_layers": 1, "n_heads": 4, "max_len": 32, "dropout": 0.0}
        m = models.build_model(cfg)
        m.eval()

        groups = [
            train_disc.DiscGroup(
                case_id="G1",
                category="homophone_de",
                cand_ids=[v.encode("他认真的写代码"), v.encode("他认真地写代码")],
                coarse_scores=[-10.0, -10.4],
                gold_idx=1,
                teacher_scores=[-12.0, -8.5],
            ),
            train_disc.DiscGroup(
                case_id="G2",
                category="homophone_zai",
                cand_ids=[v.encode("我们明天在去"), v.encode("我们明天再去"), v.encode("今天天气不错")],
                coarse_scores=[-9.0, -9.3, -11.0],
                gold_idx=1,
                teacher_scores=[-11.0, -7.2, -9.5],
            ),
        ]

        # 1. score_disc_batch 与 naive 逐条打分 1e-5 严格一致
        x, y, spans = train_disc.collate_disc_batch(groups, torch.device("cpu"))
        batch_scores = train_disc.score_disc_batch(m, x, y).detach().tolist()
        naive_0 = rerank_eval.score_candidates_naive(m, v, ["他认真的写代码", "他认真地写代码"])
        naive_1 = rerank_eval.score_candidates_naive(m, v, ["我们明天在去", "我们明天再去", "今天天气不错"])
        for got, exp in zip(batch_scores[spans[0][0] : spans[0][1]], naive_0):
            self.assertAlmostEqual(got, exp, places=5)
        for got, exp in zip(batch_scores[spans[1][0] : spans[1][1]], naive_1):
            self.assertAlmostEqual(got, exp, places=5)

        # 2. 校验纯 §5.4、§5.5 pure_nn / fused / weak_probs 均可微且金标 margin 提升
        m.train()
        opt = torch.optim.AdamW(m.parameters(), lr=5e-3)
        loss_init, _ = train_disc.compute_disc_and_kd_loss(m, groups, w_nn=1.2, device=torch.device("cpu"), kd_beta=0.0)
        for _ in range(8):
            opt.zero_grad()
            loss, _ = train_disc.compute_disc_and_kd_loss(m, groups, w_nn=1.2, device=torch.device("cpu"), kd_beta=0.0)
            loss.backward()
            opt.step()
        loss_after, _ = train_disc.compute_disc_and_kd_loss(m, groups, w_nn=1.2, device=torch.device("cpu"), kd_beta=0.0)
        self.assertLess(float(loss_after.item()), float(loss_init.item()))

        for mode in ("pure_nn", "fused"):
            opt.zero_grad()
            lkd, mkd = train_disc.compute_disc_and_kd_loss(
                m, groups, w_nn=1.2, device=torch.device("cpu"), kd_beta=0.5, kd_temp=2.0, kd_mode=mode
            )
            self.assertTrue(torch.isfinite(lkd).item())
            self.assertGreaterEqual(mkd["kd_loss"], 0.0)
            lkd.backward()

        weak_groups = [
            train_disc.DiscGroup(
                case_id="W1",
                category="homophone_de",
                cand_ids=[v.encode("他认真的写代码"), v.encode("他认真地写代码")],
                coarse_scores=[-10.0, -10.4],
                gold_idx=1,
                teacher_probs=[0.15, 0.85],
            )
        ]
        opt.zero_grad()
        lw, mw = train_disc.compute_disc_and_kd_loss(
            m, weak_groups, w_nn=1.2, device=torch.device("cpu"), kd_beta=0.5, kd_temp=2.0, kd_mode="weak_probs"
        )
        self.assertTrue(torch.isfinite(lw).item())
        self.assertGreaterEqual(mw["kd_loss"], 0.0)
        lw.backward()

        # 3. 校验 score_teacher_local.score_encoded_sequences 含首 token 精确打分
        m.eval()
        def dummy_fwd(inp: torch.Tensor, _mask: torch.Tensor) -> torch.Tensor:
            return m(inp)

        cands = ["今天天气不错", "他认真地写代码"]
        enc = [v.encode(c) for c in cands]
        t_scores = score_teacher_local.score_encoded_sequences(
            forward_logits_fn=dummy_fwd,
            anchor_ids=[vocab.BOS_ID],
            cand_token_lists=enc,
            pad_token_id=vocab.PAD_ID,
            device=torch.device("cpu"),
        )
        ref_scores = rerank_eval.score_candidates_naive(m, v, cands)
        for got, exp in zip(t_scores, ref_scores):
            self.assertAlmostEqual(got, exp, places=4)

        # 4. 端到端 smoke：run_disc_training -> best.pt -> export_tsnl 兼容导出
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            vpath = root / "vocab.json"
            v.save(vpath)
            corpus_txt = root / "corp.txt"
            uniq_lines = [f"{texts[i % len(texts)]}{texts[(i + 1) % len(texts)]}" for i in range(40)]
            uniq_lines += [f"{texts[i % len(texts)]}，{texts[(i + 2) % len(texts)]}" for i in range(40)]
            corpus_txt.write_text("\n".join(uniq_lines) + "\n", encoding="utf-8")
            dom_dir = root / "dom"
            prepare_corpus.prepare_corpus(
                vocab=v,
                corpus_inputs=[corpus_txt],
                out_dir=dom_dir,
                val_ratio=0.2,
                use_decontam=False,
            )
            init_ckpt = root / "init.pt"
            train.save_checkpoint(
                path=init_ckpt,
                model=m,
                config=cfg,
                train_args={"stage": "pretrain"},
                git_commit="test",
                seed=1,
                vocab_sha256=v.vocab_sha256,
                corpus_manifest_sha256="dummy",
                decontamination={},
                tokens_seen=1000,
                step=10,
                val_loss=2.0,
                val_ppl=7.3,
                eval_metrics={},
            )
            pool_path = root / "pool.jsonl"
            pool_rows = [
                {"id": "P1", "cat": "homophone_de", "py": "tarenzhendexiedaima", "gold_idx": 1, "cands": [["他认真的写代码", -10.0], ["他认真地写代码", -10.4]]},
                {"id": "P2", "cat": "homophone_zai", "py": "womenmingtianzaiqu", "gold_idx": 1, "cands": [["我们明天在去", -9.0], ["我们明天再去", -9.3]]},
            ]
            pool_path.write_text("\n".join(json.dumps(r, ensure_ascii=False) for r in pool_rows) + "\n", encoding="utf-8")
            eval_nb = root / "dev" / "blind_nbest.jsonl"
            eval_nb.parent.mkdir(parents=True, exist_ok=True)
            nb_rows = [
                {"case_id": "D1", "category": "homophone_de", "pinyin": "tarenzhendexiedaima", "expected": "他认真地写代码", "candidates": [{"rank": 1, "text": "他认真的写代码", "score": -10.0}, {"rank": 2, "text": "他认真地写代码", "score": -10.4}]},
                {"case_id": "D2", "category": "homophone_zai", "pinyin": "womenmingtianzaiqu", "expected": "我们明天再去", "candidates": [{"rank": 1, "text": "我们明天在去", "score": -9.0}, {"rank": 2, "text": "我们明天再去", "score": -9.3}]},
            ]
            eval_nb.write_text("\n".join(json.dumps(r, ensure_ascii=False) for r in nb_rows) + "\n", encoding="utf-8")

            out_dir = root / "run_p2"
            pargs = train_disc.build_arg_parser().parse_args(
                [
                    "--init-ckpt", str(init_ckpt),
                    "--disc-pool", str(pool_path),
                    "--domain-dirs", f"dom={dom_dir}",
                    "--domain-weights", "dom=1.0",
                    "--vocab", str(vpath),
                    "--out-dir", str(out_dir),
                    "--eval-nbest", str(eval_nb),
                    "--max-steps", "3",
                    "--group-batch-size", "2",
                    "--ce-batch-size", "4",
                    "--ce-seq-len", "16",
                    "--grad-accum", "1",
                    "--lr", "1e-3",
                    "--device", "cpu",
                    "--amp", "none",
                ]
            )
            summary = train_disc.run_disc_training(pargs)
            self.assertTrue((out_dir / "best.pt").is_file())
            self.assertTrue((out_dir / "last.pt").is_file())
            self.assertTrue((out_dir / "summary.json").is_file())
            self.assertIsNotNone(summary["best"])

            # 导出 TSNL0001 容器零报错
            tsnl_out = root / "p2.bin"
            best_ckpt = torch.load(out_dir / "best.pt", map_location="cpu", weights_only=False)
            export_tsnl.export_tsnl(
                ckpt=best_ckpt,
                vocab=v,
                out_path=tsnl_out,
                quant_mode="hybrid",
            )
            self.assertTrue(tsnl_out.is_file())

            # 校验二期 GPU 训练套件打包与 SHA256 自检
            kit_dir = root / "p2_kit"
            man = pack_train_kit.pack_kit(
                out_dir=kit_dir,
                vocab_path=vpath,
                domain_dirs={"dom": dom_dir},
                nbest_files={"dev": eval_nb},
                init_ckpt=init_ckpt,
                disc_pool=pool_path,
                arcname="p2_train_kit",
            )
            self.assertEqual(man["schema_version"], 2)
            self.assertTrue(man["has_init_ckpt"])
            self.assertTrue(man["has_disc_pool"])
            ver = pack_train_kit.verify_kit(kit_dir)
            self.assertTrue(ver["ok"])


class TestP1BNgramAndTechClean(unittest.TestCase):
    def test_stratified_pruning_target_share_weak4_and_cache_parity(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            db_path = root / "dict.db"
            con = sqlite3.connect(str(db_path))
            con.execute("CREATE TABLE system_dict (word TEXT, frequency INT)")
            words = [
                ("的", 5000), ("今天", 3500), ("天气", 2800), ("今天天气", 401),
                ("不错", 2000), ("线程", 1900), ("安全", 2500), ("数据库", 2200),
                ("索引", 2000), ("内存", 2200), ("映射", 2000),
            ]
            hub_children = [chr(0x5300 + i) for i in range(60)]
            for w in hub_children:
                words.append((w, 50))
            con.executemany("INSERT INTO system_dict VALUES (?, ?)", words)
            con.commit()
            con.close()

            chat = root / "lccc.txt"
            tech = root / "tech_industry.txt"
            chat_lines = ["今天天气不错。\n" * 20]
            for w in hub_children:
                chat_lines.append(f"的{w}\n" * 10)
            chat.write_text("".join(chat_lines), encoding="utf-8")
            tech.write_text("线程安全。数据库索引。内存映射。\n" * 5, encoding="utf-8")

            cache_dir = root / "cache"
            out_a = root / "out_a"
            out_b = root / "out_b"

            # max_edges=25 forces truncation; stratified_keep=2 must protect 线程->安全 / 数据库->索引 / 今天->天气
            t_a = build_ngram.build_ngram_artifacts(
                dict_db=db_path,
                corpus_inputs=[chat, tech],
                out_dir=out_a,
                min_bigram=2,
                max_edges=25,
                stratified_keep=2,
                max_bos_edges=5,
                split_weak_compositional=True,
                target_shares={"tech_industry.txt": 0.20},
                use_decontam=False,
                cache_dir=cache_dir,
            )
            # Second run hits cache and must match byte-for-byte
            t_b = build_ngram.build_ngram_artifacts(
                dict_db=db_path,
                corpus_inputs=[chat, tech],
                out_dir=out_b,
                min_bigram=2,
                max_edges=25,
                stratified_keep=2,
                max_bos_edges=5,
                split_weak_compositional=True,
                target_shares={"tech_industry.txt": 0.20},
                use_decontam=False,
                cache_dir=cache_dir,
            )
            self.assertEqual((out_a / "seg_a.bin").read_bytes(), (out_b / "seg_a.bin").read_bytes())
            self.assertEqual((out_a / "seg_b.bin").read_bytes(), (out_b / "seg_b.bin").read_bytes())
            self.assertEqual(t_a["edge_count"], 25)

            # Verify target share ~20% for tech_industry.txt
            shares = {fm["name"]: fm["effective_share"] for fm in t_a["corpus_files"]}
            self.assertAlmostEqual(shares["tech_industry.txt"], 0.20, places=3)

            # Verify report probes confirm 今天->天气 & 线程->安全 & 数据库->索引 survived
            rep = (out_a / "report.md").read_text(encoding="utf-8")
            self.assertIn("| 今天 | 天气 | FOUND", rep)
            self.assertIn("| 线程 | 安全 | FOUND", rep)
            self.assertIn("| 数据库 | 索引 | FOUND", rep)

    def test_clean_industry_tech_and_c4_office(self) -> None:
        import gzip
        import json
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            tech_gz = root / "industry_prog.jsonl.gz"
            c4_gz = root / "c4-zh.tfrecord-00034-of-01024.json.gz"
            eval_tsv = root / "eval.tsv"
            eval_tsv.write_text("E1\ttech_dev\tp\t请先在本地环境复现这个问题\n", encoding="utf-8")

            with gzip.open(tech_gz, "wt", encoding="utf-8") as f:
                # Good tech doc (with one contaminated sentence that must be dropped)
                f.write(json.dumps({
                    "lang": "zh", "lang_score": 0.98, "alnum_ratio": 0.85, "perplexity": 800.0,
                    "text": "请先在本地环境复现这个问题。\n数据库索引可以显著降低高并发写入时的查询延迟，建议在压测前补充完整的单测与日志监控，保证异常堆栈能够完整落盘便于排查。",
                }, ensure_ascii=False) + "\n")
                # Bad code-dump doc (low Hanzi ratio / code syntax)
                f.write(json.dumps({
                    "lang": "zh", "lang_score": 0.99, "alnum_ratio": 0.85, "perplexity": 900.0,
                    "text": "int main() { return 0; } public class Foo { void bar() {} }",
                }, ensure_ascii=False) + "\n")

            with gzip.open(c4_gz, "wt", encoding="utf-8") as f:
                # Good office doc (>=64 chars, >=8% FREQ20)
                f.write(json.dumps({
                    "url": "https://example.org/post/1",
                    "text": "标题行\n本周例会同步了项目排期与需求评审结论，同事们反馈的竞品分析报告已经发到邮箱，我们大家在会上和主管一起确认了审批流程与预算安排，确保下个月的交付工作顺利上线并按时完成。",
                }, ensure_ascii=False) + "\n")
                # Politics-excluded doc
                f.write(json.dumps({
                    "url": "https://example.org/post/2",
                    "text": "标题行\n市委书记在会议室强调项目与团队管理要求，确保各项方案顺利落实完成。",
                }, ensure_ascii=False) + "\n")

            out_dir = root / "clean"
            man = clean_corpus.run_clean(
                out_dir=out_dir,
                industry_tech_inputs=[tech_gz],
                c4_office_inputs=[c4_gz],
                blacklist_sources=[eval_tsv],
                use_decontam=True,
                bloom_bytes=8192,
            )
            tech_txt = (out_dir / "tech_industry.txt").read_text(encoding="utf-8")
            office_txt = (out_dir / "office_c4.txt").read_text(encoding="utf-8")
            self.assertIn("数据库索引", tech_txt)
            self.assertNotIn("复现这个问题", tech_txt)
            self.assertNotIn("int main", tech_txt)
            self.assertIn("竞品分析报告", office_txt)
            self.assertNotIn("市委书记", office_txt)
            lics = {d["domain"]: (d["license"], d["share_alike"]) for d in man["domains"]}
            self.assertEqual(lics["tech_industry"], ("Apache-2.0", False))
            self.assertEqual(lics["office_c4"], ("ODC-BY", False))

    def test_p3_debiased_quotas_tech_classification_and_bias_flips(self) -> None:
        shares = build_disc_dataset.SUBBUCKET_SHARES["homophone_pronoun"]
        self.assertGreaterEqual(shares["pron_ta_m"], 0.35)
        self.assertLessEqual(shares["pron_ta_f"], 0.25)
        self.assertGreater(shares["pron_ta_m"], shares["pron_ta_f"])

        self.assertEqual(
            build_disc_dataset.classify_sentence_bucket("服务超时以后自动触发重试", "tech_industry"),
            "tech_dev:tech_homophone",
        )
        self.assertEqual(
            build_disc_dataset.classify_sentence_bucket("工作交接清单写得越细越好", "office_c4"),
            "homophone_de:de_comp",
        )
        self.assertEqual(
            build_disc_dataset.classify_sentence_bucket("这份竞品分析报告已经发到邮箱", "office_c4"),
            "work_office:office",
        )

        # Verify bias_flips tracks pure single-char 他->她 and 的->得 flips
        cases = [
            {"case_id": "B1", "category": "daily_chat", "pinyin": "p1", "expected": "他明天去上班", "cands": [{"text": "他明天去上班"}, {"text": "她明天去上班"}]},
            {"case_id": "B2", "category": "homophone_de", "pinyin": "p2", "expected": "今天的好消息", "cands": [{"text": "今天的好消息"}, {"text": "今天的得消息"}]},
        ]
        summary = rerank_eval._summarize_picks(
            cases=cases,
            base_texts=["他明天去上班", "今天的好消息"],
            picked_texts=["她明天去上班", "今天得好消息"],
        )
        self.assertEqual(summary["bias_flips"]["he_to_she"], 1)
        self.assertEqual(summary["bias_flips"]["de_to_dei"], 1)


if __name__ == "__main__":
    unittest.main()
