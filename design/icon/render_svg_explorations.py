#!/usr/bin/env python3
"""Generates razor-sharp Wikimedia/Inkscape-grade pure vector SVGs (rendered via CairoSVG) for:
  1. File-type icons (PDF, DJVU, MD [BLUE!]) across T1-T4 (Tango) and G1-G2 (GNOME Desktop Icons),
     in TWO complete editions:
       - Version A: Clean (no "Ecclesia PDF" name inscribed)
       - Version B: Branded (with "Ecclesia PDF" cleanly inscribed in the spirit of File:Wiki-name.svg)
  2. 4 Brand-New Ultra-Sharp Main App Icon concepts (2 Tango + 2 GNOME Desktop Style),
     inspired directly by File:Unione3.svg and File:History_hourglass_200.JPG.
"""

from __future__ import annotations

import io
from dataclasses import dataclass
from pathlib import Path

import cairosvg
from PIL import Image, ImageDraw, ImageFont


@dataclass(frozen=True)
class FtSpec:
    key: str
    label: str
    emblem: str
    # Tango jewel gradients
    t_light: str
    t_mid: str
    t_dark: str
    # Flat crisp chip color (MD is BLUE, PDF is RED, DJVU is PURPLE)
    chip: str
    # GNOME editorial tones
    g_light: str
    g_mid: str
    g_dark: str


SPECS: list[FtSpec] = [
    FtSpec(
        key="pdf",
        label="PDF",
        emblem="pdf",
        t_light="#ef2929",
        t_mid="#cc0000",
        t_dark="#8c0000",
        chip="#dc2626",
        g_light="#e01b24",
        g_mid="#c01c28",
        g_dark="#8f111c",
    ),
    FtSpec(
        key="djvu",
        label="DJVU",
        emblem="djvu",
        t_light="#ad7fa8",
        t_mid="#75507b",
        t_dark="#4e2e56",
        chip="#7c3aed",
        g_light="#9141ac",
        g_mid="#763694",
        g_dark="#52216b",
    ),
    FtSpec(
        key="md",
        label="MD",
        emblem="md",
        t_light="#729fcf",
        t_mid="#3465a4",
        t_dark="#204a87",
        chip="#2563eb",  # Crisp royal BLUE for Markdown (never green!)
        g_light="#3584e4",
        g_mid="#1c71d8",
        g_dark="#1a5fb4",
    ),
]


def svg_to_pil(svg_str: str, size: int) -> Image.Image:
    png_bytes = cairosvg.svg2png(bytestring=svg_str.encode("utf-8"), output_width=size, output_height=size)
    return Image.open(io.BytesIO(png_bytes)).convert("RGBA")


def load_bold_font(size: int) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    for p in (r"C:\Windows\Fonts\segoeuib.ttf", r"C:\Windows\Fonts\arialbd.ttf"):
        if Path(p).exists():
            return ImageFont.truetype(p, size)
    return ImageFont.load_default()


def emblem_svg(kind: str, cx: float, cy: float, r: float, shadow: str) -> str:
    """Crisp pure-vector white format emblem centered at (cx, cy) scaled to radius r."""
    s = r / 20.0
    if kind == "pdf":
        shapes = """
        <path d="M-8,-11 L3,-11 L9,-5 L9,11 L-8,11 Z" fill="none" stroke="CURRENT" stroke-width="2.4" stroke-linejoin="round"/>
        <path d="M3,-11 L3,-5 L9,-5" fill="none" stroke="CURRENT" stroke-width="2.0" stroke-linejoin="round"/>
        <line x1="-4.5" y1="-1" x2="5.5" y2="-1" stroke="CURRENT" stroke-width="2.2" stroke-linecap="round"/>
        <line x1="-4.5" y1="3.5" x2="5.5" y2="3.5" stroke="CURRENT" stroke-width="2.2" stroke-linecap="round"/>
        <line x1="-4.5" y1="8" x2="2" y2="8" stroke="CURRENT" stroke-width="2.2" stroke-linecap="round"/>
        """
    elif kind == "djvu":
        shapes = """
        <rect x="-10" y="-11" width="13" height="16" rx="2" fill="none" stroke="CURRENT" stroke-width="2.2"/>
        <rect x="-3" y="-5" width="13" height="16" rx="2" fill="none" stroke="CURRENT" stroke-width="2.2"/>
        <line x1="0.5" y1="0" x2="6.5" y2="0" stroke="CURRENT" stroke-width="2.0" stroke-linecap="round"/>
        <line x1="0.5" y1="4" x2="6.5" y2="4" stroke="CURRENT" stroke-width="2.0" stroke-linecap="round"/>
        <line x1="0.5" y1="8" x2="5" y2="8" stroke="CURRENT" stroke-width="2.0" stroke-linecap="round"/>
        """
    else:  # md
        shapes = """
        <path d="M-12,8 L-12,-8 L-6,1 L0,-8 L0,8" fill="none" stroke="CURRENT" stroke-width="2.7" stroke-linecap="round" stroke-linejoin="round"/>
        <line x1="8.5" y1="-8" x2="8.5" y2="5.5" stroke="CURRENT" stroke-width="2.7" stroke-linecap="round"/>
        <polygon points="3.5,3 13.5,3 8.5,10" fill="CURRENT"/>
        """
    sh = shapes.replace("CURRENT", shadow)
    fg = shapes.replace("CURRENT", "#ffffff")
    return (
        f'<g transform="translate({cx + 0.6:.2f},{cy + 1.2:.2f}) scale({s:.3f})" opacity="0.45">{sh}</g>'
        f'<g transform="translate({cx:.2f},{cy:.2f}) scale({s:.3f})">{fg}</g>'
    )


