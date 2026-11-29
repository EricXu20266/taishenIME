"""tools/lm_train 工具链单元测试。"""

from __future__ import annotations

import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_ngram
import decontaminate
import eval_diff
import prepare_t0_sample
import score_t0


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


if __name__ == "__main__":
    unittest.main()
