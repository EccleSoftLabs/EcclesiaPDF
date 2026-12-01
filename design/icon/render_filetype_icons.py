#!/usr/bin/env python3
"""Generates authentic Tango-style multi-resolution Windows .ico filetype icons
for every document format supported by EcclesiaPDF, plus a high-resolution visual
showcase PNG.

Design language (Tango Desktop Project):
  - Glossy dog-eared paper sheet with warm-white vertical gradient (#ffffff -> #eeeeec),
    crisp aluminum dark outline, 1px white inner specular bevel, curled folded top-right
    corner with soft diagonal cast shadow, and soft elliptical ground shadow.
  - Top-left mini EcclesiaPDF crest badge (deep sapphire-navy Tango jewel with gold nib).
  - Center glossy Tango color sphere/medallion with upper specular dome highlight, inner
    tint bevel ring, dark border, and crisp white embossed vector format emblem.
  - Bold color-matched Tango ribbon pill at the bottom displaying the extension label
    (PDF, MD, EPUB, DJVU, XPS, OXPS, CBZ, CBR, MOBI, PRC, FB2, SVG, HTML, EXPDF)
    for instant legibility at 16px, 24px, 32px, 48px, and 256px in Windows Explorer.
"""

from __future__ import annotations

import io
import math
import os
import struct
from dataclasses import dataclass
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont


@dataclass(frozen=True)
class FileTypeSpec:
    key: str          # filename stem & resource order key
    label: str        # bottom ribbon label
    emblem: str       # vector emblem kind
    c_light: tuple[int, int, int]   # Tango highlight stop
    c_mid: tuple[int, int, int]     # Tango base fill
    c_dark: tuple[int, int, int]    # Tango shadow / outline
    label_dark_text: bool = False   # use dark text on bright yellow/gold ribbon


# Deterministic order: resource IDs in ecclesiapdf.exe are 2, 3, ..., 15 (1 = app icon).
FILETYPES: list[FileTypeSpec] = [
    # 1 -> RT_GROUP_ICON 2: PDF (Tango Scarlet Red)
    FileTypeSpec("pdf", "PDF", "pdf_doc", (239, 41, 41), (204, 0, 0), (140, 0, 0)),
    # 2 -> RT_GROUP_ICON 3: Markdown (.md, .markdown) (Tango Sky Blue)
    FileTypeSpec("md", "MD", "markdown", (114, 159, 207), (52, 101, 164), (32, 74, 135)),
    # 3 -> RT_GROUP_ICON 4: EPUB (Tango Chameleon Green)
    FileTypeSpec("epub", "EPUB", "book", (138, 226, 52), (78, 154, 6), (48, 102, 4)),
    # 4 -> RT_GROUP_ICON 5: DjVu (Tango Plum Purple)
    FileTypeSpec("djvu", "DJVU", "pages", (173, 127, 168), (117, 80, 123), (78, 46, 86)),
    # 5 -> RT_GROUP_ICON 6: XPS (Tango Deep Cobalt)
    FileTypeSpec("xps", "XPS", "sheet", (92, 145, 212), (32, 74, 135), (20, 48, 94)),
    # 6 -> RT_GROUP_ICON 7: OXPS (Tango Slate Indigo)
    FileTypeSpec("oxps", "OXPS", "sheet", (112, 150, 198), (48, 86, 138), (28, 54, 92)),
    # 7 -> RT_GROUP_ICON 8: CBZ (Tango Berry Magenta)
    FileTypeSpec("cbz", "CBZ", "comic", (224, 96, 168), (164, 0, 94), (112, 0, 64)),
    # 8 -> RT_GROUP_ICON 9: CBR (Tango Crimson Rose)
    FileTypeSpec("cbr", "CBR", "comic", (228, 84, 114), (168, 24, 58), (114, 12, 38)),
    # 9 -> RT_GROUP_ICON 10: MOBI (Tango Tangerine Orange)
    FileTypeSpec("mobi", "MOBI", "ereader", (252, 175, 62), (206, 92, 0), (144, 62, 0)),
    # 10 -> RT_GROUP_ICON 11: PRC (Tango Warm Ochre)
    FileTypeSpec("prc", "PRC", "ereader", (238, 164, 78), (178, 96, 12), (124, 64, 6)),
    # 11 -> RT_GROUP_ICON 12: FB2 (Tango Royal Violet)
    FileTypeSpec("fb2", "FB2", "book", (166, 122, 186), (92, 53, 102), (62, 32, 72)),
    # 12 -> RT_GROUP_ICON 13: SVG (Tango Emerald Teal)
    FileTypeSpec("svg", "SVG", "bezier", (64, 196, 168), (0, 128, 104), (0, 84, 68)),
    # 13 -> RT_GROUP_ICON 14: HTML (.html, .htm, .xhtml) (Tango Steel Cyan)
    FileTypeSpec("html", "HTML", "code", (92, 182, 214), (28, 114, 148), (18, 76, 102)),
    # 14 -> RT_GROUP_ICON 15: EXPDF (Tango Butter Gold — EcclesiaPDF Annotated Package)
    FileTypeSpec("expdf", "EXPDF", "nib_seal", (252, 233, 79), (218, 174, 8), (138, 104, 0), label_dark_text=True),
]


def lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def lerp_rgb(c1: tuple[int, int, int], c2: tuple[int, int, int], t: float) -> tuple[int, int, int]:
    t = max(0.0, min(1.0, t))
    return (
        int(round(lerp(c1[0], c2[0], t))),
        int(round(lerp(c1[1], c2[1], t))),
        int(round(lerp(c1[2], c2[2], t))),
    )


def load_bold_font(size: int) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    candidates = [
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\arialbd.ttf",
        r"C:\Windows\Fonts\calibrib.ttf",
        r"C:\Windows\Fonts\verdanab.ttf",
    ]
    for path in candidates:
        if os.path.exists(path):
            return ImageFont.truetype(path, size)
    return ImageFont.load_default()


def draw_vertical_gradient(
    size: tuple[int, int],
    box: tuple[int, int, int, int],
    c_top: tuple[int, int, int],
    c_bot: tuple[int, int, int],
) -> Image.Image:
    w, h = size
    x0, y0, x1, y1 = box
    grad = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    px = grad.load()
    span = max(1, y1 - y0)
    for y in range(max(0, y0), min(h, y1 + 1)):
        t = (y - y0) / span
        col = (*lerp_rgb(c_top, c_bot, t), 255)
        for x in range(max(0, x0), min(w, x1 + 1)):
            px[x, y] = col
    return grad


