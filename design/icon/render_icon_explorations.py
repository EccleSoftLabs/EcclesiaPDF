#!/usr/bin/env python3
"""Generates side-by-side visual design explorations for:
  1. File-type icons (PDF, DJVU, MD) in 4 Tango variants (T1-T4) + 2 GNOME Desktop Icon variants (G1-G2).
  2. 4 Main App Icon concepts for EcclesiaPDF (2 Tango style: App T1 & App T2; 2 GNOME Desktop style: App G1 & App G2).
"""

from __future__ import annotations

import math
import os
from dataclasses import dataclass
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

# Reuse exact T1 helpers from render_filetype_icons.py
from render_filetype_icons import (
    FileTypeSpec,
    draw_emblem,
    draw_radial_sphere,
    draw_vertical_gradient,
    lerp_rgb,
    load_bold_font,
    render_filetype_icon_master,
)


@dataclass(frozen=True)
class TriSpec:
    key: str
    label: str
    emblem: str
    # Tango palette
    t_light: tuple[int, int, int]
    t_mid: tuple[int, int, int]
    t_dark: tuple[int, int, int]
    # Crisp flat badge color (matching user's MD green / PDF red screenshot)
    chip_bg: tuple[int, int, int]
    # GNOME Desktop Icons palette (earthy/editorial Adwaita/GNOME tones)
    g_light: tuple[int, int, int]
    g_mid: tuple[int, int, int]
    g_dark: tuple[int, int, int]


THREE_TYPES: list[TriSpec] = [
    TriSpec(
        key="pdf",
        label="PDF",
        emblem="pdf_doc",
        t_light=(239, 41, 41),
        t_mid=(204, 0, 0),
        t_dark=(140, 0, 0),
        chip_bg=(220, 38, 38),      # Exact crisp red like screenshot's PDF chip
        g_light=(224, 62, 54),
        g_mid=(192, 28, 40),
        g_dark=(138, 22, 32),
    ),
    TriSpec(
        key="djvu",
        label="DJVU",
        emblem="pages",
        t_light=(173, 127, 168),
        t_mid=(117, 80, 123),
        t_dark=(78, 46, 86),
        chip_bg=(124, 58, 237),     # Crisp vivid purple chip for DjVu
        g_light=(154, 102, 178),
        g_mid=(114, 68, 138),
        g_dark=(76, 42, 96),
    ),
    TriSpec(
        key="md",
        label="MD",
        emblem="markdown",
        t_light=(114, 159, 207),
        t_mid=(52, 101, 164),
        t_dark=(32, 74, 135),
        chip_bg=(22, 163, 74),      # Exact crisp green like screenshot's MD chip!
        g_light=(51, 178, 118),
        g_mid=(38, 138, 92),
        g_dark=(24, 96, 62),
    ),
]


