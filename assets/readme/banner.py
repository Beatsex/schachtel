#!/usr/bin/env python3
"""Draw the README banner in the editor's two ruled themes (Bone, Obsidian).

Colours are the role tokens from ui/editor/editor.css; text is set in the editor's own fonts
(Instrument Serif italic for the wordmark, Geist Mono for labels and values), read from
ui/editor/fonts.css and converted to outlines, so the SVG needs no font at view time.

    pip install fonttools brotli
    python3 assets/readme/banner.py
"""

import base64
import io
import math
import re
from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

ROOT = Path(__file__).resolve().parents[2]
OUT = Path(__file__).resolve().parent

THEMES = {
    "bone": dict(
        ground="#e8e4dc", well="#f2efe9", head="#e2ddd4", rule="#1c1b19", grid="#dcd8d0",
        ink="#171614", ink2="#3f3d38", ink3="#5a574f", back="#c9c4b9",
        osc1="#2845c6", osc2="#4d6b00", osc3="#006b54", sub="#6741c8",
        flt1="#c84b11", flt2="#a3124d", mod="#a8182d",
    ),
    "obsidian": dict(
        ground="#0c0c0f", well="#0a0a0d", head="#17171c", rule="#2d2d35", grid="#18181c",
        ink="#f1efe9", ink2="#c6c3ba", ink3="#8c8980", back="#3a3a42",
        osc1="#4e73ff", osc2="#8ab414", osc3="#14b08e", sub="#8a6be6",
        flt1="#e56527", flt2="#ff6b9a", mod="#f0505f",
    ),
}

W, H = 1280, 360


def load_fonts():
    css = (ROOT / "ui/editor/fonts.css").read_text()
    fonts = {}
    for block in re.findall(r"@font-face\s*\{(.*?)\}", css, re.S):
        family = re.search(r"font-family:\s*'?([^;']+)", block).group(1)
        data = base64.b64decode(re.search(r"base64,([A-Za-z0-9+/=]+)", block).group(1))
        fonts[family] = TTFont(io.BytesIO(data))
    mono = instancer.instantiateVariableFont(fonts["Geist Mono"], {"wght": 500})
    light = instancer.instantiateVariableFont(fonts["Geist Mono"], {"wght": 400})
    return {"serif": fonts["Instrument Serif"], "mono": mono, "mono400": light}


ARROW = "\u2192"  # not in Geist Mono: drawn as a path two cells ("aa") wide


def glyph_name(cmap, ch):
    return cmap.get(ord("a" if ch == ARROW else ch), ".notdef")


def advance(hmtx, cmap, ch):
    """Advance of `ch` in font units; the drawn arrow takes two cells."""
    return hmtx[glyph_name(cmap, ch)][0] * (2 if ch == ARROW else 1)


def arrow(x, y, adv, size):
    """Path commands for a right arrow in a cell `adv` wide at baseline `y`."""
    m, h, t = y - 0.3 * size, 0.22 * size, 0.045 * size
    x0, x1 = x + 0.08 * size, x + adv - 0.08 * size
    return (f"M{x0:.1f} {m - t:.1f}H{x1 - h:.1f}V{m - h:.1f}L{x1:.1f} {m:.1f}L{x1 - h:.1f} {m + h:.1f}"
            f"V{m + t:.1f}H{x0:.1f}Z")


def measure(font, s, size, tracking=0.0):
    """Advance width of `s` in px at `size`, with `tracking` in em between glyphs."""
    cmap, hmtx = font.getBestCmap(), font["hmtx"]
    scale = size / font["head"].unitsPerEm
    return sum(advance(hmtx, cmap, ch) * scale for ch in s) + tracking * size * (len(s) - 1)


def text(font, s, x, y, size, fill, tracking=0.0, anchor="start"):
    """Outline `s` at baseline (x, y), `size` px, `tracking` in em; returns one <path>."""
    upm = font["head"].unitsPerEm
    cmap = font.getBestCmap()
    glyphs = font.getGlyphSet()
    hmtx = font["hmtx"]
    scale = size / upm
    names = [glyph_name(cmap, c) for c in s]
    adv = [advance(hmtx, cmap, ch) * scale + tracking * size for ch in s]
    width = sum(adv) - (tracking * size if s else 0)
    if anchor == "end":
        x -= width
    elif anchor == "middle":
        x -= width / 2
    pen = SVGPathPen(glyphs, ntos=lambda v: f"{v:.1f}".rstrip("0").rstrip("."))
    cx, extra = x, ""
    for ch, n, a in zip(s, names, adv):
        if ch == ARROW:
            extra += arrow(cx, y, a - tracking * size, size)
        else:
            glyphs[n].draw(TransformPen(pen, (scale, 0, 0, -scale, cx, y)))
        cx += a
    return f'<path fill="{fill}" d="{pen.getCommands()}{extra}"/>'


def wave(t, ph):
    """One wavetable frame at morph `t` (0 = sine, 1 = bright saw-like), phase `ph` in [0, 1)."""
    v = 0.0
    for k in range(1, 13):
        amp = (1.0 if k == 1 else t ** (0.6 + 0.08 * k)) / k
        v += amp * math.sin(2 * math.pi * k * ph)
    return v / 1.45


