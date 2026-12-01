import unittest

from solvera_memory.text import affect_hints, cosine, keywords, tokens, weighted_jaccard


class TextTests(unittest.TestCase):
    def test_bilingual_code_identifiers(self):
        result = tokens("我喜欢用 Python、C++、C# 和 node.js 做后端开发")
        for term in ("python", "c++", "c#", "node.js", "后端", "开发"):
            self.assertIn(term, result)
        self.assertNotIn("喜欢", result)

    def test_unknown_chinese_falls_back_to_bigrams(self):
        self.assertIn("星际", tokens("星际远航"))
        self.assertIn("星际远航", tokens("星际远航", ["星际远航"]))

    def test_unicode_normalization(self):
        self.assertEqual(tokens("Ｐｙｔｈｏｎ"), ["python"])

    def test_feedback_weight_changes_keyword_order(self):
        self.assertEqual(keywords("rust python", {"rust": 2.0}, limit=1), ["rust"])

    def test_weighted_overlap_uses_union_and_deduplicates(self):
        self.assertAlmostEqual(weighted_jaccard(["a", "a", "b"], ["b", "c"], {"b": 2}), 0.5)
        self.assertEqual(weighted_jaccard([], []), 0)

    def test_cosine_zero_and_extreme_values(self):
        self.assertIsNone(cosine([0, 0], [1, 0]))
        self.assertAlmostEqual(cosine([1e308, 1e308], [1e308, 1e308]), 1)
        self.assertAlmostEqual(cosine([1, 0], [-1, 0]), -1)

    def test_affect_cues_do_not_assert_user_state(self):
        result = affect_hints("小说角色很难过，我并不难过")
        self.assertFalse(result["user_state_inferred"])
        self.assertEqual(len(result["signals"]), 2)
        self.assertFalse(result["signals"][0]["negated"])
        self.assertTrue(result["signals"][1]["negated"])


if __name__ == "__main__":
    unittest.main()