def inscribed_name_card_svg(style: str, accent: str) -> str:
    """Wiki-name.svg-inspired crisp inscribed 'Ecclesia PDF' header nameplate, tightly trimmed on the right
    and shifted inward so the left overhang beyond the document edge is reduced by ~60%."""
    if style == "gnome":
        return f"""
        <!-- Wiki-name.svg inspired crisp inscribed 'Ecclesia PDF' card (tight right trim, ~60% less left overhang) -->
        <g filter="url(#soft-sh)">
          <rect x="15" y="7" width="76" height="19" rx="4.5" fill="#ffffff" stroke="#5e5c64" stroke-width="2.1"/>
          <rect x="16.7" y="8.7" width="72.6" height="15.6" rx="3.0" fill="url(#card-sheen)"/>
          <circle cx="23.5" cy="16.5" r="3.9" fill="{accent}"/>
          <path d="M23.5,13.7 L25.2,16.8 L23.5,19.3 L21.8,16.8 Z" fill="#ffffff"/>
          <text x="30.2" y="20.3" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="9.9" fill="#1c1f24" letter-spacing="-0.25">Ecclesia PDF</text>
        </g>
        """
    return f"""
    <!-- Wiki-name.svg inspired glossy Tango 'Ecclesia PDF' inscribed card (tight right trim, ~60% less left overhang) -->
    <g filter="url(#soft-sh)">
      <rect x="14.5" y="7" width="76.5" height="20" rx="5" fill="#ffffff" stroke="#555753" stroke-width="2.3"/>
      <rect x="16.4" y="8.9" width="72.7" height="16.2" rx="3.2" fill="url(#card-sheen)"/>
      <path d="M16.4,12 C16.4,9.5 18.4,8.9 20.4,8.9 L85.1,8.9 C87.1,8.9 89.1,9.5 89.1,12 L89.1,16.5 C69,14 39,19 16.4,17 Z" fill="#ffffff" opacity="0.62"/>
      <circle cx="23.5" cy="17" r="4.2" fill="{accent}" stroke="#2e3436" stroke-width="0.9"/>
      <path d="M23.5,14.0 L25.3,17.2 L23.5,19.8 L21.7,17.2 Z" fill="#ffffff"/>
      <text x="30.4" y="20.7" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="10.0" fill="#111418" letter-spacing="-0.25">Ecclesia PDF</text>
    </g>
    """


