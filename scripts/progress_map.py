#!/usr/bin/env python3
"""Builds the progress map SVGs from docs/PROGRESS.md.

Usage: scripts/progress_map.py [--check]   (--check fails if the files are stale)
"""
import math
import sys
from html import escape
from pathlib import Path

WEIGHTS = {
    "verified": 100,
    "unchecked": 50,
    "partial": 25,
    "broken": 0,
    "missing": 0,
}
ORDER = ["verified", "unchecked", "partial", "broken", "missing"]
COLOURS = {
    "light": {"verified": "#1f8a3b", "unchecked": "#a8dcb3",
              "partial": "#e3892b", "broken": "#cf3a35", "missing": "#c4c9cf",
              "bg": "#ffffff", "fg": "#1f2328"},
    "dark": {"verified": "#2ea043", "unchecked": "#2d5a3a",
             "partial": "#bf6f1a", "broken": "#da3633", "missing": "#444c56",
             "bg": "#0d1117", "fg": "#e6edf3"},
}
WIDTH, HEIGHT, TOP = 900, 420, 40


def parse(text):
    rows = []
    for line in text.splitlines():
        cells = [c.strip().strip("`") for c in line.strip().strip("|").split("|")]
        if len(cells) != 4 or cells[2] in ("State", "") or set(cells[2]) <= {"-"}:
            continue
        if cells[2] not in WEIGHTS:
            raise ValueError(f"unknown state {cells[2]!r} in row {line!r}")
        rows.append((cells[0], cells[1], cells[2]))
    return rows


def score(rows):
    """Mean of the areas' mean weights, so every area counts the same."""
    by_area = areas(rows)
    if not by_area:
        return 0
    means = [sum(WEIGHTS[s] for _, s in feats) / len(feats) for feats in by_area.values()]
    return round(sum(means) / len(means))


def areas(rows):
    out = {}
    for area, feature, state in rows:
        out.setdefault(area, []).append((feature, state))
    return out


def map_svg(rows, dark):
    c = COLOURS["dark" if dark else "light"]
    groups = areas(rows)
    panel_w = WIDTH / max(len(groups), 1)
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{HEIGHT}" '
        f'viewBox="0 0 {WIDTH} {HEIGHT}" font-family="-apple-system, Segoe UI, Helvetica, Arial, sans-serif" role="img">',
        "<title>Progress map: one tile per feature of docs/PROGRESS.md, by state</title>",
        f'<rect width="{WIDTH}" height="{HEIGHT}" fill="{c["bg"]}"/>',
    ]
    x = 6
    for state in ORDER:
        parts.append(f'<rect x="{x}" y="9" width="12" height="12" rx="2" fill="{c[state]}"/>')
        parts.append(f'<text x="{x + 17}" y="19.5" font-size="12" fill="{c["fg"]}">{state}</text>')
        x += 22 + 7 * len(state) + 14
    for i, (area, feats) in enumerate(groups.items()):
        px = i * panel_w
        pct = score([(area, f, s) for f, s in feats])
        parts.append(f'<text x="{px + 5:.1f}" y="{TOP + 20}" font-size="13" font-weight="600" fill="{c["fg"]}">{escape(area)}</text>')
        parts.append(f'<text x="{px + panel_w - 6:.1f}" y="{TOP + 20}" font-size="12" text-anchor="end" fill="{c["fg"]}">{pct}%</text>')
        cols = math.ceil(math.sqrt(len(feats)))
        n_rows = math.ceil(len(feats) / cols)
        top = TOP + 30
        tw, th = (panel_w - 6) / cols, (HEIGHT - top - 6) / max(n_rows, 1)
        th = min(th, 110)
        for j, (feat, state) in enumerate(feats):
            tx, ty = px + 3 + (j % cols) * tw, top + (j // cols) * th
            parts.append(
                f'<rect class="tile" x="{tx:.1f}" y="{ty:.1f}" width="{tw:.1f}" height="{th:.1f}" rx="2" '
                f'fill="{c[state]}" stroke="{c["bg"]}" stroke-width="2"><title>{escape(feat)}: {state}</title></rect>'
            )
            label = escape(feat if len(feat) <= int(tw / 6.5) else feat[: max(int(tw / 6.5) - 1, 1)] + "…")
            parts.append(f'<text x="{tx + 6:.1f}" y="{ty + 18:.1f}" font-size="11" fill="{c["fg"] if state in ("missing", "unchecked") else "#ffffff"}">{label}</text>')
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


def score_svg(rows):
    pct = score(rows)
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="180" height="24" role="img">'
        f'<title>Progress score {pct}%</title>'
        '<rect width="100" height="24" rx="3" fill="#555"/>'
        '<rect x="100" width="80" height="24" rx="3" fill="#1f8a3b"/>'
        '<text x="50" y="16" font-size="12" text-anchor="middle" fill="#fff" font-family="sans-serif">progress score</text>'
        f'<text x="140" y="16" font-size="12" text-anchor="middle" fill="#fff" font-family="sans-serif">{pct}%</text>'
        "</svg>\n"
    )


def outputs(rows):
    return {
        "map-light.svg": map_svg(rows, dark=False),
        "map-dark.svg": map_svg(rows, dark=True),
        "score.svg": score_svg(rows),
    }


def main(argv):
    root = Path(__file__).resolve().parent.parent
    rows = parse((root / "docs" / "PROGRESS.md").read_text())
    out_dir = root / "docs" / "progress"
    stale = []
    for name, svg in outputs(rows).items():
        path = out_dir / name
        if "--check" in argv:
            if not path.exists() or path.read_text() != svg:
                stale.append(name)
        else:
            out_dir.mkdir(exist_ok=True)
            path.write_text(svg)
    if stale:
        print("stale: " + ", ".join(stale) + " (run scripts/progress_map.py)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
