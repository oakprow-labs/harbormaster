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
        self.assertEqual(svg.count('<rect class="tile"'), 3)
        self.assertIn("one: verified", svg)
        self.assertIn(">a<", svg)

    def test_escapes_markup_in_names(self):
        svg = pm.map_svg([("a<b", "x & y", "verified")], dark=False)
        self.assertNotIn("a<b", svg)
        self.assertIn("x &amp; y", svg)

    def test_dark_and_light_differ(self):
        rows = pm.parse(TABLE)
        self.assertNotEqual(pm.map_svg(rows, dark=True), pm.map_svg(rows, dark=False))

    def test_score_badge_shows_the_percentage(self):
        self.assertIn("50%", pm.score_svg([("a", "x", "verified"), ("a", "y", "missing")]))


if __name__ == "__main__":
    unittest.main()