def draw_tango_paper_base(
    size: int,
    outline_tint: tuple[int, int, int],
    with_ep_badge: bool = True,
) -> tuple[Image.Image, tuple[int, int, int, int, int, int]]:
    """Draws the classic Tango dog-eared paper sheet + optional EP crest badge."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # Ground shadow
    shadow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(shadow, "RGBA").ellipse(
        (int(size * 0.11), int(size * 0.87), int(size * 0.89), int(size * 0.975)),
        fill=(22, 26, 32, 110),
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(radius=size * 0.025))
    img.alpha_composite(shadow)

    px0 = int(round(size * 0.15))
    py0 = int(round(size * 0.055))
    px1 = int(round(size * 0.86))
    py1 = int(round(size * 0.925))
    fold = int(round(size * 0.185))
    rad = int(round(size * 0.042))

    paper_mask = Image.new("L", (size, size), 0)
    md = ImageDraw.Draw(paper_mask)
    md.rounded_rectangle((px0, py0, px1, py1), radius=rad, fill=255)
    md.polygon([(px1 - fold, py0 - 2), (px1 + 2, py0 - 2), (px1 + 2, py0 + fold)], fill=0)

    paper_grad = draw_vertical_gradient((size, size), (px0, py0, px1, py1), (255, 255, 255), (233, 236, 230))
    paper_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    paper_layer.paste(paper_grad, (0, 0), paper_mask)
    img.alpha_composite(paper_layer)

    outline_col = lerp_rgb((118, 122, 116), outline_tint, 0.35)
    border_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bd = ImageDraw.Draw(border_layer, "RGBA")
    bw = max(4, int(round(size * 0.015)))
    bd.rounded_rectangle((px0 + bw, py0 + bw, px1 - bw, py1 - bw), radius=max(2, rad - bw), outline=(255, 255, 255, 210), width=max(2, bw // 2))
    bd.rounded_rectangle((px0, py0, px1, py1), radius=rad, outline=(*outline_col, 255), width=bw)
    clip_cut = Image.new("L", (size, size), 255)
    ImageDraw.Draw(clip_cut).polygon([(px1 - fold + bw // 2, py0 - bw), (px1 + bw, py0 - bw), (px1 + bw, py0 + fold - bw // 2)], fill=0)
    border_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    border_clipped.paste(border_layer, (0, 0), clip_cut)
    img.alpha_composite(border_clipped)

    # Curled dog-ear flap + shadow
    flap_shadow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(flap_shadow, "RGBA").polygon(
        [(px1 - fold + 2, py0 + fold + int(size * 0.024)), (px1 - 2, py0 + fold + int(size * 0.024)), (px1 - fold + 2, py0 + int(size * 0.03))],
        fill=(40, 46, 54, 60),
    )
    flap_shadow = flap_shadow.filter(ImageFilter.GaussianBlur(radius=size * 0.012))
    img.alpha_composite(flap_shadow)

    flap = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    fd = ImageDraw.Draw(flap, "RGBA")
    fd.polygon([(px1 - fold, py0), (px1, py0 + fold), (px1 - fold, py0 + fold)], fill=(238, 240, 236, 255))
    fd.line([(px1 - fold, py0), (px1 - fold, py0 + fold), (px1, py0 + fold)], fill=(*outline_col, 255), width=max(3, bw - 1), joint="curve")
    fd.line([(px1 - fold, py0), (px1, py0 + fold)], fill=(*outline_col, 255), width=bw)
    img.alpha_composite(flap)

    if with_ep_badge:
        bx0 = int(round(size * 0.065))
        by0 = int(round(size * 0.095))
        bw_box = int(round(size * 0.245))
        bh_box = int(round(size * 0.158))
        brad = int(round(size * 0.038))
        bsh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        ImageDraw.Draw(bsh, "RGBA").rounded_rectangle((bx0 + 3, by0 + 5, bx0 + bw_box + 3, by0 + bh_box + 5), radius=brad, fill=(15, 22, 38, 90))
        bsh = bsh.filter(ImageFilter.GaussianBlur(radius=size * 0.009))
        img.alpha_composite(bsh)

        badge_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        bmask = Image.new("L", (size, size), 0)
        ImageDraw.Draw(bmask).rounded_rectangle((bx0, by0, bx0 + bw_box, by0 + bh_box), radius=brad, fill=255)
        bgrad = draw_vertical_gradient((size, size), (bx0, by0, bx0 + bw_box, by0 + bh_box), (48, 96, 168), (22, 46, 94))
        badge_layer.paste(bgrad, (0, 0), bmask)
        bd2 = ImageDraw.Draw(badge_layer, "RGBA")
        bd2.rounded_rectangle((bx0 + 4, by0 + 3, bx0 + bw_box - 4, by0 + bh_box // 2), radius=max(2, brad - 4), fill=(255, 255, 255, 58))
        bd2.rounded_rectangle((bx0, by0, bx0 + bw_box, by0 + bh_box), radius=brad, outline=(16, 34, 72, 255), width=max(3, int(round(size * 0.011))))
        bfont = load_bold_font(int(round(bh_box * 0.64)))
        tb = bd2.textbbox((0, 0), "EP", font=bfont)
        tx = bx0 + (bw_box - (tb[2] - tb[0])) * 0.5 - tb[0]
        ty = by0 + (bh_box - (tb[3] - tb[1])) * 0.5 - tb[1]
        bd2.text((tx + 1, ty + 2), "EP", font=bfont, fill=(10, 20, 44, 150))
        bd2.text((tx, ty), "EP", font=bfont, fill=(252, 232, 130, 255))
        img.alpha_composite(badge_layer)

    return img, (px0, py0, px1, py1, fold, rad)


def draw_centered_text(
    draw: ImageDraw.ImageDraw,
    label: str,
    cx: float,
    cy: float,
    max_w: float,
    base_fs: int,
    fill: tuple[int, int, int, int],
    shadow: tuple[int, int, int, int] | None = None,
) -> None:
    font = load_bold_font(base_fs)
    tb = draw.textbbox((0, 0), label, font=font)
    tw, th = tb[2] - tb[0], tb[3] - tb[1]
    if tw > max_w:
        font = load_bold_font(max(8, int(base_fs * max_w / tw)))
        tb = draw.textbbox((0, 0), label, font=font)
        tw, th = tb[2] - tb[0], tb[3] - tb[1]
    tx = cx - tw * 0.5 - tb[0]
    ty = cy - th * 0.5 - tb[1]
    if shadow is not None:
        draw.text((tx + 1, ty + 2), label, font=font, fill=shadow)
    draw.text((tx, ty), label, font=font, fill=fill)


def add_tango_sphere(img: Image.Image, spec: TriSpec, cy_frac: float = 0.425, r_frac: float = 0.205, use_chip_hue: bool = False) -> None:
    size = img.width
    cx = size * 0.505
    cy = size * cy_frac
    r = size * r_frac
    if use_chip_hue and spec.key == "md":
        cl, cm, cd = (74, 222, 128), (22, 163, 74), (15, 108, 48)
    else:
        cl, cm, cd = spec.t_light, spec.t_mid, spec.t_dark

    ssh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(ssh, "RGBA").ellipse((cx - r + 3, cy - r + 6, cx + r + 3, cy + r + 6), fill=(20, 24, 30, 78))
    ssh = ssh.filter(ImageFilter.GaussianBlur(radius=size * 0.014))
    img.alpha_composite(ssh)

    img.alpha_composite(draw_radial_sphere(size, cx, cy, r, cl, cm, cd))
    draw_emblem(img, spec.emblem, cx, cy, r * 0.66, cd)


# --- FILE-TYPE VARIANTS ---

def render_tango_t1(spec: TriSpec, size: int = 512) -> Image.Image:
    ft = FileTypeSpec(spec.key, spec.label, spec.emblem, spec.t_light, spec.t_mid, spec.t_dark)
    return render_filetype_icon_master(ft, size=size)


def render_tango_t2_flat_chip(spec: TriSpec, size: int = 512) -> Image.Image:
    """T2: Tango sheet + glossy center orb + FLAT crisp rounded chip matching screenshot's MD/PDF pills."""
    img, (px0, py0, px1, py1, _fold, _rad) = draw_tango_paper_base(size, spec.chip_bg, with_ep_badge=True)
    add_tango_sphere(img, spec, cy_frac=0.415, r_frac=0.205, use_chip_hue=True)

    # Flat crisp rounded-rect badge (ZERO 3D gloss, ZERO heavy outline — exact look of user's screenshot!)
    rx0 = int(round(px0 + size * 0.065))
    rx1 = int(round(px1 - size * 0.065))
    ry0 = int(round(size * 0.675))
    ry1 = int(round(size * 0.870))
    rrad = int(round((ry1 - ry0) * 0.22))
    layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer, "RGBA")
    d.rounded_rectangle((rx0, ry0, rx1, ry1), radius=rrad, fill=(*spec.chip_bg, 255))
    n = len(spec.label)
    fs = int(round((ry1 - ry0) * (0.68 if n <= 3 else 0.58)))
    draw_centered_text(d, spec.label, (rx0 + rx1) * 0.5, (ry0 + ry1) * 0.5 - 1, (rx1 - rx0) * 0.86, fs, (255, 255, 255, 255))
    img.alpha_composite(layer)
    return img


