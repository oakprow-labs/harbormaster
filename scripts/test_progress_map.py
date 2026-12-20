import unittest

import progress_map as pm

TABLE = """# Progress

| Area | Feature | State | Evidence |
|---|---|---|---|
| a | one | verified | tests/x.rs |
| a | two | missing | open task |
| b | three | partial | known limit |
"""


class ProgressMap(unittest.TestCase):
    def test_parse_reads_one_row_per_feature(self):
        self.assertEqual(
            pm.parse(TABLE),
            [("a", "one", "verified"), ("a", "two", "missing"), ("b", "three", "partial")],
        )

    def test_unknown_state_is_an_error(self):
        with self.assertRaises(ValueError):
            pm.parse("| a | x | shiny | e |\n")

    def test_score_weights_states(self):
        rows = [("a", "x", "verified"), ("a", "y", "missing")]
        self.assertEqual(pm.score(rows), 50)
        self.assertEqual(pm.score([("a", "x", "partial")] * 4), 25)
        self.assertEqual(pm.score([("a", "x", "unchecked")]), 50)
        self.assertEqual(pm.score([("a", "x", "broken")]), 0)

    def test_every_area_counts_the_same_however_many_rows_it_has(self):
        rows = [("big", str(i), "verified") for i in range(9)] + [("small", "x", "missing")]
        self.assertEqual(pm.score(rows), 50)

    def test_peer_checked_is_not_a_state(self):
        with self.assertRaises(ValueError):
            pm.parse("| a | x | peer-checked | e |\n")

    def test_map_has_one_tile_per_feature_and_one_title_per_area(self):
        rows = pm.parse(TABLE)
        svg = pm.map_svg(rows, dark=False)
        self.assertEqual(svg.count('stroke-width="2"'), 3)
        self.assertIn("one: verified", svg)
        self.assertIn(">a<", svg)

    def test_escapes_markup_in_names(self):
        svg = pm.map_svg([("a<b", "x & y", "verified")], dark=False)
        self.assertNotIn("a<b", svg)
        self.assertIn("x &amp; y", svg)

    def test_dark_and_light_differ(self):
        rows = pm.parse(TABLE)
        self.assertNotEqual(pm.map_svg(rows, dark=True), pm.map_svg(rows, dark=False))

    def test_squarify_fills_its_rectangle_without_overlap(self):
        tiles = pm.squarify([1.0] * 7, (0.0, 0.0, 300.0, 200.0))
        self.assertEqual(len(tiles), 7)
        self.assertAlmostEqual(sum(w * h for _, _, w, h in tiles), 300.0 * 200.0, places=6)
        for i, (x, y, w, h) in enumerate(tiles):
            self.assertGreaterEqual(x, -1e-9)
            self.assertLessEqual(x + w, 300.0 + 1e-9)
            self.assertLessEqual(y + h, 200.0 + 1e-9)
            for x2, y2, w2, h2 in tiles[i + 1:]:
                self.assertTrue(x + w <= x2 + 1e-9 or x2 + w2 <= x + 1e-9
                                or y + h <= y2 + 1e-9 or y2 + h2 <= y + 1e-9)

    def test_areas_are_equal_blocks_in_table_order(self):
        svg = pm.map_svg(pm.parse(TABLE), dark=False)
        self.assertLess(svg.index(">a<"), svg.index(">b<"))
        self.assertIn("100%", pm.map_svg([("a", "x", "verified")], dark=False))

    def test_badge_colour_changes_at_85_and_60(self):
        def badge(p):
            return pm.score_svg([("a", "x", "verified")] * p + [("a", "y", "missing")] * (100 - p))
        self.assertIn("#1f8a3b", badge(85))
        self.assertIn("#7a9a1f", badge(84))
        self.assertIn("#7a9a1f", badge(60))
        self.assertIn("#e3892b", badge(59))

    def test_score_badge_shows_the_percentage(self):
        self.assertIn("50%", pm.score_svg([("a", "x", "verified"), ("a", "y", "missing")]))


if __name__ == "__main__":
    unittest.main()