def draw_radial_sphere(
    size: int,
    cx: float,
    cy: float,
    radius: float,
    c_light: tuple[int, int, int],
    c_mid: tuple[int, int, int],
    c_dark: tuple[int, int, int],
) -> Image.Image:
    """Renders an authentic Tango glossy sphere with offset radial highlight and upper dome gloss."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = img.load()
    # Offset highlight center upper-left like classic Tango orbs
    hx = cx - radius * 0.28
    hy = cy - radius * 0.34
    r_outer = radius + 1.5
    x0 = max(0, int(cx - r_outer))
    x1 = min(size - 1, int(cx + r_outer))
    y0 = max(0, int(cy - r_outer))
    y1 = min(size - 1, int(cy + r_outer))

    for y in range(y0, y1 + 1):
        dy = y - cy
        for x in range(x0, x1 + 1):
            dx = x - cx
            dist = math.hypot(dx, dy)
            if dist > radius + 1.0:
                continue
            # Smooth anti-aliased edge
            alpha = max(0.0, min(1.0, radius + 0.5 - dist))
            # Radial gradient from upper-left highlight
            hd = math.hypot(x - hx, y - hy) / (radius * 1.48)
            if hd < 0.52:
                col = lerp_rgb(c_light, c_mid, hd / 0.52)
            else:
                col = lerp_rgb(c_mid, c_dark, (hd - 0.52) / 0.58)
            # Soft bottom rim bounce light (classic Tango touch)
            if dy > radius * 0.35 and dist < radius * 0.92:
                bounce = ((dy / radius) - 0.35) / 0.65
                col = lerp_rgb(col, c_light, bounce * 0.22)
            px[x, y] = (*col, int(round(alpha * 255)))

    # Crisp dark outline + Tango inner light bevel ring
    draw = ImageDraw.Draw(img, "RGBA")
    ow = max(3, int(round(size * 0.015)))
    draw.ellipse(
        (cx - radius, cy - radius, cx + radius, cy + radius),
        outline=(*c_dark, 255),
        width=ow,
    )
    ir = radius - ow * 1.15
    draw.ellipse(
        (cx - ir, cy - ir, cx + ir, cy + ir),
        outline=(255, 255, 255, 130),
        width=max(2, int(round(size * 0.009))),
    )

    # Glossy curved upper dome highlight (signature Tango specular gel)
    gloss = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    gpx = gloss.load()
    gr = radius * 0.86
    for y in range(max(0, int(cy - gr)), min(size, int(cy + gr * 0.15))):
        ny = (y - (cy - gr)) / (gr * 1.05)
        for x in range(max(0, int(cx - gr)), min(size, int(cx + gr))):
            dx = (x - cx) / gr
            dy = (y - cy) / gr
            # Upper curved meniscus shape
            if dx * dx + dy * dy <= 0.96 and dy < -0.02 + 0.16 * (dx * dx):
                fade = max(0.0, 1.0 - ny * 1.05)
                a = int(round(145 * (fade ** 1.35)))
                gpx[x, y] = (255, 255, 255, a)
    img.alpha_composite(gloss)
    return img


def draw_emblem(
    canvas: Image.Image,
    kind: str,
    cx: float,
    cy: float,
    r: float,
    shadow_col: tuple[int, int, int],
) -> None:
    """Draws crisp white embossed vector format emblems inside the center Tango sphere."""

    def render_shape(draw: ImageDraw.ImageDraw, ox: float, oy: float, fg: tuple[int, int, int, int]) -> None:
        x = cx + ox
        y = cy + oy
        sw = max(3, int(round(r * 0.115)))

        if kind == "pdf_doc":
            # Stylized document with folded corner + horizontal text bars
            w, h = r * 0.88, r * 1.04
            x0, y0 = x - w * 0.5, y - h * 0.5
            x1, y1 = x + w * 0.5, y + h * 0.5
            fold = w * 0.30
            pts = [(x0, y0), (x1 - fold, y0), (x1, y0 + fold), (x1, y1), (x0, y1)]
            draw.polygon(pts, outline=fg, fill=None)
            for i in range(len(pts)):
                draw.line([pts[i], pts[(i + 1) % len(pts)]], fill=fg, width=sw, joint="curve")
            draw.line([(x1 - fold, y0), (x1 - fold, y0 + fold), (x1, y0 + fold)], fill=fg, width=max(2, sw - 1))
            # 3 crisp lines inside
            for row, frac in enumerate([0.42, 0.60, 0.78]):
                ly = y0 + h * frac
                rx = x1 - w * (0.20 if row < 2 else 0.38)
                draw.line([(x0 + w * 0.20, ly), (rx, ly)], fill=fg, width=sw)

        elif kind == "markdown":
            # Bold 'M' + downward arrow (universal Markdown symbol)
            lw = max(4, int(round(r * 0.13)))
            mx0 = x - r * 0.58
            mx1 = x + r * 0.04
            my0 = y - r * 0.42
            my1 = y + r * 0.42
            mid_x = (mx0 + mx1) * 0.5
            draw.line([(mx0, my1), (mx0, my0), (mid_x, y + r * 0.04), (mx1, my0), (mx1, my1)], fill=fg, width=lw, joint="curve")
            # Down arrow on right
            ax = x + r * 0.44
            draw.line([(ax, my0), (ax, my1 - r * 0.08)], fill=fg, width=lw)
            ah = r * 0.24
            draw.polygon(
                [(ax - ah, my1 - ah * 1.15), (ax + ah, my1 - ah * 1.15), (ax, my1 + r * 0.06)],
                fill=fg,
            )

        elif kind == "book":
            # Open book with curved pages & spine
            w, h = r * 1.14, r * 0.84
            x0, y0 = x - w * 0.5, y - h * 0.48
            x1, y1 = x + w * 0.5, y + h * 0.52
            # Left & right pages
            draw.rounded_rectangle((x0, y0, x - sw * 0.3, y1), radius=sw, outline=fg, width=sw)
            draw.rounded_rectangle((x + sw * 0.3, y0, x1, y1), radius=sw, outline=fg, width=sw)
            # Spine center line
            draw.line([(x, y0 + sw * 0.4), (x, y1 - sw * 0.2)], fill=fg, width=sw)
            # Tiny page lines on both halves
            lsw = max(2, int(round(sw * 0.72)))
            for f in (0.32, 0.54, 0.76):
                ly = y0 + h * f
                draw.line([(x0 + w * 0.11, ly), (x - w * 0.11, ly)], fill=fg, width=lsw)
                draw.line([(x + w * 0.11, ly), (x1 - w * 0.11, ly)], fill=fg, width=lsw)

        elif kind == "pages":
            # Two overlapping scanned sheets (DjVu)
            w, h = r * 0.78, r * 0.90
            dx, dy = r * 0.16, r * 0.14
            # Back page
            bx0, by0 = x - w * 0.5 - dx, y - h * 0.5 - dy
            draw.rounded_rectangle((bx0, by0, bx0 + w, by0 + h), radius=sw, outline=fg, width=sw)
            # Front page
            fx0, fy0 = x - w * 0.5 + dx, y - h * 0.5 + dy
            draw.rounded_rectangle((fx0, fy0, fx0 + w, fy0 + h), radius=sw, outline=fg, width=sw)
            for f in (0.32, 0.54, 0.74):
                ly = fy0 + h * f
                draw.line([(fx0 + w * 0.20, ly), (fx0 + w * 0.80, ly)], fill=fg, width=max(2, sw - 1))

        elif kind == "sheet":
            # Crisp structured XML/XPS sheet with header box + lines
            w, h = r * 0.88, r * 1.04
            x0, y0 = x - w * 0.5, y - h * 0.5
            x1, y1 = x + w * 0.5, y + h * 0.5
            draw.rounded_rectangle((x0, y0, x1, y1), radius=sw, outline=fg, width=sw)
            # Header accent block
            draw.rectangle((x0 + w * 0.18, y0 + h * 0.18, x1 - w * 0.18, y0 + h * 0.36), fill=fg)
            for f in (0.54, 0.70, 0.84):
                ly = y0 + h * f
                draw.line([(x0 + w * 0.18, ly), (x1 - w * 0.18, ly)], fill=fg, width=max(2, sw - 1))

        elif kind == "comic":
            # 3-panel comic page grid (CBZ / CBR)
            w, h = r * 1.04, r * 0.96
            x0, y0 = x - w * 0.5, y - h * 0.5
            x1, y1 = x + w * 0.5, y + h * 0.5
            draw.rounded_rectangle((x0, y0, x1, y1), radius=sw, outline=fg, width=sw)
            mid_y = y0 + h * 0.46
            mid_x = x0 + w * 0.46
            draw.line([(x0, mid_y), (x1, mid_y)], fill=fg, width=sw)
            draw.line([(mid_x, y0), (mid_x, mid_y)], fill=fg, width=sw)
            # Little speech bubble dot in top-left panel
            br = r * 0.11
            draw.ellipse((x0 + w * 0.13, y0 + h * 0.13, x0 + w * 0.13 + br * 2, y0 + h * 0.13 + br * 2), fill=fg)
            # Action diagonal stripe in bottom panel
            draw.line([(x0 + w * 0.18, y1 - h * 0.18), (x1 - w * 0.18, mid_y + h * 0.16)], fill=fg, width=max(2, sw - 1))

        elif kind == "ereader":
            # Handheld e-reader frame with screen + home button (MOBI / PRC)
            w, h = r * 0.84, r * 1.10
            x0, y0 = x - w * 0.5, y - h * 0.5
            x1, y1 = x + w * 0.5, y + h * 0.5
            draw.rounded_rectangle((x0, y0, x1, y1), radius=sw * 1.4, outline=fg, width=sw)
            # Screen inset
            sx0, sy0 = x0 + w * 0.16, y0 + h * 0.14
            sx1, sy1 = x1 - w * 0.16, y1 - h * 0.24
            draw.rectangle((sx0, sy0, sx1, sy1), outline=fg, width=max(2, sw - 2))
            for f in (0.30, 0.54, 0.78):
                ly = sy0 + (sy1 - sy0) * f
                draw.line([(sx0 + w * 0.10, ly), (sx1 - w * 0.10, ly)], fill=fg, width=max(2, sw - 2))
            # Home button circle
            hr = r * 0.08
            draw.ellipse((x - hr, y1 - h * 0.12 - hr, x + hr, y1 - h * 0.12 + hr), fill=fg)

        elif kind == "bezier":
            # Vector bezier curve with control handles and anchor nodes (SVG)
            p0 = (x - r * 0.44, y + r * 0.36)
            p1 = (x - r * 0.44, y - r * 0.36)
            p2 = (x + r * 0.44, y + r * 0.36)
            p3 = (x + r * 0.44, y - r * 0.36)
            # Cubic bezier polyline
            pts = []
            for step in range(25):
                t = step / 24.0
                mt = 1.0 - t
                bx = mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0]
                by = mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1]
                pts.append((bx, by))
            draw.line(pts, fill=fg, width=sw, joint="curve")
            # Anchor square nodes
            nr = r * 0.14
            for pt in (p0, p3):
                draw.rectangle((pt[0] - nr, pt[1] - nr, pt[0] + nr, pt[1] + nr), fill=fg)
            # Tangent handles
            draw.line([p0, (x - r * 0.44, y - r * 0.14)], fill=fg, width=max(2, sw - 2))
            draw.line([p3, (x + r * 0.44, y + r * 0.14)], fill=fg, width=max(2, sw - 2))
            cr = r * 0.10
            for pt in ((x - r * 0.44, y - r * 0.18), (x + r * 0.44, y + r * 0.18)):
                draw.ellipse((pt[0] - cr, pt[1] - cr, pt[0] + cr, pt[1] + cr), fill=fg)

        elif kind == "code":
            # Crisp '</>' markup symbol (HTML / HTM / XHTML)
            lw = max(4, int(round(r * 0.13)))
            # '<'
            draw.line([(x - r * 0.24, y - r * 0.32), (x - r * 0.54, y), (x - r * 0.24, y + r * 0.32)], fill=fg, width=lw, joint="curve")
            # '>'
            draw.line([(x + r * 0.24, y - r * 0.32), (x + r * 0.54, y), (x + r * 0.24, y + r * 0.32)], fill=fg, width=lw, joint="curve")
            # '/'
            draw.line([(x + r * 0.12, y - r * 0.40), (x - r * 0.12, y + r * 0.40)], fill=fg, width=lw)

        elif kind == "nib_seal":
            # EcclesiaPDF Fountain Pen Nib emblem (EXPDF annotated package)
            pts = [
                (x, y - r * 0.56),
                (x + r * 0.38, y + r * 0.08),
                (x + r * 0.22, y + r * 0.48),
                (x - r * 0.22, y + r * 0.48),
                (x - r * 0.38, y + r * 0.08),
            ]
            draw.polygon(pts, outline=fg, fill=None)
            for i in range(len(pts)):
                draw.line([pts[i], pts[(i + 1) % len(pts)]], fill=fg, width=sw, joint="curve")
            draw.line([(x, y - r * 0.52), (x, y + r * 0.04)], fill=fg, width=max(3, sw - 1))
            hr = r * 0.11
            draw.ellipse((x - hr, y - hr + r * 0.06, x + hr, y + hr + r * 0.06), fill=fg)

    # Soft recessed drop shadow + crisp white foreground (classic Tango emblem finish)
    layer = Image.new("RGBA", canvas.size, (0, 0, 0, 0))
    d = ImageDraw.Draw(layer, "RGBA")
    off = max(2.0, r * 0.06)
    render_shape(d, off * 0.5, off, (*shadow_col, 145))
    fg_col = (68, 46, 0, 255) if kind == "nib_seal" else (255, 255, 255, 255)
    render_shape(d, 0.0, 0.0, fg_col)
    canvas.alpha_composite(layer)


def render_filetype_icon_master(spec: FileTypeSpec, size: int = 512) -> Image.Image:
    """Renders a 512x512 master Tango-style filetype icon (downsampled cleanly to all ICO sizes)."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # 1. Soft Tango elliptical ground shadow beneath the paper sheet
    shadow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow, "RGBA")
    sd.ellipse(
        (int(size * 0.11), int(size * 0.87), int(size * 0.89), int(size * 0.975)),
        fill=(22, 26, 32, 115),
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(radius=size * 0.025))
    img.alpha_composite(shadow)

    # 2. Dog-eared paper sheet silhouette (classic Tango mime-type proportions)
    px0 = int(round(size * 0.15))
    py0 = int(round(size * 0.055))
    px1 = int(round(size * 0.86))
    py1 = int(round(size * 0.925))
    fold = int(round(size * 0.185))
    rad = int(round(size * 0.042))

    # Build clean polygon mask with rounded left/bottom corners + diagonal top-right dog-ear
    paper_mask = Image.new("L", (size, size), 0)
    md = ImageDraw.Draw(paper_mask)
    md.rounded_rectangle((px0, py0, px1, py1), radius=rad, fill=255)
    # Clip top-right dog-ear triangle away
    md.polygon([(px1 - fold, py0 - 2), (px1 + 2, py0 - 2), (px1 + 2, py0 + fold)], fill=0)

    # Warm Tango paper vertical gradient (#ffffff -> #f5f5f2 -> #e2e5de)
    paper_grad = draw_vertical_gradient((size, size), (px0, py0, px1, py1), (255, 255, 255), (232, 235, 229))
    paper_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    paper_layer.paste(paper_grad, (0, 0), paper_mask)
    img.alpha_composite(paper_layer)

    # Subtle paper border outline (format-tinted aluminum gray, Tango style) + inner white highlight
    outline_col = lerp_rgb((118, 122, 116), spec.c_dark, 0.38)
    border_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bd = ImageDraw.Draw(border_layer, "RGBA")
    bw = max(4, int(round(size * 0.015)))
    sheet_poly = [
        (px0 + rad, py0),
        (px1 - fold, py0),
        (px1, py0 + fold),
        (px1, py1 - rad),
        (px1 - rad, py1),
        (px0 + rad, py1),
        (px0, py1 - rad),
        (px0, py0 + rad),
    ]
    # Crisp inner white bevel first
    bd.rounded_rectangle((px0 + bw, py0 + bw, px1 - bw, py1 - bw), radius=max(2, rad - bw), outline=(255, 255, 255, 210), width=max(2, bw // 2))
    # Outer Tango contour
    bd.rounded_rectangle((px0, py0, px1, py1), radius=rad, outline=(*outline_col, 255), width=bw)
    # Clean mask clip over top-right triangle so corner border doesn't extend outside dog-ear
    clip_cut = Image.new("L", (size, size), 255)
    ccd = ImageDraw.Draw(clip_cut)
    ccd.polygon([(px1 - fold + bw // 2, py0 - bw), (px1 + bw, py0 - bw), (px1 + bw, py0 + fold - bw // 2)], fill=0)
    border_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    border_clipped.paste(border_layer, (0, 0), clip_cut)
    img.alpha_composite(border_clipped)

    # 3. Curled Tango dog-ear flap + soft shadow beneath fold
    flap_shadow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    fsd = ImageDraw.Draw(flap_shadow, "RGBA")
    fsd.polygon(
        [
            (px1 - fold + 2, py0 + fold + int(size * 0.025)),
            (px1 - 2, py0 + fold + int(size * 0.025)),
            (px1 - fold + 2, py0 + int(size * 0.03)),
        ],
        fill=(40, 46, 54, 65),
    )
    flap_shadow = flap_shadow.filter(ImageFilter.GaussianBlur(radius=size * 0.012))
    img.alpha_composite(flap_shadow)

    flap = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    fd = ImageDraw.Draw(flap, "RGBA")
    flap_pts = [(px1 - fold, py0), (px1, py0 + fold), (px1 - fold, py0 + fold)]
    fd.polygon(flap_pts, fill=(238, 240, 236, 255))
    fd.line([(px1 - fold, py0), (px1 - fold, py0 + fold), (px1, py0 + fold)], fill=(*outline_col, 255), width=max(3, bw - 1), joint="curve")
    fd.line([(px1 - fold, py0), (px1, py0 + fold)], fill=(*outline_col, 255), width=bw)
    img.alpha_composite(flap)

    # 4. Top-left mini EcclesiaPDF jewel badge (deep sapphire-navy Tango pill with crisp gold nib)
    bx0 = int(round(size * 0.065))
    by0 = int(round(size * 0.095))
    bw_box = int(round(size * 0.255))
    bh_box = int(round(size * 0.165))
    brad = int(round(size * 0.042))
    badge_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    # Shadow
    bsh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(bsh, "RGBA").rounded_rectangle(
        (bx0 + 3, by0 + 5, bx0 + bw_box + 3, by0 + bh_box + 5),
        radius=brad,
        fill=(15, 22, 38, 95),
    )
    bsh = bsh.filter(ImageFilter.GaussianBlur(radius=size * 0.009))
    img.alpha_composite(bsh)

    bmask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(bmask).rounded_rectangle((bx0, by0, bx0 + bw_box, by0 + bh_box), radius=brad, fill=255)
    bgrad = draw_vertical_gradient((size, size), (bx0, by0, bx0 + bw_box, by0 + bh_box), (48, 96, 168), (22, 46, 94))
    badge_layer.paste(bgrad, (0, 0), bmask)
    bd2 = ImageDraw.Draw(badge_layer, "RGBA")
    # Gloss strip on top half of mini badge
    bd2.rounded_rectangle(
        (bx0 + 4, by0 + 3, bx0 + bw_box - 4, by0 + bh_box // 2),
        radius=max(2, brad - 4),
        fill=(255, 255, 255, 62),
    )
    bd2.rounded_rectangle(
        (bx0, by0, bx0 + bw_box, by0 + bh_box),
        radius=brad,
        outline=(16, 34, 72, 255),
        width=max(3, int(round(size * 0.011))),
    )
    # Crisp "EP" / mini gold nib mark inside the badge
    bfont = load_bold_font(int(round(bh_box * 0.64)))
    btxt = "EP"
    tb = bd2.textbbox((0, 0), btxt, font=bfont)
    tw, th = tb[2] - tb[0], tb[3] - tb[1]
    tx = bx0 + (bw_box - tw) * 0.5 - tb[0]
    ty = by0 + (bh_box - th) * 0.5 - tb[1]
    bd2.text((tx + 1, ty + 2), btxt, font=bfont, fill=(10, 20, 44, 150))
    bd2.text((tx, ty), btxt, font=bfont, fill=(252, 232, 130, 255))
    img.alpha_composite(badge_layer)

    # 5. Center glossy Tango sphere medallion + vector emblem
    sphere_cx = size * 0.505
    sphere_cy = size * 0.425
    sphere_r = size * 0.210
    # Subtle drop shadow behind sphere
    ssh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(ssh, "RGBA").ellipse(
        (sphere_cx - sphere_r + 3, sphere_cy - sphere_r + 6, sphere_cx + sphere_r + 3, sphere_cy + sphere_r + 6),
        fill=(20, 24, 30, 82),
    )
    ssh = ssh.filter(ImageFilter.GaussianBlur(radius=size * 0.014))
    img.alpha_composite(ssh)

    sphere = draw_radial_sphere(size, sphere_cx, sphere_cy, sphere_r, spec.c_light, spec.c_mid, spec.c_dark)
    img.alpha_composite(sphere)
    draw_emblem(img, spec.emblem, sphere_cx, sphere_cy, sphere_r * 0.66, spec.c_dark)

    # 6. Bottom Tango color-coded glossy ribbon pill with high-contrast bold extension label
    rx0 = int(round(px0 + size * 0.040))
    rx1 = int(round(px1 - size * 0.040))
    ry0 = int(round(size * 0.675))
    ry1 = int(round(size * 0.880))
    rrad = int(round((ry1 - ry0) * 0.26))

    ribbon_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    rmask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(rmask).rounded_rectangle((rx0, ry0, rx1, ry1), radius=rrad, fill=255)
    # Rich saturated gradient (c_mid -> c_dark) so bold white text pops with crisp contrast;
    # for bright gold EXPDF use c_light -> c_mid with deep bronze text.
    r_top = spec.c_light if spec.label_dark_text else lerp_rgb(spec.c_mid, spec.c_light, 0.18)
    r_bot = spec.c_mid if spec.label_dark_text else lerp_rgb(spec.c_mid, spec.c_dark, 0.65)
    rgrad = draw_vertical_gradient((size, size), (rx0, ry0, rx1, ry1), r_top, r_bot)
    ribbon_layer.paste(rgrad, (0, 0), rmask)
    rd = ImageDraw.Draw(ribbon_layer, "RGBA")
    # Subtle top specular edge sheen (never washes out the text)
    rd.rounded_rectangle(
        (rx0 + 4, ry0 + 3, rx1 - 4, ry0 + int((ry1 - ry0) * 0.34)),
        radius=max(2, rrad - 4),
        fill=(255, 255, 255, 34),
    )
    rd.rounded_rectangle(
        (rx0, ry0, rx1, ry1),
        radius=rrad,
        outline=(*spec.c_dark, 255),
        width=max(3, int(round(size * 0.013))),
    )

    # Fit label text cleanly inside ribbon width
    n_chars = len(spec.label)
    base_fs = int(round((ry1 - ry0) * (0.72 if n_chars <= 3 else 0.62 if n_chars == 4 else 0.54)))
    font = load_bold_font(base_fs)
    tb = rd.textbbox((0, 0), spec.label, font=font)
    tw, th = tb[2] - tb[0], tb[3] - tb[1]
    avail_w = (rx1 - rx0) * 0.88
    if tw > avail_w:
        font = load_bold_font(int(base_fs * avail_w / tw))
        tb = rd.textbbox((0, 0), spec.label, font=font)
        tw, th = tb[2] - tb[0], tb[3] - tb[1]
    tx = rx0 + (rx1 - rx0 - tw) * 0.5 - tb[0]
    ty = ry0 + (ry1 - ry0 - th) * 0.5 - tb[1] - size * 0.004
    if spec.label_dark_text:
        rd.text((tx, ty + 2), spec.label, font=font, fill=(255, 255, 255, 135))
        rd.text((tx, ty), spec.label, font=font, fill=(58, 40, 0, 255))
    else:
        rd.text((tx + 1, ty + 3), spec.label, font=font, fill=(0, 0, 0, 145))
        rd.text((tx, ty), spec.label, font=font, fill=(255, 255, 255, 255))

    img.alpha_composite(ribbon_layer)
    return img


def encode_png_ico(master: Image.Image, sizes: tuple[int, ...] = (16, 24, 32, 48, 256)) -> bytes:
    """Packs PNG-compressed multi-resolution RGBA entries into a standards-compliant Windows .ico.

    Uses palette-indexed RGBA PNGs (256 colors via FASTOCTREE, preserving full alpha channel)
    to keep all 14 multi-size filetype icons compact (~160 KB total) while remaining razor-sharp.
    """
    png_blobs: list[tuple[int, bytes]] = []
    for sz in sizes:
        resized = master.resize((sz, sz), Image.LANCZOS)
        pal = resized.quantize(colors=256, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE)
        buf = io.BytesIO()
        pal.save(buf, format="PNG", optimize=True, compress_level=9)
        png_blobs.append((sz, buf.getvalue()))

    count = len(png_blobs)
    header = struct.pack("<HHH", 0, 1, count)
    dir_entries = bytearray()
    offset = 6 + 16 * count
    body = bytearray()
    for sz, blob in png_blobs:
        dim = 0 if sz >= 256 else sz
        dir_entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(blob), offset))
        body.extend(blob)
        offset += len(blob)
    return header + bytes(dir_entries) + bytes(body)


def build_showcase(masters: list[tuple[FileTypeSpec, Image.Image]], out_path: Path) -> None:
    """Renders a crisp light + dark Windows Explorer showcase PNG of all Tango filetype icons."""
    cols = 7
    rows = math.ceil(len(masters) / cols)
    cell_w, cell_h = 136, 152
    pad = 28
    title_h = 54
    section_h = rows * cell_h + 36
    total_w = pad * 2 + cols * cell_w
    total_h = title_h + section_h * 2 + 24

    sheet = Image.new("RGBA", (total_w, total_h), (246, 248, 251, 255))
    draw = ImageDraw.Draw(sheet, "RGBA")
    f_title = load_bold_font(22)
    f_sub = load_bold_font(14)
    f_lbl = load_bold_font(13)

    draw.text((pad, 16), "EcclesiaPDF — Tango File-Type Icons (Windows Explorer)", font=f_title, fill=(24, 30, 42, 255))

    for theme_idx, (bg_col, txt_col, sub_title) in enumerate([
        ((246, 248, 251, 255), (30, 36, 48, 255), "Light Explorer Preview (64px + 24px)"),
        ((30, 33, 40, 255), (232, 236, 244, 255), "Dark Explorer Preview (64px + 24px)"),
    ]):
        sy = title_h + theme_idx * section_h
        draw.rectangle((0, sy, total_w, sy + section_h), fill=bg_col)
        draw.text((pad, sy + 10), sub_title, font=f_sub, fill=txt_col)
        for idx, (spec, master) in enumerate(masters):
            r = idx // cols
            c = idx % cols
            cx = pad + c * cell_w + cell_w // 2
            cy = sy + 36 + r * cell_h
            ic64 = master.resize((72, 72), Image.LANCZOS)
            ic24 = master.resize((24, 24), Image.LANCZOS)
            sheet.alpha_composite(ic64, (cx - 46, cy + 8))
            sheet.alpha_composite(ic24, (cx + 30, cy + 54))
            lbl = f".{spec.key}"
            tb = draw.textbbox((0, 0), lbl, font=f_lbl)
            tw = tb[2] - tb[0]
            draw.text((cx - tw // 2, cy + 90), lbl, font=f_lbl, fill=txt_col)

    out_path.parent.mkdir(parents=True, exist_ok=True)
    sheet.convert("RGB").save(out_path, format="PNG", optimize=True)


def main() -> None:
    repo = Path(__file__).resolve().parents[2]
    out_dir = repo / "packaging" / "windows" / "filetypes"
    out_dir.mkdir(parents=True, exist_ok=True)

    masters: list[tuple[FileTypeSpec, Image.Image]] = []
    total_bytes = 0
    for spec in FILETYPES:
        master = render_filetype_icon_master(spec, size=512)
        masters.append((spec, master))
        ico_bytes = encode_png_ico(master, sizes=(16, 24, 32, 48, 256))
        ico_path = out_dir / f"{spec.key}.ico"
        ico_path.write_bytes(ico_bytes)
        total_bytes += len(ico_bytes)
        print(f"wrote {ico_path.name:12s}  {len(ico_bytes):6d} bytes")

    print(f"Total across {len(FILETYPES)} .ico files: {total_bytes / 1024:.1f} KB")

    showcase_repo = repo / "design" / "icon" / "tango-filetypes-sheet.png"
    build_showcase(masters, showcase_repo)
    print(f"wrote {showcase_repo}")


if __name__ == "__main__":
    main()