def render_tango_t3_flush_band(spec: TriSpec, size: int = 512) -> Image.Image:
    """T3: Tango sheet + glossy center orb + full-width FLUSH flat matte color footer band integrated into the sheet."""
    img, (px0, py0, px1, py1, _fold, rad) = draw_tango_paper_base(size, spec.chip_bg, with_ep_badge=True)
    add_tango_sphere(img, spec, cy_frac=0.405, r_frac=0.205, use_chip_hue=True)

    # Flush bottom strip clipped cleanly to the paper sheet's rounded bottom corners
    band_top = int(round(size * 0.695))
    bw = max(4, int(round(size * 0.015)))
    sheet_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(sheet_mask).rounded_rectangle((px0 + bw // 2, py0 + bw // 2, px1 - bw // 2, py1 - bw // 2), radius=max(2, rad - bw // 2), fill=255)
    # Only keep pixels >= band_top
    band_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(band_mask).rectangle((px0, band_top, px1, py1), fill=255)
    # Intersect masks
    combined = Image.new("L", (size, size), 0)
    combined.paste(sheet_mask, (0, 0), band_mask)

    band_fill = Image.new("RGBA", (size, size), (*spec.chip_bg, 255))
    band_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    band_layer.paste(band_fill, (0, 0), combined)
    d = ImageDraw.Draw(band_layer, "RGBA")
    # Crisp thin dark top divider along band seam
    d.line([(px0 + bw, band_top), (px1 - bw, band_top)], fill=(0, 0, 0, 48), width=max(2, bw // 2))
    n = len(spec.label)
    fs = int(round((py1 - band_top) * (0.64 if n <= 3 else 0.56)))
    draw_centered_text(d, spec.label, (px0 + px1) * 0.5, (band_top + py1) * 0.5 - 1, (px1 - px0) * 0.84, fs, (255, 255, 255, 255))
    img.alpha_composite(band_layer)
    return img


def render_tango_t4_clean_ink(spec: TriSpec, size: int = 512) -> Image.Image:
    """T4: Tango sheet + glossy center orb + clean bold format-colored printed typography directly on paper (no box)."""
    img, (px0, py0, px1, py1, _fold, _rad) = draw_tango_paper_base(size, spec.chip_bg, with_ep_badge=True)
    add_tango_sphere(img, spec, cy_frac=0.425, r_frac=0.215, use_chip_hue=True)

    layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer, "RGBA")
    ink_col = lerp_rgb(spec.chip_bg, (0, 0, 0), 0.14)
    n = len(spec.label)
    fs = int(round(size * (0.145 if n <= 3 else 0.125)))
    draw_centered_text(d, spec.label, (px0 + px1) * 0.5, size * 0.785, (px1 - px0) * 0.84, fs, (*ink_col, 255))
    img.alpha_composite(layer)
    return img


def draw_gnome_paper_base(size: int) -> tuple[Image.Image, tuple[int, int, int, int, int, int]]:
    """Authentic GNOME Desktop Icons (gnome-icon-theme / Adwaita) tactile matte layered paper sheet."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    px0 = int(round(size * 0.16))
    py0 = int(round(size * 0.06))
    px1 = int(round(size * 0.85))
    py1 = int(round(size * 0.91))
    fold = int(round(size * 0.18))
    rad = int(round(size * 0.045))
    lip = int(round(size * 0.026))  # Tactile GNOME bottom paper thickness edge

    # Clean soft GNOME drop shadow
    sh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(sh, "RGBA").rounded_rectangle((px0 + 2, py0 + int(size * 0.03), px1 + 2, py1 + lip + int(size * 0.025)), radius=rad, fill=(24, 24, 28, 72))
    sh = sh.filter(ImageFilter.GaussianBlur(radius=size * 0.022))
    img.alpha_composite(sh)

    # Bottom 3D tactile paper-edge lip (classic GNOME / Adwaita HIG layering)
    lip_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(lip_mask).rounded_rectangle((px0, py0 + lip, px1, py1 + lip), radius=rad, fill=255)
    ImageDraw.Draw(lip_mask).polygon([(px1 - fold, py0), (px1 + 2, py0), (px1 + 2, py0 + fold + lip)], fill=0)
    lip_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    lip_layer.paste(Image.new("RGBA", (size, size), (178, 176, 171, 255)), (0, 0), lip_mask)
    img.alpha_composite(lip_layer)

    # Main warm matte paper face (#fcfcfa -> #f0efeb)
    paper_mask = Image.new("L", (size, size), 0)
    md = ImageDraw.Draw(paper_mask)
    md.rounded_rectangle((px0, py0, px1, py1), radius=rad, fill=255)
    md.polygon([(px1 - fold, py0 - 2), (px1 + 2, py0 - 2), (px1 + 2, py0 + fold)], fill=0)
    pgrad = draw_vertical_gradient((size, size), (px0, py0, px1, py1), (252, 252, 250), (240, 239, 234))
    paper = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    paper.paste(pgrad, (0, 0), paper_mask)
    img.alpha_composite(paper)

    # Subtle matte border (classic GNOME neutral #b8b6b0)
    bw = max(3, int(round(size * 0.011)))
    border = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(border, "RGBA").rounded_rectangle((px0, py0, px1, py1 + lip), radius=rad, outline=(154, 152, 146, 255), width=bw)
    cut = Image.new("L", (size, size), 255)
    ImageDraw.Draw(cut).polygon([(px1 - fold + bw, py0 - bw), (px1 + bw, py0 - bw), (px1 + bw, py0 + fold - bw)], fill=0)
    bc = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bc.paste(border, (0, 0), cut)
    img.alpha_composite(bc)

    # Soft realistic GNOME curled corner fold (matte warm gray with soft cast shadow)
    fsh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(fsh, "RGBA").polygon([(px1 - fold, py0 + fold + int(size * 0.025)), (px1, py0 + fold + int(size * 0.025)), (px1 - fold, py0 + int(size * 0.04))], fill=(30, 30, 34, 48))
    fsh = fsh.filter(ImageFilter.GaussianBlur(radius=size * 0.014))
    img.alpha_composite(fsh)

    flap = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    fd = ImageDraw.Draw(flap, "RGBA")
    flap_pts = [(px1 - fold, py0), (px1, py0 + fold), (px1 - fold, py0 + fold)]
    fd.polygon(flap_pts, fill=(222, 221, 218, 255))
    fd.line([(px1 - fold, py0), (px1 - fold, py0 + fold), (px1, py0 + fold)], fill=(154, 152, 146, 255), width=bw, joint="curve")
    fd.line([(px1 - fold, py0), (px1, py0 + fold)], fill=(154, 152, 146, 255), width=bw)
    img.alpha_composite(flap)

    return img, (px0, py0, px1, py1, fold, rad)


def render_gnome_g1_chip(spec: TriSpec, size: int = 512) -> Image.Image:
    """GNOME G1: Authentic GNOME Desktop Icons document sheet with soft ruled text lines,
    flat editorial emblem medallion, and crisp flat chip at the bottom (matching user's screenshot)."""
    img, (px0, py0, px1, py1, fold, _rad) = draw_gnome_paper_base(size)
    d = ImageDraw.Draw(img, "RGBA")

    # Subtle GNOME horizontal ruled document lines in the background (classic x-office-document)
    lw = max(4, int(round(size * 0.018)))
    for i, frac in enumerate([0.19, 0.27, 0.35, 0.43, 0.51, 0.59]):
        ly = int(round(size * frac))
        rx = px1 - fold - int(size * 0.03) if i < 2 else px1 - int(size * 0.09)
        d.rounded_rectangle((px0 + int(size * 0.08), ly, rx, ly + lw), radius=lw // 2, fill=(214, 212, 206, 255))

    # Crisp flat GNOME tactile emblem disc (subtle vertical matte gradient, ZERO glossy gel)
    cx = size * 0.505
    cy = size * 0.425
    r = size * 0.195
    # Subtle drop shadow
    sh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(sh, "RGBA").ellipse((cx - r, cy - r + 4, cx + r, cy + r + 4), fill=(20, 22, 28, 52))
    sh = sh.filter(ImageFilter.GaussianBlur(radius=size * 0.012))
    img.alpha_composite(sh)

    disc_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(disc_mask).ellipse((cx - r, cy - r, cx + r, cy + r), fill=255)
    disc_grad = draw_vertical_gradient((size, size), (int(cx - r), int(cy - r), int(cx + r), int(cy + r)), spec.g_light, spec.g_mid)
    disc = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    disc.paste(disc_grad, (0, 0), disc_mask)
    img.alpha_composite(disc)
    draw_emblem(img, spec.emblem, cx, cy, r * 0.66, spec.g_dark)

    # Crisp flat rounded chip badge at bottom (matches user's MD/PDF pill)
    rx0 = int(round(px0 + size * 0.065))
    rx1 = int(round(px1 - size * 0.065))
    ry0 = int(round(size * 0.675))
    ry1 = int(round(size * 0.855))
    rrad = int(round((ry1 - ry0) * 0.22))
    badge = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bd = ImageDraw.Draw(badge, "RGBA")
    bd.rounded_rectangle((rx0, ry0, rx1, ry1), radius=rrad, fill=(*spec.chip_bg, 255))
    n = len(spec.label)
    fs = int(round((ry1 - ry0) * (0.68 if n <= 3 else 0.58)))
    draw_centered_text(bd, spec.label, (rx0 + rx1) * 0.5, (ry0 + ry1) * 0.5 - 1, (rx1 - rx0) * 0.86, fs, (255, 255, 255, 255))
    img.alpha_composite(badge)
    return img


def render_gnome_g2_editorial(spec: TriSpec, size: int = 512) -> Image.Image:
    """GNOME G2: Clean GNOME Desktop Icons document with colored left accent bookmark stripe,
    editorial vector symbol, and flush flat matte color footer band."""
    img, (px0, py0, px1, py1, fold, rad) = draw_gnome_paper_base(size)
    bw = max(3, int(round(size * 0.011)))

    # Subtle colored header accent bar along top-left
    d = ImageDraw.Draw(img, "RGBA")
    d.rounded_rectangle((px0 + int(size * 0.08), py0 + int(size * 0.095), px0 + int(size * 0.34), py0 + int(size * 0.14)), radius=6, fill=(*spec.g_mid, 255))
    # Clean flat editorial lines
    lw = max(4, int(round(size * 0.017)))
    for i, frac in enumerate([0.24, 0.31, 0.38]):
        ly = int(round(size * frac))
        rx = px1 - fold - int(size * 0.04) if i == 0 else px1 - int(size * 0.09)
        d.rounded_rectangle((px0 + int(size * 0.08), ly, rx, ly + lw), radius=lw // 2, fill=(208, 206, 200, 255))

    # Crisp centered flat vector emblem box (clean GNOME rounded square tile)
    box_s = size * 0.25
    bx0 = size * 0.505 - box_s * 0.5
    by0 = size * 0.405
    d.rounded_rectangle((bx0, by0, bx0 + box_s, by0 + box_s), radius=int(box_s * 0.20), fill=(*spec.g_mid, 255))
    draw_emblem(img, spec.emblem, bx0 + box_s * 0.5, by0 + box_s * 0.5, box_s * 0.44, spec.g_dark)

    # Flush matte bottom footer band cleanly clipped inside paper sheet
    band_top = int(round(size * 0.695))
    sheet_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(sheet_mask).rounded_rectangle((px0 + bw // 2, py0 + bw // 2, px1 - bw // 2, py1 - bw // 2), radius=max(2, rad - bw // 2), fill=255)
    band_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(band_mask).rectangle((px0, band_top, px1, py1), fill=255)
    combined = Image.new("L", (size, size), 0)
    combined.paste(sheet_mask, (0, 0), band_mask)

    band_grad = draw_vertical_gradient((size, size), (px0, band_top, px1, py1), spec.g_light, spec.g_mid)
    band_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    band_layer.paste(band_grad, (0, 0), combined)
    bd = ImageDraw.Draw(band_layer, "RGBA")
    n = len(spec.label)
    fs = int(round((py1 - band_top) * (0.64 if n <= 3 else 0.56)))
    draw_centered_text(bd, spec.label, (px0 + px1) * 0.5, (band_top + py1) * 0.5 - 1, (px1 - px0) * 0.84, fs, (255, 255, 255, 255))
    img.alpha_composite(band_layer)
    return img


# --- 4 NEW MAIN APP ICON DESIGNS (2 TANGO + 2 GNOME) ---

def draw_nib_mark(draw: ImageDraw.ImageDraw, cx: float, cy: float, scale: float, fill_main: tuple[int, int, int, int], stroke: tuple[int, int, int, int], slit: tuple[int, int, int, int]) -> None:
    """Draws EcclesiaPDF's signature fountain-pen nib silhouette."""
    pts = [
        (cx, cy - scale * 0.95),
        (cx + scale * 0.56, cy + scale * 0.08),
        (cx + scale * 0.34, cy + scale * 0.68),
        (cx - scale * 0.34, cy + scale * 0.68),
        (cx - scale * 0.56, cy + scale * 0.08),
    ]
    sw = max(3, int(round(scale * 0.085)))
    draw.polygon(pts, fill=fill_main, outline=stroke)
    for i in range(len(pts)):
        draw.line([pts[i], pts[(i + 1) % len(pts)]], fill=stroke, width=sw, joint="curve")
    # Nib collar bar
    draw.rounded_rectangle((cx - scale * 0.40, cy + scale * 0.66, cx + scale * 0.40, cy + scale * 0.88), radius=max(3, int(scale * 0.08)), fill=fill_main, outline=stroke, width=sw)
    # Center slit & breather hole
    draw.line([(cx, cy - scale * 0.86), (cx, cy + scale * 0.14)], fill=slit, width=max(3, int(round(scale * 0.075))))
    hr = scale * 0.135
    draw.ellipse((cx - hr, cy + scale * 0.12 - hr, cx + hr, cy + scale * 0.12 + hr), fill=slit)


def render_app_tango_1_folio(size: int = 512) -> Image.Image:
    """App T1 (Tango Style): Glossy Tango Sapphire Hardcover Folio with warm cream page edges,
    scarlet silk bookmark ribbon, and gleaming Tango butter-gold nib + leaf emblem."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # Tango elliptical ground shadow
    sh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(sh, "RGBA").ellipse((int(size * 0.10), int(size * 0.84), int(size * 0.90), int(size * 0.97)), fill=(16, 20, 28, 125))
    sh = sh.filter(ImageFilter.GaussianBlur(radius=size * 0.026))
    img.alpha_composite(sh)

    # Scarlet silk ribbon tail hanging beneath bottom-right of folio
    rib = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    rd = ImageDraw.Draw(rib, "RGBA")
    rx0, rx1 = int(size * 0.65), int(size * 0.77)
    ry0, ry1 = int(size * 0.76), int(size * 0.94)
    rd.polygon([(rx0, ry0), (rx1, ry0), (rx1, ry1), ((rx0 + rx1) // 2, ry1 - int(size * 0.045)), (rx0, ry1)], fill=(204, 0, 0, 255), outline=(124, 0, 0, 255))
    rd.line([(rx0, ry0), (rx0, ry1), ((rx0 + rx1) // 2, ry1 - int(size * 0.045)), (rx1, ry1), (rx1, ry0)], fill=(124, 0, 0, 255), width=max(3, size // 96))
    img.alpha_composite(rib)

    # Book coordinates
    bx0, by0 = int(size * 0.14), int(size * 0.07)
    bx1, by1 = int(size * 0.85), int(size * 0.88)
    rad = int(size * 0.055)
    bw = max(4, int(size * 0.016))

    # Back cover + cream page block at bottom & right
    back = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bd = ImageDraw.Draw(back, "RGBA")
    bd.rounded_rectangle((bx0 + int(size * 0.02), by0 + int(size * 0.03), bx1 + int(size * 0.02), by1 + int(size * 0.03)), radius=rad, fill=(26, 52, 96, 255), outline=(14, 30, 62, 255), width=bw)
    # Warm parchment page edges peeking along bottom & right
    bd.rounded_rectangle((bx0 + int(size * 0.05), by1 - int(size * 0.07), bx1, by1 + int(size * 0.015)), radius=int(rad * 0.55), fill=(248, 245, 232, 255), outline=(162, 156, 138, 255), width=max(2, bw // 2))
    # Subtle page edge horizontal lines
    for off in (0.025, 0.045):
        ly = by1 - int(size * off)
        bd.line([(bx0 + int(size * 0.08), ly), (bx1 - int(size * 0.02), ly)], fill=(208, 202, 184, 255), width=2)
    img.alpha_composite(back)

    # Front glossy Tango sapphire cover
    fy1 = by1 - int(size * 0.065)
    cmask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(cmask).rounded_rectangle((bx0, by0, bx1, fy1), radius=rad, fill=255)
    cgrad = draw_vertical_gradient((size, size), (bx0, by0, bx1, fy1), (114, 159, 207), (32, 74, 135))
    cover = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    cover.paste(cgrad, (0, 0), cmask)

    # Spine crease gradient on left edge
    sp_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(sp_mask).rounded_rectangle((bx0, by0, bx0 + int(size * 0.115), fy1), radius=rad, fill=255)
    sp = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    sp.paste(Image.new("RGBA", (size, size), (18, 42, 86, 150)), (0, 0), sp_mask)
    cover.alpha_composite(sp)

    # Signature Tango curved upper glossy sheen across cover
    gloss = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    gd = ImageDraw.Draw(gloss, "RGBA")
    gd.pieslice((bx0 - int(size * 0.15), by0 - int(size * 0.20), bx1 + int(size * 0.15), by0 + int(size * 0.56)), start=0, end=180, fill=(255, 255, 255, 58))
    gloss_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    gloss_clipped.paste(gloss, (0, 0), cmask)
    cover.alpha_composite(gloss_clipped)

    cd = ImageDraw.Draw(cover, "RGBA")
    # Inner white bevel + dark Tango border
    cd.rounded_rectangle((bx0 + bw, by0 + bw, bx1 - bw, fy1 - bw), radius=max(4, rad - bw), outline=(196, 222, 248, 175), width=max(2, bw // 2))
    cd.line([(bx0 + int(size * 0.115), by0 + bw), (bx0 + int(size * 0.115), fy1 - bw)], fill=(18, 40, 78, 180), width=max(3, bw // 2))
    cd.line([(bx0 + int(size * 0.123), by0 + bw), (bx0 + int(size * 0.123), fy1 - bw)], fill=(185, 214, 245, 110), width=2)
    cd.rounded_rectangle((bx0, by0, bx1, fy1), radius=rad, outline=(20, 44, 84, 255), width=bw)
    img.alpha_composite(cover)

    # Center gleaming Tango gold medallion + fountain pen nib
    ncx = size * 0.545
    ncy = (by0 + fy1) * 0.50
    nr = size * 0.215
    # Recessed dark halo
    nh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(nh, "RGBA").ellipse((ncx - nr, ncy - nr + 5, ncx + nr, ncy + nr + 5), fill=(10, 22, 48, 110))
    nh = nh.filter(ImageFilter.GaussianBlur(radius=size * 0.014))
    img.alpha_composite(nh)
    img.alpha_composite(draw_radial_sphere(size, ncx, ncy, nr, (252, 233, 79), (237, 196, 20), (168, 122, 0)))

    # Crisp dark-navy nib inside the gold orb
    nib_layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    nd = ImageDraw.Draw(nib_layer, "RGBA")
    draw_nib_mark(nd, ncx, ncy + size * 0.005, nr * 0.62, (255, 252, 240, 255), (28, 52, 98, 255), (28, 52, 98, 255))
    img.alpha_composite(nib_layer)
    return img


def render_app_tango_2_reader_pen(size: int = 512) -> Image.Image:
    """App T2 (Tango Style): Classic Tango open/curled document sheet with scarlet PDF accent bar,
    crisp lines, and a gleaming diagonal Tango fountain pen writing across the page."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # Tango base sheet without EP badge (larger full-bleed hero page)
    sh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(sh, "RGBA").ellipse((int(size * 0.08), int(size * 0.85), int(size * 0.90), int(size * 0.97)), fill=(20, 24, 32, 120))
    sh = sh.filter(ImageFilter.GaussianBlur(radius=size * 0.026))
    img.alpha_composite(sh)

    px0, py0 = int(size * 0.11), int(size * 0.07)
    px1, py1 = int(size * 0.80), int(size * 0.91)
    fold = int(size * 0.175)
    rad = int(size * 0.045)
    bw = max(4, int(size * 0.015))

    pmask = Image.new("L", (size, size), 0)
    md = ImageDraw.Draw(pmask)
    md.rounded_rectangle((px0, py0, px1, py1), radius=rad, fill=255)
    md.polygon([(px1 - fold, py0 - 2), (px1 + 2, py0 - 2), (px1 + 2, py0 + fold)], fill=0)
    pgrad = draw_vertical_gradient((size, size), (px0, py0, px1, py1), (255, 254, 249), (235, 232, 222))
    page = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    page.paste(pgrad, (0, 0), pmask)

    pd = ImageDraw.Draw(page, "RGBA")
    # Crimson Tango top header accent bar + scarlet bookmark notch
    pd.rounded_rectangle((px0 + int(size * 0.07), py0 + int(size * 0.095), px0 + int(size * 0.42), py0 + int(size * 0.17)), radius=10, fill=(204, 0, 0, 255))
    draw_centered_text(pd, "PDF", px0 + int(size * 0.245), py0 + int(size * 0.132), int(size * 0.30), int(size * 0.062), (255, 255, 255, 255))

    # Crisp ruled text lines + golden highlight stripe (EcclesiaPDF annotation!)
    hl_y = py0 + int(size * 0.37)
    pd.rounded_rectangle((px0 + int(size * 0.065), hl_y - 6, px1 - int(size * 0.075), hl_y + int(size * 0.055)), radius=8, fill=(252, 233, 79, 185))
    lw = max(5, int(size * 0.022))
    for i, frac in enumerate([0.27, 0.375, 0.48, 0.585, 0.69, 0.785]):
        ly = py0 + int(size * frac)
        rx = px1 - int(size * (0.09 if i != 5 else 0.26))
        pd.rounded_rectangle((px0 + int(size * 0.08), ly, rx, ly + lw), radius=lw // 2, fill=(138, 144, 152, 255))

    # Inner white highlight + Tango outline
    pd.rounded_rectangle((px0 + bw, py0 + bw, px1 - bw, py1 - bw), radius=max(3, rad - bw), outline=(255, 255, 255, 220), width=max(2, bw // 2))
    border = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(border, "RGBA").rounded_rectangle((px0, py0, px1, py1), radius=rad, outline=(114, 118, 112, 255), width=bw)
    cut = Image.new("L", (size, size), 255)
    ImageDraw.Draw(cut).polygon([(px1 - fold + bw // 2, py0 - bw), (px1 + bw, py0 - bw), (px1 + bw, py0 + fold - bw // 2)], fill=0)
    border_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    border_clipped.paste(border, (0, 0), cut)
    page.alpha_composite(border_clipped)
    img.alpha_composite(page)

    # Curled dog-ear flap
    fd = ImageDraw.Draw(img, "RGBA")
    fd.polygon([(px1 - fold, py0), (px1, py0 + fold), (px1 - fold, py0 + fold)], fill=(238, 236, 228, 255))
    fd.line([(px1 - fold, py0), (px1 - fold, py0 + fold), (px1, py0 + fold)], fill=(114, 118, 112, 255), width=bw, joint="curve")
    fd.line([(px1 - fold, py0), (px1, py0 + fold)], fill=(114, 118, 112, 255), width=bw)

    # Gleaming diagonal Tango Fountain Pen (classic Tango accessories-text-editor silhouette!)
    pen_canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    pcx, pcy = size * 0.5, size * 0.5
    pw = int(size * 0.13)
    ph = int(size * 0.64)
    x0, y0 = int(pcx - pw // 2), int(pcy - ph // 2)
    x1, y1 = int(pcx + pw // 2), int(pcy + ph // 2)

    # Pen barrel (glossy Tango sapphire-navy)
    pm = Image.new("L", (size, size), 0)
    ImageDraw.Draw(pm).rounded_rectangle((x0, y0, x1, y1 - int(ph * 0.24)), radius=pw // 3, fill=255)
    pbg = draw_vertical_gradient((size, size), (x0, y0, x1, y1), (114, 159, 207), (24, 58, 114))
    pen_canvas.paste(pbg, (0, 0), pm)
    pd2 = ImageDraw.Draw(pen_canvas, "RGBA")
    # Specular glossy strip down left side of barrel
    pd2.rounded_rectangle((x0 + int(pw * 0.18), y0 + 10, x0 + int(pw * 0.36), y1 - int(ph * 0.28)), radius=6, fill=(255, 255, 255, 140))
    # Gold collar ring
    ring_y0 = y1 - int(ph * 0.27)
    ring_y1 = y1 - int(ph * 0.21)
    pd2.rectangle((x0 - 2, ring_y0, x1 + 2, ring_y1), fill=(237, 196, 20, 255), outline=(124, 92, 0, 255), width=3)
    # Gold fountain nib tip pointing down
    nib_pts = [(x0 + 4, ring_y1), (x1 - 4, ring_y1), (pcx + pw * 0.34, y1 - int(ph * 0.09)), (pcx, y1 + int(ph * 0.04)), (pcx - pw * 0.34, y1 - int(ph * 0.09))]
    pd2.polygon(nib_pts, fill=(252, 233, 79, 255), outline=(124, 92, 0, 255))
    for i in range(len(nib_pts)):
        pd2.line([nib_pts[i], nib_pts[(i + 1) % len(nib_pts)]], fill=(124, 92, 0, 255), width=4)
    pd2.line([(pcx, y1 + int(ph * 0.02)), (pcx, y1 - int(ph * 0.12))], fill=(72, 52, 0, 255), width=4)
    pd2.ellipse((pcx - 6, y1 - int(ph * 0.13) - 6, pcx + 6, y1 - int(ph * 0.13) + 6), fill=(72, 52, 0, 255))
    # Barrel outline
    pd2.rounded_rectangle((x0, y0, x1, ring_y0), radius=pw // 3, outline=(18, 40, 82, 255), width=4)

    # Rotate pen 38 degrees and composite with drop shadow on lower-right
    rot_pen = pen_canvas.rotate(-36, resample=Image.BICUBIC)
    pen_sh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    alpha_mask = rot_pen.getchannel("A")
    pen_sh.paste((15, 22, 36, 105), (0, 0), alpha_mask)
    pen_sh = pen_sh.filter(ImageFilter.GaussianBlur(radius=size * 0.018))
    img.alpha_composite(pen_sh, (int(size * 0.15), int(size * 0.12)))
    img.alpha_composite(rot_pen, (int(size * 0.13), int(size * 0.09)))
    return img


def render_app_gnome_1_tactile_folio(size: int = 512) -> Image.Image:
    """App G1 (GNOME Desktop Icon Style): Tactile Adwaita/GNOME upright layered indigo book
    with realistic cream page thickness lip, crimson silk ribbon, and matte satin-brass nib crest."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    bx0, by0 = int(size * 0.15), int(size * 0.07)
    bx1, by1 = int(size * 0.85), int(size * 0.87)
    rad = int(size * 0.065)
    lip = int(size * 0.052)

    # Soft GNOME elevation shadow
    sh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(sh, "RGBA").rounded_rectangle((bx0 + 2, by0 + int(size * 0.04), bx1 + 2, by1 + lip + int(size * 0.02)), radius=rad, fill=(18, 22, 32, 85))
    sh = sh.filter(ImageFilter.GaussianBlur(radius=size * 0.025))
    img.alpha_composite(sh)

    # Back hardcover base (tactile Adwaita 3D thickness)
    d = ImageDraw.Draw(img, "RGBA")
    d.rounded_rectangle((bx0, by0 + lip, bx1, by1 + lip), radius=rad, fill=(22, 52, 102, 255))
    # Warm ivory paper-stack block tucked cleanly between covers
    d.rounded_rectangle((bx0 + int(size * 0.055), by1 - int(size * 0.04), bx1 - int(size * 0.025), by1 + lip - int(size * 0.012)), radius=int(rad * 0.35), fill=(246, 245, 240, 255))
    d.line([(bx0 + int(size * 0.07), by1 + int(lip * 0.42)), (bx1 - int(size * 0.035), by1 + int(lip * 0.42))], fill=(214, 212, 204, 255), width=3)

    # Scarlet GNOME bookmark ribbon tucked at bottom-right
    rx0, rx1 = int(size * 0.64), int(size * 0.76)
    ry0, ry1 = by1 - int(size * 0.01), int(size * 0.965)
    d.polygon([(rx0, ry0), (rx1, ry0), (rx1, ry1), ((rx0 + rx1) // 2, ry1 - int(size * 0.04)), (rx0, ry1)], fill=(224, 27, 36, 255))

    # Front matte GNOME cover (Adwaita Blue 4 -> Blue 5 vertical satin gradient — ZERO shiny plastic!)
    cmask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(cmask).rounded_rectangle((bx0, by0, bx1, by1), radius=rad, fill=255)
    cgrad = draw_vertical_gradient((size, size), (bx0, by0, bx1, by1), (53, 132, 228), (28, 113, 216))
    cover = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    cover.paste(cgrad, (0, 0), cmask)

    # Tactile darker left book-binding spine strip
    sp_mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(sp_mask).rounded_rectangle((bx0, by0, bx0 + int(size * 0.125), by1), radius=rad, fill=255)
    # Square off right edge of spine strip
    ImageDraw.Draw(sp_mask).rectangle((bx0 + int(size * 0.06), by0, bx0 + int(size * 0.125), by1), fill=255)
    spine_final = Image.new("L", (size, size), 0)
    spine_final.paste(sp_mask, (0, 0), cmask)
    sp = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    sp.paste(Image.new("RGBA", (size, size), (22, 66, 138, 255)), (0, 0), spine_final)
    cover.alpha_composite(sp)

    # Crisp 2px top inner highlight (classic Adwaita tactile rim)
    cd = ImageDraw.Draw(cover, "RGBA")
    cd.line([(bx0 + int(size * 0.125), by0), (bx0 + int(size * 0.125), by1)], fill=(16, 48, 102, 160), width=4)
    cd.line([(bx0 + int(size * 0.133), by0), (bx0 + int(size * 0.133), by1)], fill=(160, 208, 255, 95), width=3)
    img.alpha_composite(cover)

    # Centered matte gold/ivory geometric nib + open page crest (clean GNOME iconography!)
    ncx = size * 0.555
    ncy = (by0 + by1) * 0.48
    nr = size * 0.21
    # Subtle soft recessed badge circle (Adwaita Blue 5)
    bd = ImageDraw.Draw(img, "RGBA")
    bd.ellipse((ncx - nr, ncy - nr, ncx + nr, ncy + nr), fill=(26, 95, 180, 255))
    bd.ellipse((ncx - nr, ncy - nr, ncx + nr, ncy + nr), outline=(153, 193, 241, 140), width=4)
    # Matte satin-gold nib mark (Adwaita Yellow 3/4)
    draw_nib_mark(bd, ncx, ncy + size * 0.008, nr * 0.64, (248, 228, 92, 255), (229, 165, 10, 255), (26, 95, 180, 255))
    return img


def render_app_gnome_2_open_reader(size: int = 512) -> Image.Image:
    """App G2 (GNOME Desktop Icon Style): Tactile GNOME open-book / document reader spread
    (inspired by GNOME Papers / Evince / Foliate) with scarlet header, golden highlight, and matte nib."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    bx0, by0 = int(size * 0.08), int(size * 0.14)
    bx1, by1 = int(size * 0.92), int(size * 0.84)
    rad = int(size * 0.055)
    lip = int(size * 0.042)

    # Soft GNOME shadow
    sh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(sh, "RGBA").rounded_rectangle((bx0 + 2, by0 + int(size * 0.03), bx1 + 2, by1 + lip + int(size * 0.025)), radius=rad, fill=(20, 22, 28, 80))
    sh = sh.filter(ImageFilter.GaussianBlur(radius=size * 0.024))
    img.alpha_composite(sh)

    # Outer deep-slate/crimson GNOME book binding frame (tactile bottom lip)
    d = ImageDraw.Draw(img, "RGBA")
    d.rounded_rectangle((bx0, by0 + lip, bx1, by1 + lip), radius=rad, fill=(94, 24, 34, 255))
    d.rounded_rectangle((bx0, by0, bx1, by1), radius=rad, fill=(165, 29, 45, 255))

    # Inner left & right warm matte ivory pages
    pad = int(size * 0.036)
    mid = size // 2
    p_rad = int(size * 0.026)
    # Page stack depth under both pages
    d.rounded_rectangle((bx0 + pad, by0 + pad + 10, mid - 3, by1 - pad + 10), radius=p_rad, fill=(214, 212, 206, 255))
    d.rounded_rectangle((mid + 3, by0 + pad + 10, bx1 - pad, by1 - pad + 10), radius=p_rad, fill=(214, 212, 206, 255))
    # Left page
    d.rounded_rectangle((bx0 + pad, by0 + pad, mid - 3, by1 - pad), radius=p_rad, fill=(250, 249, 246, 255))
    # Right page (slightly warmer paper shading for tactile open-book depth)
    d.rounded_rectangle((mid + 3, by0 + pad, bx1 - pad, by1 - pad), radius=p_rad, fill=(244, 242, 237, 255))
    # Center gutter shadow
    d.rectangle((mid - 5, by0 + pad, mid + 5, by1 - pad), fill=(192, 188, 180, 145))
    d.line([(mid, by0 + pad), (mid, by1 - pad)], fill=(154, 150, 142, 255), width=3)

    # Left page content: crisp crimson PDF pill header + clean ruled lines
    lx0 = bx0 + pad + int(size * 0.04)
    lx1 = mid - int(size * 0.045)
    d.rounded_rectangle((lx0, by0 + pad + int(size * 0.055), lx0 + int(size * 0.17), by0 + pad + int(size * 0.125)), radius=8, fill=(224, 27, 36, 255))
    draw_centered_text(d, "PDF", lx0 + int(size * 0.085), by0 + pad + int(size * 0.090), int(size * 0.14), int(size * 0.046), (255, 255, 255, 255))
    lw = max(5, int(size * 0.019))
    for i, frac in enumerate([0.21, 0.29, 0.37, 0.45, 0.53]):
        ly = by0 + pad + int(size * frac)
        rx = lx1 - (int(size * 0.07) if i == 4 else 0)
        d.rounded_rectangle((lx0, ly, rx, ly + lw), radius=lw // 2, fill=(176, 174, 168, 255))

    # Right page content: golden highlight stripe + ruled lines + clean emerald bookmark ribbon
    rx0 = mid + int(size * 0.045)
    rx1 = bx1 - pad - int(size * 0.04)
    # Golden highlight band (signature annotation!)
    hl_y = by0 + pad + int(size * 0.19)
    d.rounded_rectangle((rx0 - 4, hl_y - 6, rx1 + 4, hl_y + lw + 12), radius=8, fill=(248, 228, 92, 235))
    for i, frac in enumerate([0.11, 0.195, 0.28, 0.365, 0.45]):
        ly = by0 + pad + int(size * frac)
        rx = rx1 - (int(size * 0.08) if i == 4 else 0)
        d.rounded_rectangle((rx0, ly, rx, ly + lw), radius=lw // 2, fill=(148, 146, 140, 255))

    # Scarlet ribbon bookmark hanging cleanly from right page bottom
    bm0, bm1 = rx1 - int(size * 0.095), rx1 - int(size * 0.01)
    bmy0, bmy1 = by1 - pad - int(size * 0.02), int(size * 0.945)
    d.polygon([(bm0, bmy0), (bm1, bmy0), (bm1, bmy1), ((bm0 + bm1) // 2, bmy1 - int(size * 0.036)), (bm0, bmy1)], fill=(224, 27, 36, 255))

    # Clean matte GNOME blue fountain-nib seal resting in lower-right corner
    ncx, ncy = size * 0.72, size * 0.67
    nr = size * 0.155
    nsh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(nsh, "RGBA").ellipse((ncx - nr, ncy - nr + 5, ncx + nr, ncy + nr + 5), fill=(18, 22, 32, 85))
    nsh = nsh.filter(ImageFilter.GaussianBlur(radius=size * 0.015))
    img.alpha_composite(nsh)
    d2 = ImageDraw.Draw(img, "RGBA")
    d2.ellipse((ncx - nr, ncy - nr, ncx + nr, ncy + nr), fill=(28, 113, 216, 255))
    draw_nib_mark(d2, ncx, ncy + size * 0.005, nr * 0.62, (255, 255, 255, 255), (255, 255, 255, 255), (28, 113, 216, 255))
    return img


def build_filetype_comparison_sheet(out_path: Path) -> None:
    """Renders T1, T2, T3, T4 (Tango) + G1, G2 (GNOME) for PDF, DJVU, MD on Light & Dark panels."""
    variants = [
        ("T1 — Tango Classic (Current 3D Pill)", render_tango_t1),
        ("T2 — Tango + Flat Crisp Chip (Screenshot Style)", render_tango_t2_flat_chip),
        ("T3 — Tango + Flush Matte Footer Band", render_tango_t3_flush_band),
        ("T4 — Tango + Clean Printed Ink (No Box)", render_tango_t4_clean_ink),
        ("G1 — GNOME Desktop Icons + Flat Crisp Chip", render_gnome_g1_chip),
        ("G2 — GNOME Desktop Icons + Flush Matte Band", render_gnome_g2_editorial),
    ]

    pad = 28
    label_w = 345
    col_w = 185
    row_h = 136
    header_h = 68
    w = pad * 2 + label_w + len(THREE_TYPES) * col_w * 2 + 28
    h = header_h + len(variants) * row_h + pad

    sheet = Image.new("RGBA", (w, h), (247, 248, 250, 255))
    d = ImageDraw.Draw(sheet, "RGBA")
    f_title = load_bold_font(22)
    f_sub = load_bold_font(15)
    f_row = load_bold_font(14)

    light_x0 = pad + label_w
    dark_x0 = light_x0 + len(THREE_TYPES) * col_w + 24

    # Dark right panel background
    d.rounded_rectangle((dark_x0 - 12, header_h - 32, w - pad + 8, h - pad + 8), radius=14, fill=(30, 33, 40, 255))

    d.text((pad, 14), "EcclesiaPDF File-Type Icons: Tango (T1–T4) vs GNOME Desktop Icons (G1–G2)", font=f_title, fill=(24, 30, 42, 255))
    d.text((light_x0 + 8, header_h - 24), "Light Explorer (80px + 28px)", font=f_sub, fill=(45, 55, 72, 255))
    d.text((dark_x0 + 8, header_h - 24), "Dark Explorer (80px + 28px)", font=f_sub, fill=(224, 230, 242, 255))

    for r_idx, (v_label, fn) in enumerate(variants):
        ry = header_h + r_idx * row_h
        if r_idx > 0:
            d.line([(pad, ry), (dark_x0 - 20, ry)], fill=(220, 224, 232, 255), width=1)
            d.line([(dark_x0, ry), (w - pad, ry)], fill=(54, 59, 70, 255), width=1)
        # Row title
        d.text((pad, ry + row_h // 2 - 10), v_label, font=f_row, fill=(28, 34, 46, 255))

        for c_idx, spec in enumerate(THREE_TYPES):
            master = fn(spec, 512)
            ic80 = master.resize((88, 88), Image.LANCZOS)
            ic28 = master.resize((30, 30), Image.LANCZOS)

            # Light cell
            lx = light_x0 + c_idx * col_w + 18
            sheet.alpha_composite(ic80, (lx, ry + 14))
            sheet.alpha_composite(ic28, (lx + 96, ry + 70))
            d.text((lx + 26, ry + 106), f".{spec.key}", font=f_row, fill=(52, 60, 74, 255))

            # Dark cell
            dx = dark_x0 + c_idx * col_w + 18
            sheet.alpha_composite(ic80, (dx, ry + 14))
            sheet.alpha_composite(ic28, (dx + 96, ry + 70))
            d.text((dx + 26, ry + 106), f".{spec.key}", font=f_row, fill=(216, 222, 234, 255))

    out_path.parent.mkdir(parents=True, exist_ok=True)
    sheet.convert("RGB").save(out_path, format="PNG", optimize=True)


def build_app_icons_sheet(out_path: Path) -> None:
    """Renders the 4 new main app icon concepts (2 Tango + 2 GNOME) at 160px, 64px, and 32px on Light & Dark."""
    concepts = [
        ("App T1 — Tango Classic", "Sapphire Folio & Gold Nib", render_app_tango_1_folio),
        ("App T2 — Tango Classic", "Annotated Page & Fountain Pen", render_app_tango_2_reader_pen),
        ("App G1 — GNOME Desktop", "Tactile Layered Folio & Brass Nib", render_app_gnome_1_tactile_folio),
        ("App G2 — GNOME Desktop", "Open Reader Spread & Nib Seal", render_app_gnome_2_open_reader),
    ]

    pad = 32
    card_w = 320
    gap = 24
    w = pad * 2 + len(concepts) * card_w + (len(concepts) - 1) * gap
    h = 620

    sheet = Image.new("RGBA", (w, h), (247, 248, 250, 255))
    d = ImageDraw.Draw(sheet, "RGBA")
    f_title = load_bold_font(22)
    f_card = load_bold_font(16)
    f_sub = load_bold_font(13)

    d.text((pad, 18), "EcclesiaPDF — 4 Main App Icon Concepts (2 Tango + 2 GNOME Desktop Style)", font=f_title, fill=(24, 30, 42, 255))

    for idx, (title, subtitle, fn) in enumerate(concepts):
        master = fn(512)
        cx0 = pad + idx * (card_w + gap)
        # Light card top half
        d.rounded_rectangle((cx0, 64, cx0 + card_w, 336), radius=14, fill=(255, 255, 255, 255), outline=(218, 224, 234, 255), width=2)
        # Dark card bottom half
        d.rounded_rectangle((cx0, 352, cx0 + card_w, 592), radius=14, fill=(30, 33, 40, 255), outline=(58, 64, 78, 255), width=2)

        ic160 = master.resize((160, 160), Image.LANCZOS)
        ic64 = master.resize((64, 64), Image.LANCZOS)
        ic32 = master.resize((32, 32), Image.LANCZOS)

        # Light preview
        sheet.alpha_composite(ic160, (cx0 + 24, 86))
        sheet.alpha_composite(ic64, (cx0 + 210, 108))
        sheet.alpha_composite(ic32, (cx0 + 226, 192))
        d.text((cx0 + 20, 266), title, font=f_card, fill=(24, 30, 42, 255))
        d.text((cx0 + 20, 290), subtitle, font=f_sub, fill=(92, 100, 116, 255))

        # Dark preview
        sheet.alpha_composite(ic160, (cx0 + 24, 376))
        sheet.alpha_composite(ic64, (cx0 + 210, 398))
        sheet.alpha_composite(ic32, (cx0 + 226, 482))
        d.text((cx0 + 20, 554), "Dark Taskbar & Desktop", font=f_sub, fill=(182, 190, 206, 255))

    out_path.parent.mkdir(parents=True, exist_ok=True)
    sheet.convert("RGB").save(out_path, format="PNG", optimize=True)


def main() -> None:
    art_dir = Path(r"C:\Users\abelo\.gemini\antigravity\brain\709b9083-b09c-4fd1-ab6e-58ce3b2aeada")
    ft_out = art_dir / "filetype_variants_t1_t4_gnome.png"
    app_out = art_dir / "app_icons_tango_gnome_4_concepts.png"
    build_filetype_comparison_sheet(ft_out)
    print(f"wrote {ft_out}")
    build_app_icons_sheet(app_out)
    print(f"wrote {app_out}")


if __name__ == "__main__":
    main()
