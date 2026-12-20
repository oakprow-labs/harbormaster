import unittest

import progress_map as pm

TABLE = """# Progress

| Area | Feature | State | Release | Evidence |
|---|---|---|---|---|
| a | one | verified | 0.1.0 | tests/x.rs |
| a | two | missing | 0.2.0 | open task |
| b | three | partial | 0.1.0 | known limit |
"""


class ProgressMap(unittest.TestCase):
    def test_parse_reads_one_row_per_feature(self):
        self.assertEqual(
            pm.parse(TABLE),
            [("a", "one", "verified", "0.1.0"), ("a", "two", "missing", "0.2.0"), ("b", "three", "partial", "0.1.0")],
        )

    def test_unknown_state_is_an_error(self):
        with self.assertRaises(ValueError):
            pm.parse("| a | x | shiny | 0.1.0 | e |\n")

    def test_score_weights_states(self):
        rows = [("a", "x", "verified", "0.1.0"), ("a", "y", "missing", "0.1.0")]
        self.assertEqual(pm.score(rows), 50)
        self.assertEqual(pm.score([("a", "x", "partial", "0.1.0")] * 4), 25)
        self.assertEqual(pm.score([("a", "x", "unchecked", "0.1.0")]), 50)
        self.assertEqual(pm.score([("a", "x", "broken", "0.1.0")]), 0)

    def test_every_area_counts_the_same_however_many_rows_it_has(self):
        rows = [("big", str(i), "verified", "0.1.0") for i in range(9)] + [("small", "x", "missing", "0.1.0")]
        self.assertEqual(pm.score(rows), 50)

    def test_peer_checked_is_not_a_state(self):
        with self.assertRaises(ValueError):
            pm.parse("| a | x | peer-checked | 0.1.0 | e |\n")

    def test_map_has_one_tile_per_feature_and_one_title_per_area(self):
        rows = pm.parse(TABLE)
        svg = pm.map_svg(rows, dark=False)
        self.assertEqual(svg.count('stroke-width="2"'), 3)
        self.assertIn("one: verified", svg)
        self.assertIn(">a<", svg)

    def test_escapes_markup_in_names(self):
        svg = pm.map_svg([("a<b", "x & y", "verified", "0.1.0")], dark=False)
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
        self.assertIn("100%", pm.map_svg([("a", "x", "verified", "0.1.0")], dark=False))

    def test_badge_colour_changes_at_85_and_60(self):
        def badge(p):
            return pm.score_svg([("a", "x", "verified", "0.1.0")] * p + [("a", "y", "missing", "0.1.0")] * (100 - p))
        self.assertIn("#1f8a3b", badge(85))
        self.assertIn("#7a9a1f", badge(84))
        self.assertIn("#7a9a1f", badge(60))
        self.assertIn("#e3892b", badge(59))

    def test_next_release_is_the_one_the_page_declares(self):
        self.assertEqual(pm.next_release("Next release: 0.2.0\n", pm.parse(TABLE)), "0.2.0")
        self.assertEqual(pm.next_release("Next release: `0.1.0`\n", pm.parse(TABLE)), "0.1.0")

    def test_a_page_without_a_declared_release_is_refused(self):
        with self.assertRaises(ValueError):
            pm.next_release("no line here\n", pm.parse(TABLE))

    def test_a_declared_release_with_no_rows_is_refused(self):
        with self.assertRaises(ValueError):
            pm.next_release("Next release: 0.9.0\n", pm.parse(TABLE))

    def test_release_map_has_only_that_releases_rows(self):
        rows = pm.parse(TABLE)
        svg = pm.map_svg(pm.only_release(rows, "0.1.0"), dark=False, title="0.1.0")
        self.assertEqual(svg.count('stroke-width="2"'), 2)
        self.assertNotIn("two: missing", svg)
        self.assertIn("0.1.0", svg)

    def test_outputs_has_the_release_map_and_the_whole_path(self):
        out = pm.outputs(pm.parse(TABLE), "0.1.0")
        self.assertEqual(out["map-light.svg"].count('stroke-width="2"'), 3)
        self.assertEqual(out["map-release-light.svg"].count('stroke-width="2"'), 2)
        self.assertEqual(out["map-release-dark.svg"].count('stroke-width="2"'), 2)

    def test_a_row_without_a_release_is_refused(self):
        with self.assertRaises(ValueError):
            pm.parse("| a | x | verified | | e |\n")

    def test_every_feature_line_of_the_real_page_is_read_and_the_path_reaches_1_0_0(self):
        text = (pm.Path(__file__).resolve().parent.parent / "docs" / "PROGRESS.md").read_text()
        table = text.split("## Features", 1)[1]
        lines = [l for l in table.splitlines() if l.startswith("| ") and not l.startswith("| Area ")]
        rows = pm.parse(text)
        self.assertEqual(len(rows), len(lines))
        self.assertIn("1.0.0", {r[3] for r in rows})

    def test_score_badge_shows_the_percentage(self):
        self.assertIn("50%", pm.score_svg([("a", "x", "verified", "0.1.0"), ("a", "y", "missing", "0.1.0")]))


if __name__ == "__main__":
    unittest.main()