def make_filetype_svg(spec: FtSpec, variant: str, inscribed: bool) -> str:
    """Generates pure vector SVG (viewBox 0 0 128 128) for T1, T2, T3, T4, G1, G2."""
    is_gnome = variant.startswith("g")
    # Paper geometry
    px0, py0, px1, py1, fold, rad = (20, 8, 108, 118, 23, 6) if not is_gnome else (21, 9, 107, 115, 22, 6.5)
    paper_path = (
        f"M {px0 + rad},{py0} L {px1 - fold},{py0} L {px1},{py0 + fold} "
        f"L {px1},{py1 - rad} Q {px1},{py1} {px1 - rad},{py1} "
        f"L {px0 + rad},{py1} Q {px0},{py1} {px0},{py1 - rad} "
        f"L {px0},{py0 + rad} Q {px0},{py0} {px0 + rad},{py0} Z"
    )
    inner_path = (
        f"M {px0 + rad},{py0 + 2} L {px1 - fold - 1},{py0 + 2} L {px1 - 2},{py0 + fold + 1} "
        f"L {px1 - 2},{py1 - rad} Q {px1 - 2},{py1 - 2} {px1 - rad},{py1 - 2} "
        f"L {px0 + rad},{py1 - 2} Q {px0 + 2},{py1 - 2} {px0 + 2},{py1 - rad} "
        f"L {px0 + 2},{py0 + rad} Q {px0 + 2},{py0 + 2} {px0 + rad},{py0 + 2} Z"
    )

    defs = f"""
    <defs>
      <filter id="soft-sh" x="-15%" y="-15%" width="130%" height="135%">
        <feDropShadow dx="0" dy="2.5" stdDeviation="2.5" flood-color="#141820" flood-opacity="0.28"/>
      </filter>
      <filter id="orb-sh" x="-20%" y="-20%" width="140%" height="145%">
        <feDropShadow dx="0.5" dy="2.5" stdDeviation="2.2" flood-color="#101624" flood-opacity="0.32"/>
      </filter>
      <radialGradient id="gnd-sh" cx="50%" cy="50%" r="50%">
        <stop offset="0%" stop-color="#12161e" stop-opacity="0.38"/>
        <stop offset="100%" stop-color="#12161e" stop-opacity="0"/>
      </radialGradient>
      <linearGradient id="paper-tango" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#ffffff"/>
        <stop offset="68%" stop-color="#f7f8f5"/>
        <stop offset="100%" stop-color="#e5e7e1"/>
      </linearGradient>
      <linearGradient id="paper-gnome" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#fcfcfa"/>
        <stop offset="100%" stop-color="#f0efeb"/>
      </linearGradient>
      <linearGradient id="card-sheen" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#ffffff"/>
        <stop offset="100%" stop-color="#e6e8ec"/>
      </linearGradient>
      <radialGradient id="orb-grad" cx="35%" cy="28%" r="72%">
        <stop offset="0%" stop-color="{spec.t_light}"/>
        <stop offset="56%" stop-color="{spec.t_mid}"/>
        <stop offset="100%" stop-color="{spec.t_dark}"/>
      </radialGradient>
      <linearGradient id="orb-gloss" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#ffffff" stop-opacity="0.72"/>
        <stop offset="100%" stop-color="#ffffff" stop-opacity="0.02"/>
      </linearGradient>
      <linearGradient id="t1-pill" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="{spec.t_light}"/>
        <stop offset="48%" stop-color="{spec.t_mid}"/>
        <stop offset="100%" stop-color="{spec.t_dark}"/>
      </linearGradient>
      <linearGradient id="g-disc" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="{spec.g_light}"/>
        <stop offset="100%" stop-color="{spec.g_mid}"/>
      </linearGradient>
      <clipPath id="sheet-clip"><path d="{paper_path}"/></clipPath>
    </defs>
    """

    parts = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">{defs}']

    # 1. Ground shadow & base sheet
    if not is_gnome:
        parts.append('<ellipse cx="64" cy="118.5" rx="48" ry="6.5" fill="url(#gnd-sh)"/>')
        parts.append(f'<path d="{paper_path}" fill="url(#paper-tango)" stroke="{spec.t_dark}" stroke-width="2.4" stroke-linejoin="round"/>')
        parts.append(f'<path d="{inner_path}" fill="none" stroke="#ffffff" stroke-width="1.6" opacity="0.9"/>')
        # Subtle ruled lines behind orb on Tango too for sharp document realism
        parts.append('<g opacity="0.22" stroke="#6c737c" stroke-width="2.2" stroke-linecap="round">')
        for y_ln in (34, 43, 52, 61, 70):
            parts.append(f'<line x1="31" y1="{y_ln}" x2="{84 if y_ln == 34 else 97}" y2="{y_ln}"/>')
        parts.append('</g>')
        # Dog-ear fold + soft cast shadow
        parts.append(f'<polygon points="{px1-fold},{py0+fold+3.5} {px1},{py0+fold+3.5} {px1-fold},{py0+4}" fill="#1a202c" opacity="0.16"/>')
        parts.append(f'<polygon points="{px1-fold},{py0} {px1},{py0+fold} {px1-fold},{py0+fold}" fill="#eceee9" stroke="{spec.t_dark}" stroke-width="2.0" stroke-linejoin="round"/>')
    else:
        # GNOME tactile paper stack bottom lip + soft shadow
        parts.append(f'<path d="{paper_path}" transform="translate(0,4.5)" fill="#b8b6b0" filter="url(#soft-sh)"/>')
        parts.append(f'<path d="{paper_path}" fill="url(#paper-gnome)" stroke="#8e8c86" stroke-width="1.8" stroke-linejoin="round"/>')
        # Classic GNOME x-office-document subtle horizontal lines
        parts.append('<g fill="#d5d3cd">')
        for i, y_ln in enumerate((30, 39, 48, 57, 66, 75)):
            rw = 52 if i == 0 else 68
            parts.append(f'<rect x="31" y="{y_ln}" width="{rw}" height="3.2" rx="1.6"/>')
        parts.append('</g>')
        # GNOME matte folded corner
        parts.append(f'<polygon points="{px1-fold},{py0+fold+3.5} {px1},{py0+fold+3.5} {px1-fold},{py0+4}" fill="#000000" opacity="0.13"/>')
        parts.append(f'<polygon points="{px1-fold},{py0} {px1},{py0+fold} {px1-fold},{py0+fold}" fill="#deddda" stroke="#8e8c86" stroke-width="1.6" stroke-linejoin="round"/>')

    # 2. Center emblem
    orb_cy = 57.5 if inscribed else 53.5
    if not is_gnome:
        orb_r = 24.5 if variant == "t4" else 23.0
        parts.append(f'<g filter="url(#orb-sh)">')
        parts.append(f'<circle cx="64" cy="{orb_cy}" r="{orb_r}" fill="url(#orb-grad)" stroke="{spec.t_dark}" stroke-width="2.0"/>')
        parts.append(f'<circle cx="64" cy="{orb_cy}" r="{orb_r - 2.0}" fill="none" stroke="#ffffff" stroke-width="1.2" opacity="0.55"/>')
        # Classic Tango upper dome highlight
        parts.append(f'<path d="M {64 - orb_r*0.82:.1f},{orb_cy - 1:.1f} C {64 - orb_r*0.82:.1f},{orb_cy - orb_r*0.92:.1f} {64 + orb_r*0.82:.1f},{orb_cy - orb_r*0.92:.1f} {64 + orb_r*0.82:.1f},{orb_cy - 1:.1f} C {64 + orb_r*0.42:.1f},{orb_cy - 6:.1f} {64 - orb_r*0.42:.1f},{orb_cy + 4:.1f} {64 - orb_r*0.82:.1f},{orb_cy - 1:.1f} Z" fill="url(#orb-gloss)"/>')
        parts.append('</g>')
        parts.append(emblem_svg(spec.emblem, 64, orb_cy, orb_r * 0.66, spec.t_dark))
    elif variant == "g1":
        orb_r = 22.0
        parts.append(f'<g filter="url(#orb-sh)"><circle cx="64" cy="{orb_cy}" r="{orb_r}" fill="url(#g-disc)"/></g>')
        parts.append(emblem_svg(spec.emblem, 64, orb_cy, orb_r * 0.66, spec.g_dark))
    else:  # g2
        box = 41.0
        bx, by = 64 - box / 2, orb_cy - box / 2
        if not inscribed:
            parts.append(f'<rect x="31" y="18" width="32" height="5.5" rx="2.7" fill="{spec.g_mid}"/>')
        parts.append(f'<g filter="url(#orb-sh)"><rect x="{bx:.1f}" y="{by:.1f}" width="{box}" height="{box}" rx="8.5" fill="url(#g-disc)"/></g>')
        parts.append(emblem_svg(spec.emblem, 64, orb_cy, box * 0.35, spec.g_dark))

    # 3. Bottom filetype label (T1 / T2 / T3 / T4 / G1 / G2)
    fs = 18.0 if len(spec.label) <= 3 else 15.2
    if variant == "t1":
        parts.append(f'<rect x="25" y="88" width="78" height="24" rx="6.5" fill="url(#t1-pill)" stroke="{spec.t_dark}" stroke-width="1.8"/>')
        parts.append('<rect x="27" y="90" width="74" height="9" rx="4" fill="#ffffff" opacity="0.22"/>')
        parts.append(f'<text x="64" y="106.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs}" fill="#000000" opacity="0.35">{spec.label}</text>')
        parts.append(f'<text x="64" y="105.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs}" fill="#ffffff">{spec.label}</text>')
    elif variant in ("t2", "g1"):
        # EXACT flat crisp solid rounded chip matching the user's MD / PDF screenshot!
        cy_chip = 88 if not is_gnome else 86
        parts.append(f'<rect x="27" y="{cy_chip}" width="74" height="23" rx="5.2" fill="{spec.chip}"/>')
        parts.append(f'<text x="64" y="{cy_chip + 17.5:.1f}" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs}" fill="#ffffff">{spec.label}</text>')
    elif variant in ("t3", "g2"):
        # Flush matte bottom footer band cleanly clipped inside the paper sheet
        btop = 89 if not is_gnome else 87
        bcol = spec.chip if not is_gnome else spec.g_mid
        parts.append('<g clip-path="url(#sheet-clip)">')
        parts.append(f'<rect x="{px0}" y="{btop}" width="{px1 - px0}" height="{py1 - btop}" fill="{bcol}"/>')
        parts.append(f'<line x1="{px0}" y1="{btop}" x2="{px1}" y2="{btop}" stroke="#000000" stroke-opacity="0.16" stroke-width="1.5"/>')
        parts.append('</g>')
        # Re-stroke outer edge cleanly over flush band
        parts.append(f'<path d="{paper_path}" fill="none" stroke="{spec.t_dark if not is_gnome else "#8e8c86"}" stroke-width="{2.2 if not is_gnome else 1.8}" stroke-linejoin="round"/>')
        parts.append(f'<text x="64" y="{(btop + py1) * 0.5 + 6.0:.1f}" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs}" fill="#ffffff">{spec.label}</text>')
    elif variant == "t4":
        # Clean printed ink typography directly on paper (no box!)
        parts.append(f'<text x="64" y="106.5" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs + 1.5:.1f}" fill="{spec.chip}" letter-spacing="0.4">{spec.label}</text>')

    # 4. Optional Wiki-name.svg-inspired 'Ecclesia PDF' inscribed card (Version B)
    if inscribed:
        parts.append(inscribed_name_card_svg("gnome" if is_gnome else "tango", spec.chip))

    parts.append("</svg>")
    return "".join(parts)


