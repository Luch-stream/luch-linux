#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Draws Luch's mark: a screen lit through by a fan of beams of different widths, with dust in the light, and the
beams going on under the screen, no wider than it, cut on one line. The beams come from a point far below, out of
the picture: the light is Luch itself.

    python3 assets/transports/src/luch-beams.py   # writes src/luch.svg (one ink) and src/color/luch.svg (pastel)

The fan is random but seeded, so the same drawing comes out every time; build.py then makes every platform's copy.
"""
import math
import pathlib
import random

HERE = pathlib.Path(__file__).resolve().parent
X0, Y0, X1, Y1 = 1.75, 1.75, 14.25, 11.25  # the screen
IN0, IN1 = 2.5, 13.5  # its inner edges: the light under it is never wider
CUT = 14.6  # where every beam ends under the screen
TOP = Y1 - 2  # how far up into the screen the light under it is drawn (the corners' arcs start here)
S = (8, 26)  # the beams' point
SEED, RAYS, WMIN, WMAX = 58, 13, 0.3, 1.5
MERGE = 0.3  # a beam narrower than this where the light meets the screen goes into the next one
PEACH = ["#FFD6B0", "#FFEBCB", "#FFC7A0", "#FFE3B5", "#FCD39A", "#FFF2DC"]
FRAME = "#E8772E"


def at_y(a, y):
    t = (y - S[1]) / math.sin(a)
    return S[0] + t * math.cos(a), y


def f(p):
    return f"{p[0]:.2f} {p[1]:.2f}"


def quad(a, b, y0, y1, fill, opacity):
    o = f' fill-opacity="{opacity:g}"' if opacity < 1 else ""
    return f'<path d="M{f(at_y(a, y0))}L{f(at_y(a, y1))}L{f(at_y(b, y1))}L{f(at_y(b, y0))}z" fill="{fill}"{o}/>'


def draw(colour):
    ink = FRAME if colour else "#222"
    rnd = random.Random(SEED)
    a0 = math.atan2(Y1 - S[1], X0 - 0.3 - S[0])
    a1 = math.atan2(Y1 - S[1], X1 + 0.3 - S[0])
    w = [rnd.uniform(WMIN, WMAX) for _ in range(RAYS)]
    k = (a1 - a0) / sum(w)
    order = list(range(len(PEACH)))
    random.Random(SEED + 1).shuffle(order)
    # on the left the screen shows the beams the light under it shows, no more: a beam that shows less than MERGE
    # wide in the light at the screen's bottom edge (from IN0 to IN1) is not drawn, and the next one is drawn out
    # from where it started, so no sliver is left beside the light's edge and the screen stays covered
    rays, a, start = "", a0, a0
    for i in range(RAYS):
        b = a + w[i] * k
        opacity = rnd.choice([0.18, 0.26, 0.34, 0.42, 0.5, 0.58])
        fill, o = (PEACH[order[i % len(order)]], 1) if colour else (ink, opacity)
        seen = min(at_y(b, Y1)[0], IN1) - max(at_y(a, Y1)[0], IN0)
        if seen >= MERGE or i == RAYS - 1:
            rays += quad(start, b, CUT, -3, fill, o)
            start = b
        a = b
    streaks = ""
    for _ in range(3):
        c = rnd.uniform(a0 + 0.05, a1 - 0.05)
        hw = rnd.uniform(0.004, 0.008)
        if c > math.atan2(-1, 0):  # only right of the middle: the left keeps its two beams alone
            streaks += quad(c - hw, c + hw, CUT, -3, "#fff" if colour else ink, 0.85 if colour else 0.55)
    dust = "".join(
        f'<circle cx="{rnd.uniform(3, 13):.2f}" cy="{rnd.uniform(3, 10.2):.2f}" r="{rnd.uniform(0.15, 0.27):.2f}" '
        f'fill="{"#fff" if colour else ink}"/>'
        for _ in range(15)
    )
    kb = (CUT - Y1) / (S[1] - Y1)
    l2, r2 = IN0 + (S[0] - IN0) * kb, IN1 - (IN1 - S[0]) * kb
    # the light under the screen goes on up into it along the same edges, so the beams run on unbroken through the
    # screen's rounded bottom corners; the frame's stroke hides where it meets the screen (one clip: no seam)
    kt = (TOP - Y1) / (S[1] - Y1)
    l0, r0 = IN0 + (S[0] - IN0) * kt, IN1 - (IN1 - S[0]) * kt
    return (
        "<!-- SPDX-License-Identifier: GPL-3.0-or-later -->\n"
        "<!-- Luch: a screen lit by a fan of beams from below, dust in the light. Drawn by luch-beams.py. -->\n"
        '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">'
        f'<defs><clipPath id="screen"><rect x="{X0}" y="{Y0}" width="{X1 - X0}" height="{Y1 - Y0}" rx="2"/></clipPath>'
        f'<clipPath id="light"><rect x="{X0}" y="{Y0}" width="{X1 - X0}" height="{Y1 - Y0}" rx="2"/>'
        f'<path d="M{l0:.2f} {TOP}H{r0:.2f}L{r2:.2f} {CUT}H{l2:.2f}z"/></clipPath></defs>'
        f'<g clip-path="url(#light)">{rays}{streaks}</g>'
        f'<g clip-path="url(#screen)">{dust}</g>'
        f'<rect x="{X0}" y="{Y0}" width="{X1 - X0}" height="{Y1 - Y0}" rx="2" fill="none" stroke="{ink}" stroke-width="1.5"/>'
        "</svg>\n"
    )


if __name__ == "__main__":
    (HERE / "luch.svg").write_text(draw(False))
    (HERE / "color").mkdir(exist_ok=True)
    (HERE / "color" / "luch.svg").write_text(draw(True))
