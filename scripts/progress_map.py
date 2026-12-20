#!/usr/bin/env python3
"""Builds the progress map SVGs from docs/PROGRESS.md.

Usage: scripts/progress_map.py [--check]   (--check fails if the files are stale)
"""
import math
import re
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
WIDTH, HEIGHT, LEGEND, HEADER = 900, 540, 30, 18


def parse(text):
    rows = []
    for line in text.splitlines():
        cells = [c.strip().strip("`") for c in line.strip().strip("|").split("|")]
        if len(cells) != 5 or cells[2] in ("State", "") or set(cells[2]) <= {"-"}:
            continue
        if cells[2] not in WEIGHTS:
            raise ValueError(f"unknown state {cells[2]!r} in row {line!r}")
        if not cells[3]:
            raise ValueError(f"no release in row {line!r}")
        rows.append((cells[0], cells[1], cells[2], cells[3]))
    return rows


def score(rows):
    """Mean of the areas' mean weights, so every area counts the same."""
    by_area = areas(rows)
    if not by_area:
        return 0
    means = [sum(WEIGHTS[s] for _, s in feats) / len(feats) for feats in by_area.values()]
    return round(sum(means) / len(means))


def version(release):
    return tuple(int(n) for n in release.split("."))


def next_release(text, rows):
    """The release the page declares on its `Next release: X.Y.Z` line; it must have rows."""
    m = re.search(r"^Next release:\s*`?(\d+\.\d+\.\d+)`?\s*$", text, re.MULTILINE)
    if not m:
        raise ValueError("docs/PROGRESS.md has no `Next release: X.Y.Z` line")
    if not any(r[3] == m.group(1) for r in rows):
        raise ValueError(f"no row is tagged with the declared next release {m.group(1)}")
    return m.group(1)


def only_release(rows, release):
    return [r for r in rows if r[3] == release]


def areas(rows):
    out = {}
    for area, feature, state, _ in rows:
        out.setdefault(area, []).append((feature, state))
    return out


def worst(sizes, side):
    total = sum(sizes)
    ratios = [side * side * s / (total * total) for s in sizes]
    return max(max(r, 1 / r) for r in ratios)


def squarify(sizes, rect):
    """Squarified treemap (Bruls, Huizing and van Wijk, 2000), as rcad-kernel's generator."""
    x0, y0, w0, h0 = rect
    scale = w0 * h0 / sum(sizes)
    left = [s * scale for s in sizes]
    fx, fy, fw, fh = x0, y0, w0, h0
    tiles = []
    while left:
        side = min(fw, fh)
        take = 1
        while take < len(left) and worst(left[: take + 1], side) <= worst(left[:take], side):
            take += 1
        row, left = left[:take], left[take:]
        total = sum(row)
        if fw >= fh:
            width = fw if not left else total / fh
            y = fy
            for k, s in enumerate(row):
                h = fy + fh - y if k + 1 == len(row) else s / width
                tiles.append((fx, y, width, h))
                y += h
            fx, fw = fx + width, fw - width
        else:
            height = fh if not left else total / fw
            x = fx
            for k, s in enumerate(row):
                w = fx + fw - x if k + 1 == len(row) else s / height
                tiles.append((x, fy, w, height))
                x += w
            fy, fh = fy + height, fh - height
    return tiles


def map_svg(rows, dark, title="every row of docs/PROGRESS.md"):
    c = COLOURS["dark" if dark else "light"]
    groups = areas(rows)
    blocks = squarify([1.0] * len(groups), (0.0, LEGEND, float(WIDTH), float(HEIGHT - LEGEND)))
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{HEIGHT}" '
        f'viewBox="0 0 {WIDTH} {HEIGHT}" font-family="-apple-system, Segoe UI, Helvetica, Arial, sans-serif" role="img">',
        f"<title>Progress map, {escape(title)}: one tile per feature, by state</title>",
        f'<rect width="{WIDTH}" height="{HEIGHT}" fill="{c["bg"]}"/>',
    ]
    x = 6.0
    for state in ORDER:
        parts.append(
            f'<rect x="{x:.1f}" y="9" width="12" height="12" rx="2" fill="{c[state]}"/>'
            f'<text x="{x + 17:.1f}" y="19.5" font-size="12" fill="{c["fg"]}">{state}</text>'
        )
        x += 17 + 8 * len(state) + 18
    for (area, feats), (bx, by, bw, bh) in zip(groups.items(), blocks):
        pct = score([(area, f, s, "") for f, s in feats])
        parts.append(
            f'<text x="{bx + 5:.1f}" y="{by + 13:.1f}" font-size="11.5" font-weight="600" fill="{c["fg"]}">{escape(area)}</text>'
            f'<text x="{bx + bw - 5:.1f}" y="{by + 13:.1f}" font-size="11.5" text-anchor="end" fill="{c["fg"]}">{pct}%</text>'
        )
        inner = (bx + 3, by + HEADER, bw - 6, bh - HEADER - 3)
        for (feat, state), (tx, ty, tw, th) in zip(feats, squarify([1.0] * len(feats), inner)):
            parts.append(
                f'<rect x="{tx:.1f}" y="{ty:.1f}" width="{tw:.1f}" height="{th:.1f}" rx="2" '
                f'fill="{c[state]}" stroke="{c["bg"]}" stroke-width="2"><title>{escape(feat)}: {state}</title></rect>'
            )
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


def score_svg(rows):
    pct = score(rows)
    colour = "#1f8a3b" if pct >= 85 else "#7a9a1f" if pct >= 60 else "#e3892b"
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="146" height="20" role="img">\n'
        f"<title>Progress score: {pct}%</title>\n"
        '<rect width="102" height="20" rx="3" fill="#555"/>\n'
        f'<rect x="98" width="48" height="20" rx="3" fill="{colour}"/>\n'
        f'<rect x="98" width="4" height="20" fill="{colour}"/>\n'
        '<g fill="#fff" font-family="Verdana, DejaVu Sans, sans-serif" font-size="11">\n'
        '<text x="8" y="14">progress score</text>\n'
        f'<text x="109" y="14">{pct}%</text>\n'
        "</g>\n</svg>\n"
    )


def outputs(rows, nxt):
    return {
        "map-light.svg": map_svg(rows, dark=False),
        "map-dark.svg": map_svg(rows, dark=True),
        "map-release-light.svg": map_svg(only_release(rows, nxt), dark=False, title=f"release {nxt}"),
        "map-release-dark.svg": map_svg(only_release(rows, nxt), dark=True, title=f"release {nxt}"),
        "score.svg": score_svg(rows),
    }


def main(argv):
    root = Path(__file__).resolve().parent.parent
    text = (root / "docs" / "PROGRESS.md").read_text()
    rows = parse(text)
    nxt = next_release(text, rows)
    out_dir = root / "docs" / "progress"
    stale = []
    for name, svg in outputs(rows, nxt).items():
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