# --- 4 BRAND-NEW RAZOR-SHARP MAIN APP ICON SVGs (inspired by Unione3.svg & History_hourglass_200.JPG) ---

def app_svg_tango_unione(inscribed: bool = False) -> str:
    """App T1 (Tango × Unione3.svg precision): Three crisp stacked binder-punched white sheets with bold serif 'E',
    sweeping glossy royal-blue & crimson curved ribbons with white knockout halos, and gleaming gold nib crest."""
    brand_bar = (
        """
        <g filter="url(#sh)">
          <rect x="14" y="100" width="100" height="20" rx="5" fill="#ffffff" stroke="#475569" stroke-width="2.2"/>
          <rect x="16" y="102" width="96" height="16" rx="3.4" fill="url(#card-g)"/>
          <text x="64" y="114.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="11.2" fill="#0f172a">Ecclesia PDF</text>
        </g>
        """
        if inscribed
        else ""
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">
    <defs>
      <filter id="sh" x="-15%" y="-15%" width="130%" height="135%">
        <feDropShadow dx="0" dy="2.5" stdDeviation="2.5" flood-color="#0f172a" flood-opacity="0.30"/>
      </filter>
      <linearGradient id="sheet" x1="0" y1="0" x2="0.8" y2="1">
        <stop offset="0%" stop-color="#ffffff"/>
        <stop offset="100%" stop-color="#e9ecef"/>
      </linearGradient>
      <linearGradient id="card-g" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#ffffff"/>
        <stop offset="100%" stop-color="#e4e7ec"/>
      </linearGradient>
      <linearGradient id="blue-arc" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#2563eb"/>
        <stop offset="50%" stop-color="#10389c"/>
        <stop offset="100%" stop-color="#091f66"/>
      </linearGradient>
      <linearGradient id="red-arc" x1="1" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#ef2929"/>
        <stop offset="50%" stop-color="#b80000"/>
        <stop offset="100%" stop-color="#780000"/>
      </linearGradient>
      <radialGradient id="gold-orb" cx="34%" cy="28%" r="72%">
        <stop offset="0%" stop-color="#fef08a"/>
        <stop offset="55%" stop-color="#eab308"/>
        <stop offset="100%" stop-color="#a16207"/>
      </radialGradient>
    </defs>

    <!-- Back-left binder sheet (brought closer for compact balanced proportions) -->
    <g opacity="0.76">
      <rect x="21" y="10" width="58" height="74" rx="4.5" fill="url(#sheet)" stroke="#9ca3af" stroke-width="2.6"/>
      <rect x="23.5" y="12.5" width="53" height="69" rx="2.5" fill="none" stroke="#ffffff" stroke-width="1.5"/>
      <circle cx="28.5" cy="36" r="2.2" fill="#cbd5e1"/>
      <circle cx="28.5" cy="56" r="2.2" fill="#cbd5e1"/>
      <text x="50" y="54" text-anchor="middle" font-family="Georgia, Times New Roman, serif" font-weight="700" font-size="38" fill="#9ca3af">E</text>
    </g>

    <!-- Back-right binder sheet (brought closer inward) -->
    <g opacity="0.80">
      <rect x="49" y="20" width="58" height="74" rx="4.5" fill="url(#sheet)" stroke="#9ca3af" stroke-width="2.6"/>
      <rect x="51.5" y="22.5" width="53" height="69" rx="2.5" fill="none" stroke="#ffffff" stroke-width="1.5"/>
      <g fill="#d1d5db">
        <rect x="59" y="40" width="38" height="3" rx="1.5"/>
        <rect x="59" y="48" width="34" height="3" rx="1.5"/>
        <rect x="59" y="56" width="38" height="3" rx="1.5"/>
        <rect x="59" y="64" width="26" height="3" rx="1.5"/>
      </g>
    </g>

    <!-- Crisp Hero Center Sheet with thick dark border + white inner bevel + bold serif E (Unione3.svg) -->
    <g filter="url(#sh)">
      <rect x="33" y="28" width="62" height="78" rx="5" fill="url(#sheet)" stroke="#374151" stroke-width="3.2"/>
      <rect x="36" y="31" width="56" height="72" rx="2.8" fill="none" stroke="#ffffff" stroke-width="1.8"/>
      <!-- Binder punch hole -->
      <circle cx="40.5" cy="76" r="2.5" fill="#9ca3af" stroke="#ffffff" stroke-width="0.8"/>
      <!-- Subtle ruled typography lines behind monogram -->
      <g fill="#d4d8df">
        <rect x="46" y="38" width="38" height="3" rx="1.5"/>
        <rect x="46" y="45" width="34" height="3" rx="1.5"/>
        <rect x="46" y="75" width="38" height="3" rx="1.5"/>
        <rect x="46" y="83" width="36" height="3" rx="1.5"/>
        <rect x="46" y="91" width="28" height="3" rx="1.5"/>
      </g>
      <!-- Bold classical serif 'E' monogram -->
      <text x="64" y="72" text-anchor="middle" font-family="Georgia, Times New Roman, serif" font-weight="700" font-size="48" fill="#111827">E</text>
    </g>

    <!-- Sweeping glossy Royal Blue ribbon arrow with crisp white knockout halo (tightened inward) -->
    <path d="M 21,39 C 9,52 13,75 41,75 L 41,85 L 63,65 L 41,45 L 41,55 C 25,55 22,47 24,39 Z"
          fill="#ffffff" stroke="#ffffff" stroke-width="6.5" stroke-linejoin="round"/>
    <path d="M 21,39 C 9,52 13,75 41,75 L 41,85 L 63,65 L 41,45 L 41,55 C 25,55 22,47 24,39 Z"
          fill="url(#blue-arc)" stroke="#071a52" stroke-width="1.8" stroke-linejoin="round"/>
    <path d="M 19,45 C 13,53 16,64 39,64 L 43,64 L 43,51 L 57,64"
          fill="none" stroke="#93c5fd" stroke-width="1.8" stroke-linecap="round" opacity="0.55"/>

    <!-- Sweeping glossy Ruby Red ribbon arrow on right with crisp white knockout halo (tightened inward) -->
    <path d="M 107,56 C 119,70 115,93 87,93 L 87,103 L 65,83 L 87,63 L 87,73 C 103,73 106,64 104,56 Z"
          fill="#ffffff" stroke="#ffffff" stroke-width="6.5" stroke-linejoin="round"/>
    <path d="M 107,56 C 119,70 115,93 87,93 L 87,103 L 65,83 L 87,63 L 87,73 C 103,73 106,64 104,56 Z"
          fill="url(#red-arc)" stroke="#680000" stroke-width="1.8" stroke-linejoin="round"/>
    <path d="M 108,63 C 113,71 110,81 89,81 L 85,81 L 85,69 L 71,82"
          fill="none" stroke="#fca5a5" stroke-width="1.8" stroke-linecap="round" opacity="0.52"/>

    <!-- Crisp golden fountain-pen nib jewel crest at top-right (aligned to compact stack) -->
    <g filter="url(#sh)">
      <circle cx="91" cy="24" r="15" fill="url(#gold-orb)" stroke="#713f12" stroke-width="1.8"/>
      <path d="M91,14 L97.5,24.5 L94.5,31.5 L87.5,31.5 L84.5,24.5 Z" fill="#ffffff" stroke="#1e3a8a" stroke-width="1.6" stroke-linejoin="round"/>
      <line x1="91" y1="15" x2="91" y2="24.5" stroke="#1e3a8a" stroke-width="1.5"/>
      <circle cx="91" cy="24.5" r="1.8" fill="#1e3a8a"/>
    </g>
    {brand_bar}
    </svg>"""


def app_svg_tango_scroll_quill(inscribed: bool = False) -> str:
    """App T2 (Tango × History_hourglass_200.JPG heritage): Golden parchment scroll with sculpted rollers,
    flowing crimson silk double ribbons, crisp serif 'PDF' / 'E' mark, and razor-sharp emerald-silver quill feather."""
    title_txt = "Ecclesia PDF" if inscribed else "PDF"
    title_fs = 12.5 if inscribed else 34.0
    title_y = 33.5 if inscribed else 58.0
    sub_e = (
        '<text x="64" y="75" text-anchor="middle" font-family="Georgia, Times New Roman, serif" font-weight="700" font-size="38" fill="#c2410c" opacity="0.92">E</text>'
        if inscribed
        else ""
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">
    <defs>
      <filter id="sh" x="-15%" y="-15%" width="130%" height="135%">
        <feDropShadow dx="0" dy="2.5" stdDeviation="2.4" flood-color="#3b2608" flood-opacity="0.32"/>
      </filter>
      <linearGradient id="roller" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#fff8d6"/>
        <stop offset="35%" stop-color="#f6d884"/>
        <stop offset="75%" stop-color="#d4a748"/>
        <stop offset="100%" stop-color="#a67c24"/>
      </linearGradient>
      <linearGradient id="parch" x1="0" y1="0" x2="1" y2="0.8">
        <stop offset="0%" stop-color="#fffbeb"/>
        <stop offset="55%" stop-color="#fef3c7"/>
        <stop offset="100%" stop-color="#f5df9c"/>
      </linearGradient>
      <linearGradient id="ribbon" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#dc2626"/>
        <stop offset="55%" stop-color="#991b1b"/>
        <stop offset="100%" stop-color="#6b0f12"/>
      </linearGradient>
      <linearGradient id="quill-blade" x1="0" y1="1" x2="1" y2="0">
        <stop offset="0%" stop-color="#ffffff"/>
        <stop offset="55%" stop-color="#e2e8f0"/>
        <stop offset="100%" stop-color="#94a3b8"/>
      </linearGradient>
      <linearGradient id="quill-rim" x1="0" y1="1" x2="1" y2="0">
        <stop offset="0%" stop-color="#15803d"/>
        <stop offset="50%" stop-color="#16a34a"/>
        <stop offset="100%" stop-color="#14532d"/>
      </linearGradient>
    </defs>

    <!-- Main parchment scroll body -->
    <g filter="url(#sh)">
      <rect x="22" y="20" width="84" height="88" fill="url(#parch)" stroke="#b48a32" stroke-width="2.6"/>
      <!-- Warm parchment horizontal lines -->
      <g stroke="#dfc273" stroke-width="3.2" stroke-linecap="round">
        <line x1="33" y1="36" x2="95" y2="36"/>
        <line x1="33" y1="47" x2="95" y2="47"/>
        <line x1="33" y1="58" x2="95" y2="58"/>
        <line x1="33" y1="69" x2="95" y2="69"/>
        <line x1="33" y1="80" x2="95" y2="80"/>
        <line x1="33" y1="91" x2="86" y2="91"/>
      </g>

      <!-- Top sculpted golden scroll roller + end finials -->
      <rect x="8" y="12" width="112" height="6" rx="2.5" fill="#facc15" stroke="#a16207" stroke-width="1.4"/>
      <rect x="14" y="8" width="100" height="14" rx="5.5" fill="url(#roller)" stroke="#9a7222" stroke-width="2.0"/>
      <line x1="19" y1="11.5" x2="109" y2="11.5" stroke="#ffffff" stroke-width="2.0" stroke-linecap="round" opacity="0.72"/>

      <!-- Bottom sculpted golden scroll roller + end finials -->
      <rect x="8" y="109" width="112" height="6" rx="2.5" fill="#facc15" stroke="#a16207" stroke-width="1.4"/>
      <rect x="14" y="105" width="100" height="14" rx="5.5" fill="url(#roller)" stroke="#9a7222" stroke-width="2.0"/>
      <line x1="19" y1="108.5" x2="109" y2="108.5" stroke="#ffffff" stroke-width="2.0" stroke-linecap="round" opacity="0.65"/>
    </g>

    <!-- Flowing deep-crimson double silk bookmark ribbons on left (History_hourglass_200.JPG!) -->
    <g filter="url(#sh)">
      <path d="M 16,18 C 12,42 36,52 38,84 L 32,79 L 26,86 C 24,56 10,44 13,18 Z"
            fill="url(#ribbon)" stroke="#5c0b0e" stroke-width="1.4" stroke-linejoin="round"/>
      <path d="M 14,19 C 8,44 26,56 26,90 L 20,84 L 14,91 C 16,60 4,46 11,19 Z"
            fill="url(#ribbon)" stroke="#5c0b0e" stroke-width="1.4" stroke-linejoin="round"/>
      <!-- Silk sheen highlight -->
      <path d="M 12.5,24 C 10,42 22,55 21,82" fill="none" stroke="#fca5a5" stroke-width="1.3" opacity="0.55" stroke-linecap="round"/>
    </g>

    <!-- Crisp editorial crimson/terracotta lettering -->
    <text x="65" y="{title_y}" text-anchor="middle" font-family="Georgia, Times New Roman, serif" font-weight="700" font-size="{title_fs}" fill="#dc2626" letter-spacing="0.3">{title_txt}</text>
    {sub_e}

    <!-- Razor-sharp sweeping Emerald & Silver Quill Feather (History_hourglass_200.JPG!) -->
    <g filter="url(#sh)">
      <!-- White separation outline so quill popsrazor-sharp off parchment -->
      <path d="M 52,118 C 66,102 74,90 88,78 C 104,64 116,54 122,44 C 107,50 92,58 80,70 L 82,76 L 74,77 C 66,86 64,96 68,101 L 52,118 Z"
            fill="none" stroke="#ffffff" stroke-width="4.5" stroke-linejoin="round"/>
      <!-- Emerald outer feather contour + crisp silver-white barbs -->
      <path d="M 65,103 C 62,92 66,80 76,71 L 83,74 L 80,66 C 92,55 108,49 122,44 C 114,58 103,72 90,83 L 84,81 L 87,88 C 79,95 72,100 65,103 Z"
            fill="url(#quill-blade)" stroke="url(#quill-rim)" stroke-width="3.0" stroke-linejoin="round"/>
      <!-- Central emerald rachis spine + crisp barb strokes -->
      <path d="M 51,119 C 68,100 90,74 117,49" fill="none" stroke="#15803d" stroke-width="2.6" stroke-linecap="round"/>
      <path d="M 78,86 L 88,72 M 86,78 L 98,64 M 72,94 L 78,83 M 94,70 L 106,58" fill="none" stroke="#16a34a" stroke-width="1.5" stroke-linecap="round"/>
    </g>
    </svg>"""


def app_svg_gnome_unione_stack(inscribed: bool = False) -> str:
    """App G1 (GNOME Desktop × Unione3.svg precision): Tactile Adwaita layered crisp document stack
    with bold serif 'E', razor-sharp flat GNOME royal-blue & scarlet geometric curves, and brass nib."""
    brand = (
        """
        <rect x="16" y="99" width="96" height="20" rx="5" fill="#ffffff" stroke="#5e5c64" stroke-width="2.0" filter="url(#gsh)"/>
        <text x="64" y="113.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="11.0" fill="#1e293b">Ecclesia PDF</text>
        """
        if inscribed
        else ""
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">
    <defs>
      <filter id="gsh" x="-15%" y="-15%" width="130%" height="135%">
        <feDropShadow dx="0" dy="2.5" stdDeviation="2.2" flood-color="#111827" flood-opacity="0.24"/>
      </filter>
      <linearGradient id="g-paper" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#ffffff"/>
        <stop offset="100%" stop-color="#f2f1ed"/>
      </linearGradient>
    </defs>

    <!-- Back tactile sheets (brought closer inward for compact balanced silhouette) -->
    <rect x="21" y="12" width="58" height="74" rx="6" fill="#deddda" stroke="#9a9996" stroke-width="2.0"/>
    <rect x="49" y="19" width="58" height="74" rx="6" fill="#e8e7e3" stroke="#9a9996" stroke-width="2.0"/>

    <!-- Center hero tactile GNOME sheet with bottom thickness lip -->
    <rect x="31" y="31" width="66" height="78" rx="7" fill="#c0bfbc" filter="url(#gsh)"/>
    <rect x="31" y="26" width="66" height="78" rx="7" fill="url(#g-paper)" stroke="#5e5c64" stroke-width="2.4"/>
    <!-- Clean GNOME document lines -->
    <g fill="#d8d6d0">
      <rect x="42" y="36" width="44" height="3.2" rx="1.6"/>
      <rect x="42" y="43" width="38" height="3.2" rx="1.6"/>
      <rect x="42" y="79" width="44" height="3.2" rx="1.6"/>
      <rect x="42" y="86" width="34" height="3.2" rx="1.6"/>
    </g>
    <!-- Crisp bold serif 'E' -->
    <text x="64" y="75" text-anchor="middle" font-family="Georgia, Times New Roman, serif" font-weight="700" font-size="48" fill="#1e293b">E</text>

    <!-- Crisp flat GNOME Adwaita Blue curved flow arrow with white knockout halo (tightened inward) -->
    <path d="M 20,42 C 10,56 14,76 41,76 L 41,85 L 62,66 L 41,47 L 41,56 C 27,56 23,48 24,42 Z"
          fill="#ffffff" stroke="#ffffff" stroke-width="6.0" stroke-linejoin="round"/>
    <path d="M 20,42 C 10,56 14,76 41,76 L 41,85 L 62,66 L 41,47 L 41,56 C 27,56 23,48 24,42 Z"
          fill="#1c71d8" stroke="#1a5fb4" stroke-width="1.5" stroke-linejoin="round"/>

    <!-- Crisp flat GNOME Adwaita Scarlet curved flow arrow with white knockout halo (tightened inward) -->
    <path d="M 108,56 C 118,70 114,90 87,90 L 87,99 L 66,80 L 87,61 L 87,70 C 101,70 105,62 104,56 Z"
          fill="#ffffff" stroke="#ffffff" stroke-width="6.0" stroke-linejoin="round"/>
    <path d="M 108,56 C 118,70 114,90 87,90 L 87,99 L 66,80 L 87,61 L 87,70 C 101,70 105,62 104,56 Z"
          fill="#e01b24" stroke="#a51d2d" stroke-width="1.5" stroke-linejoin="round"/>

    <!-- Matte satin-brass GNOME fountain-nib seal (aligned to compact stack) -->
    <g filter="url(#gsh)">
      <circle cx="91" cy="24" r="14.5" fill="#f6d32d" stroke="#c68a00" stroke-width="1.8"/>
      <path d="M91,14.5 L97,24.5 L94.2,31 L87.8,31 L85,24.5 Z" fill="#1a5fb4"/>
      <line x1="91" y1="15.5" x2="91" y2="24.5" stroke="#f6d32d" stroke-width="1.6"/>
      <circle cx="91" cy="24.5" r="1.7" fill="#f6d32d"/>
    </g>
    {brand}
    </svg>"""


def app_svg_gnome_folio_quill(inscribed: bool = False) -> str:
    """App G2 (GNOME Desktop × History_hourglass_200.JPG elegance): Tactile GNOME warm cream manuscript
    folio bound in deep cobalt with crimson silk ribbon, crisp PDF badge, and razor-sharp emerald quill."""
    brand = (
        """
        <rect x="26" y="17" width="76" height="17" rx="4" fill="#ffffff" stroke="#cbd5e1" stroke-width="1.4"/>
        <text x="64" y="29.0" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="10.2" fill="#0f172a">Ecclesia PDF</text>
        """
        if inscribed
        else """
        <rect x="34" y="20" width="38" height="16" rx="4" fill="#e01b24"/>
        <text x="53" y="32.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="11.2" fill="#ffffff">PDF</text>
        """
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">
    <defs>
      <filter id="gsh2" x="-15%" y="-15%" width="130%" height="135%">
        <feDropShadow dx="0" dy="2.8" stdDeviation="2.5" flood-color="#111827" flood-opacity="0.28"/>
      </filter>
      <linearGradient id="folio-cov" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#1c71d8"/>
        <stop offset="100%" stop-color="#164e96"/>
      </linearGradient>
      <linearGradient id="page-warm" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#fffdf5"/>
        <stop offset="100%" stop-color="#f6eed8"/>
      </linearGradient>
    </defs>

    <!-- Tactile hardcover base + stacked cream pages -->
    <g filter="url(#gsh2)">
      <rect x="17" y="13" width="90" height="104" rx="10" fill="#123a6f"/>
      <rect x="17" y="9" width="90" height="102" rx="10" fill="url(#folio-cov)"/>
      <!-- Left darker binding spine -->
      <path d="M 27,9 L 31,9 L 31,111 L 27,111 Q 17,111 17,101 L 17,19 Q 17,9 27,9 Z" fill="#11386b"/>
      <!-- Recessed warm ivory manuscript inset panel -->
      <rect x="24" y="14" width="76" height="90" rx="6" fill="url(#page-warm)" stroke="#e2d5b5" stroke-width="1.4"/>
      <!-- Bottom page-stack lip -->
      <rect x="25" y="106" width="76" height="5.5" rx="2.5" fill="#f3ebd6"/>
      <line x1="28" y1="108.8" x2="98" y2="108.8" stroke="#d5c8a8" stroke-width="1.2"/>
    </g>

    <!-- Crimson double bookmark ribbon peeking down bottom-left -->
    <path d="M 33,104 L 44,104 L 44,124 L 38.5,118.5 L 33,124 Z" fill="#e01b24"/>
    <path d="M 46,104 L 54,104 L 54,120 L 50,116 L 46,120 Z" fill="#a51d2d"/>

    <!-- Manuscript lines & golden highlight bar -->
    <rect x="33" y="54" width="58" height="10" rx="3" fill="#fde047" opacity="0.82"/>
    <g fill="#a8a29e">
      <rect x="35" y="43" width="54" height="3.2" rx="1.6"/>
      <rect x="35" y="57.5" width="52" height="3.2" rx="1.6" fill="#475569"/>
      <rect x="35" y="71" width="54" height="3.2" rx="1.6"/>
      <rect x="35" y="81" width="46" height="3.2" rx="1.6"/>
      <rect x="35" y="91" width="34" height="3.2" rx="1.6"/>
    </g>
    {brand}

    <!-- Ultra-sharp GNOME Emerald & Silver Quill Pen sweeping diagonally across lower-right -->
    <g filter="url(#gsh2)">
      <path d="M 58,118 C 72,102 82,88 96,74 C 110,60 118,50 123,41 C 109,47 95,55 83,68 L 86,74 L 78,75 C 70,84 68,94 72,100 L 58,118 Z"
            fill="none" stroke="#ffffff" stroke-width="5.0" stroke-linejoin="round"/>
      <path d="M 69,102 C 66,91 70,79 80,70 L 87,73 L 84,65 C 96,54 110,47 123,41 C 116,56 106,70 93,81 L 87,79 L 90,86 C 82,94 75,99 69,102 Z"
            fill="#f8fafc" stroke="#16a34a" stroke-width="2.8" stroke-linejoin="round"/>
      <path d="M 56,119 C 72,100 94,73 118,47" fill="none" stroke="#15803d" stroke-width="2.5" stroke-linecap="round"/>
      <path d="M 81,84 L 91,71 M 89,76 L 101,63 M 97,68 L 109,56" fill="none" stroke="#22c55e" stroke-width="1.5" stroke-linecap="round"/>
    </g>
    </svg>"""


def build_filetype_sheet(out_path: Path, inscribed: bool) -> None:
    variants = [
        ("T1 — Tango Classic (Glossy Pill)", "t1"),
        ("T2 — Tango + Flat Crisp Chip (Screenshot Style)", "t2"),
        ("T3 — Tango + Flush Matte Footer Band", "t3"),
        ("T4 — Tango + Clean Printed Ink (No Box)", "t4"),
        ("G1 — GNOME Desktop Icons + Flat Crisp Chip", "g1"),
        ("G2 — GNOME Desktop Icons + Flush Matte Band", "g2"),
    ]
    pad = 28
    label_w = 348
    col_w = 185
    row_h = 138
    header_h = 72
    w = pad * 2 + label_w + len(SPECS) * col_w * 2 + 28
    h = header_h + len(variants) * row_h + pad

    sheet = Image.new("RGBA", (w, h), (247, 248, 250, 255))
    d = ImageDraw.Draw(sheet, "RGBA")
    f_title = load_bold_font(22)
    f_sub = load_bold_font(15)
    f_row = load_bold_font(14)

    light_x0 = pad + label_w
    dark_x0 = light_x0 + len(SPECS) * col_w + 24
    d.rounded_rectangle((dark_x0 - 12, header_h - 32, w - pad + 8, h - pad + 8), radius=14, fill=(30, 33, 40, 255))

    edition = 'Version B — WITH "Ecclesia PDF" Inscribed (Wiki-name.svg Style)' if inscribed else 'Version A — Clean (Without "Ecclesia PDF" Name) · Blue Markdown'
    d.text((pad, 14), f"File-Type Icons (PDF · DJVU · Blue MD) — {edition}", font=f_title, fill=(20, 26, 38, 255))
    d.text((light_x0 + 8, header_h - 24), "Light Explorer (92px + 32px)", font=f_sub, fill=(45, 55, 72, 255))
    d.text((dark_x0 + 8, header_h - 24), "Dark Explorer (92px + 32px)", font=f_sub, fill=(224, 230, 242, 255))

    for r_idx, (v_label, v_key) in enumerate(variants):
        ry = header_h + r_idx * row_h
        if r_idx > 0:
            d.line([(pad, ry), (dark_x0 - 20, ry)], fill=(220, 224, 232, 255), width=1)
            d.line([(dark_x0, ry), (w - pad, ry)], fill=(54, 59, 70, 255), width=1)
        d.text((pad, ry + row_h // 2 - 10), v_label, font=f_row, fill=(28, 34, 46, 255))

        for c_idx, spec in enumerate(SPECS):
            svg = make_filetype_svg(spec, v_key, inscribed=inscribed)
            ic92 = svg_to_pil(svg, 92)
            ic32 = svg_to_pil(svg, 32)
            lx = light_x0 + c_idx * col_w + 16
            sheet.alpha_composite(ic92, (lx, ry + 12))
            sheet.alpha_composite(ic32, (lx + 100, ry + 70))
            d.text((lx + 28, ry + 108), f".{spec.key}", font=f_row, fill=(52, 60, 74, 255))

            dx = dark_x0 + c_idx * col_w + 16
            sheet.alpha_composite(ic92, (dx, ry + 12))
            sheet.alpha_composite(ic32, (dx + 100, ry + 70))
            d.text((dx + 28, ry + 108), f".{spec.key}", font=f_row, fill=(216, 222, 234, 255))

    out_path.parent.mkdir(parents=True, exist_ok=True)
    sheet.convert("RGB").save(out_path, format="PNG", optimize=True)


def build_app_icons_sheet(out_path: Path) -> None:
    concepts = [
        ("App T1 — Tango × Unione3", "Stacked Sheets, Ribbons & Gold Nib", app_svg_tango_unione),
        ("App T2 — Tango × Scroll", "Parchment Scroll, Ribbon & Emerald Quill", app_svg_tango_scroll_quill),
        ("App G1 — GNOME × Unione3", "Tactile Sheet Stack & Brass Nib", app_svg_gnome_unione_stack),
        ("App G2 — GNOME × Folio", "Scholarly Folio, Ribbon & Emerald Quill", app_svg_gnome_folio_quill),
    ]
    pad = 28
    card_w = 340
    gap = 22
    w = pad * 2 + len(concepts) * card_w + (len(concepts) - 1) * gap
    h = 740

    sheet = Image.new("RGBA", (w, h), (247, 248, 250, 255))
    d = ImageDraw.Draw(sheet, "RGBA")
    f_title = load_bold_font(22)
    f_card = load_bold_font(16)
    f_sub = load_bold_font(13)

    d.text((pad, 16), 'EcclesiaPDF — 4 Razor-Sharp Vector App Icons (Clean Top · "Ecclesia PDF" Inscribed Bottom)', font=f_title, fill=(20, 26, 38, 255))

    for idx, (title, subtitle, fn) in enumerate(concepts):
        cx0 = pad + idx * (card_w + gap)
        clean_svg = fn(inscribed=False)
        brand_svg = fn(inscribed=True)

        # Light card — Clean version
        d.rounded_rectangle((cx0, 62, cx0 + card_w, 378), radius=14, fill=(255, 255, 255, 255), outline=(216, 222, 232, 255), width=2)
        sheet.alpha_composite(svg_to_pil(clean_svg, 176), (cx0 + 18, 82))
        sheet.alpha_composite(svg_to_pil(clean_svg, 72), (cx0 + 218, 96))
        sheet.alpha_composite(svg_to_pil(clean_svg, 36), (cx0 + 236, 188))
        d.text((cx0 + 20, 274), title, font=f_card, fill=(20, 26, 38, 255))
        d.text((cx0 + 20, 298), subtitle, font=f_sub, fill=(84, 94, 110, 255))
        d.text((cx0 + 20, 344), "Version A: Clean (No Name)", font=f_sub, fill=(37, 99, 235, 255))

        # Dark card — Inscribed "Ecclesia PDF" version
        d.rounded_rectangle((cx0, 396, cx0 + card_w, 712), radius=14, fill=(28, 31, 38, 255), outline=(56, 62, 76, 255), width=2)
        sheet.alpha_composite(svg_to_pil(brand_svg, 176), (cx0 + 18, 416))
        sheet.alpha_composite(svg_to_pil(brand_svg, 72), (cx0 + 218, 430))
        sheet.alpha_composite(svg_to_pil(brand_svg, 36), (cx0 + 236, 522))
        d.text((cx0 + 20, 610), f'{title} — Inscribed', font=f_card, fill=(238, 242, 248, 255))
        d.text((cx0 + 20, 634), 'Version B: With "Ecclesia PDF" + Dark BG', font=f_sub, fill=(168, 178, 196, 255))

    out_path.parent.mkdir(parents=True, exist_ok=True)
    sheet.convert("RGB").save(out_path, format="PNG", optimize=True)


def main() -> None:
    art = Path(r"C:\Users\abelo\.gemini\antigravity\brain\709b9083-b09c-4fd1-ab6e-58ce3b2aeada")
    p1 = art / "filetype_v2_clean_blue_md.png"
    p2 = art / "filetype_v2_inscribed_ecclesia_pdf.png"
    p3 = art / "app_icons_v2_sharp_vector.png"
    build_filetype_sheet(p1, inscribed=False)
    print("WROTE", p1)
    build_filetype_sheet(p2, inscribed=True)
    print("WROTE", p2)
    build_app_icons_sheet(p3)
    print("WROTE", p3)


if __name__ == "__main__":
    main()