def wavetable(c, x0, y0, w, h):
    """A stack of 8 frames like the editor's wavetable display: back frames in a neutral, the
    selected frame in the oscillator's accent, drawn last."""
    frames, step, front = 8, 8, 5
    fw, fh = w - 48 - (frames - 1) * step, h * 0.46

    def frame(i, colour, width):
        t = i / (frames - 1)
        dx, dy = (frames - 1 - i) * step, -(frames - 1 - i) * step
        base = y0 + h * 0.6 + dy
        pts = " ".join(
            f"{x0 + 24 + dx + j / 128 * fw:.1f},{base - wave(t, j / 128) * fh / 2:.1f}" for j in range(129)
        )
        return (f'<polyline fill="none" stroke="{colour}" stroke-width="{width}" '
                f'stroke-linejoin="round" points="{pts}"/>')

    out = [frame(i, c["back"], 1.0) for i in range(frames) if i != front]
    out.append(frame(front, c["osc1"], 2.0))
    return "".join(out)


def banner(name, c, f):
    mono, serif = f["mono"], f["serif"]
    s = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" '
        f'role="img" aria-label="schachtel: polyphonic MPE synthesizer">',
        "<!-- Generated by assets/readme/banner.py. Text outlines from Instrument Serif and "
        "Geist Mono (SIL OFL 1.1, see ui/editor/fonts/). -->",
        f'<rect width="{W}" height="{H}" fill="{c["ground"]}"/>',
    ]
    # Header strip, as in the editor: wordmark left, readouts right.
    s.append(f'<rect x="0" y="0" width="{W}" height="44" fill="{c["head"]}"/>')
    s.append(f'<path d="M0 44.5H{W}" stroke="{c["rule"]}"/>')
    s.append(text(mono, "POLYPHONIC SYNTHESIZER", 28, 27, 12, c["ink3"], 0.14))
    s.append(text(mono, "CLAP · VST3 · AU · STANDALONE", W - 28, 27, 12, c["ink3"], 0.14, "end"))

    # Left: wordmark and the source legend.
    s.append(text(serif, "schachtel", 40, 178, 128, c["ink"]))
    legend = [("OSC 1", "osc1"), ("OSC 2", "osc2"), ("OSC 3", "osc3"),
              ("SUB", "sub"), ("FLT 1", "flt1"), ("FLT 2", "flt2"), ("MOD", "mod")]
    x = 46
    for label, key in legend:
        s.append(f'<rect x="{x}" y="216" width="10" height="10" fill="{c[key]}"/>')
        s.append(text(mono, label, x + 17, 226, 12, c[key], 0.10))
        x += 17 + measure(mono, label, 12, 0.10) + 22

    # Right: a well with a live-looking wavetable display, corner labels and a mod playhead.
    wx, wy, ww, wh = 760, 66, 492, 182
    s.append(f'<rect x="{wx + .5}" y="{wy + .5}" width="{ww}" height="{wh}" fill="{c["well"]}" '
             f'stroke="{c["rule"]}"/>')
    for gx in range(1, 8):
        X = wx + gx * ww / 8
        s.append(f'<path d="M{X:.1f} {wy + 1}V{wy + wh}" stroke="{c["grid"]}"/>')
    s.append(wavetable(c, wx, wy, ww, wh))
    s.append(text(mono, "OSC 1 · WAVETABLE", wx + 12, wy + 22, 12, c["osc1"], 0.10))
    s.append(text(mono, "FRAME 46 / 64", wx + ww - 12, wy + 22, 12, c["ink2"], 0.0, "end"))
    s.append(text(mono, "POS 71 %", wx + ww - 12, wy + wh - 12, 12, c["mod"], 0.0, "end"))
    px = wx + ww * 0.71
    s.append(f'<path d="M{px:.1f} {wy + 34}V{wy + wh - 30}" stroke="{c["mod"]}" stroke-width="1.5"/>')
    s.append(f'<rect x="{px - 3:.1f}" y="{wy + 31}" width="6" height="6" fill="{c["mod"]}"/>')

    # Footer: ruled spec cells, label over value, as in the editor's footer.
    fy = 270
    s.append(f'<path d="M0 {fy + .5}H{W}" stroke="{c["rule"]}"/>')
    cells = [("VOICES", "16"), ("PER VOICE", "3 OSC + SUB + NOISE"), ("ENGINES", "5"),
             ("CROSS-MOD", "FM · PM · AM"), ("EXPRESSION", "MPE"), ("VERSION", "0.2.1 BETA")]
    weights = [1, 2.1, 1, 1.6, 1.15, 1.45]
    unit = W / sum(weights)
    x = 0.0
    for i, ((label, value), wgt) in enumerate(zip(cells, weights)):
        if i:
            s.append(f'<path d="M{x + .5:.1f} {fy + 1}V{H}" stroke="{c["rule"]}"/>')
        s.append(text(mono, label, x + 22, fy + 34, 11, c["ink3"], 0.14))
        s.append(text(mono, value, x + 22, fy + 66, 19, c["ink"]))
        x += wgt * unit
    s.append(f'<rect x=".5" y=".5" width="{W - 1}" height="{H - 1}" fill="none" stroke="{c["rule"]}"/>')
    s.append("</svg>")
    (OUT / f"banner-{name}.svg").write_text("\n".join(s) + "\n")


def main():
    fonts = load_fonts()
    for name, colours in THEMES.items():
        banner(name, colours, fonts)


if __name__ == "__main__":
    main()
