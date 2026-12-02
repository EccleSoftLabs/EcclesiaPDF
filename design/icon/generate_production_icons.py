"""Generate production Windows .ico and UI preview assets for Ecclesia PDF:
  - Main App Icon (S1): packaging/windows/ecclesiapdf.ico + crates/ecclesia-app/assets/app-icon-64.png
  - All 15 supported filetype icons in ALL THREE selectable packs:
      * T3 (Default): Tango + Flush Matte Footer Band + tightened "Ecclesia PDF" inscribed card
      * T1 (Settings Option): Tango Classic + Glossy Pill Footer + tightened "Ecclesia PDF" inscribed card
      * G2 (Settings Option): GNOME Desktop Icons + Flush Matte Footer Band + tightened "Ecclesia PDF" inscribed card
  - Compact 48x48 Settings UI preview PNGs in crates/ecclesia-app/assets/icons/filetypes/
  - Visual QA contact sheet in dev notes/dev icons/app_and_filetype_explorations/production_t3_t1_g2_all_15.png
"""
from __future__ import annotations

import concurrent.futures
import io
import os
import struct
import sys
import zlib
from dataclasses import dataclass
from pathlib import Path

import cairocffi
import cairosvg
import cairosvg.parser
import cairosvg.surface
import numpy as np
from PIL import Image, ImageDraw, ImageFont

try:
    import zopfli.zlib as _zopfli_zlib
except ImportError:  # pragma: no cover - optional extra compression
    _zopfli_zlib = None

REPO = Path(r"C:\dev\EcclesiaPDF")
sys.path.insert(0, str(REPO / "design" / "icon"))
from render_svg_explorations import (  # noqa: E402
    app_svg_gnome_unione_stack,
    app_svg_tango_unione,
)


class _VectorTextContext(cairocffi.Context):
    """Converts SVG <text> fills to true vector glyph outlines so Cairo renders crisp grayscale
    anti-aliasing instead of Windows GDI ClearType RGB subpixel fringes."""

    def show_text(self, text: str) -> None:
        self.text_path(text)
        self.fill()


class _CrispPNGSurface(cairosvg.surface.PNGSurface):
    def set_context_size(self, width, height, viewbox, tree) -> None:
        self.context = _VectorTextContext(self.cairo)
        self.context.scale(self.device_units_per_user_units, self.device_units_per_user_units)
        self.context.set_antialias(cairocffi.ANTIALIAS_BEST)
        super().set_context_size(width, height, viewbox, tree)


def render_crisp_svg(svg_text: str, size: int) -> Image.Image:
    """Renders SVG at exact pixel size with vector-path text and ANTIALIAS_BEST (zero ClearType fringes)."""
    tree = cairosvg.parser.Tree(bytestring=svg_text.encode("utf-8"))
    out = io.BytesIO()
    surf = _CrispPNGSurface(tree, out, dpi=96, output_width=size, output_height=size)
    surf.finish()
    return Image.open(io.BytesIO(out.getvalue())).convert("RGBA")


def _png_chunk(ctype: bytes, cdata: bytes) -> bytes:
    return struct.pack(">I", len(cdata)) + ctype + cdata + struct.pack(">I", zlib.crc32(ctype + cdata) & 0xFFFFFFFF)


def _zopfli_recompress_png(png_bytes: bytes, iterations: int = 5) -> bytes:
    """Losslessly recompresses a PNG's IDAT stream with zopfli if available."""
    if _zopfli_zlib is None or iterations <= 0 or not png_bytes.startswith(b"\x89PNG\r\n\x1a\n"):
        return png_bytes
    pos = 8
    kept_before: list[bytes] = []
    idat_parts: list[bytes] = []
    kept_after: list[bytes] = []
    seen_idat = False
    while pos < len(png_bytes):
        length = struct.unpack_from(">I", png_bytes, pos)[0]
        ctype = png_bytes[pos + 4 : pos + 8]
        cdata = png_bytes[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IDAT":
            seen_idat = True
            idat_parts.append(cdata)
        elif ctype in (b"IHDR", b"PLTE", b"tRNS", b"IEND"):
            ch = _png_chunk(ctype, cdata)
            (kept_after if seen_idat else kept_before).append(ch)
    orig_idat = b"".join(idat_parts)
    raw_scanlines = zlib.decompress(orig_idat)
    z_idat = _zopfli_zlib.compress(raw_scanlines, numiterations=iterations)
    best_idat = z_idat if len(z_idat) < len(orig_idat) else orig_idat
    out = b"\x89PNG\r\n\x1a\n" + b"".join(kept_before) + _png_chunk(b"IDAT", best_idat) + b"".join(kept_after)
    return out if len(out) < len(png_bytes) else png_bytes


def _optimize_palette_png(q_im: Image.Image, zopfli_iters: int = 0) -> bytes:
    """Writes a pixel-exact indexed PNG stripping unused PLTE slots, sorting translucent entries
    first to minimize tRNS, testing PNG scanline filters (None/Sub/Up), and optionally using zopfli."""
    arr = np.array(q_im, dtype=np.uint8)
    h, w = arr.shape
    raw_pal = q_im.getpalette(rawmode="RGBA")
    if raw_pal is None:
        rgb_pal = q_im.getpalette() or []
        rgba_pal = [(rgb_pal[i], rgb_pal[i + 1], rgb_pal[i + 2], 255) for i in range(0, len(rgb_pal), 3)]
        trns = q_im.info.get("transparency")
        if isinstance(trns, bytes):
            for i, a in enumerate(trns):
                if i < len(rgba_pal):
                    r, g, b, _ = rgba_pal[i]
                    rgba_pal[i] = (r, g, b, a)
    else:
        rgba_pal = [(raw_pal[i], raw_pal[i + 1], raw_pal[i + 2], raw_pal[i + 3]) for i in range(0, len(raw_pal), 4)]

    used_list = list(np.unique(arr))
    used_list.sort(
        key=lambda idx: (
            0 if rgba_pal[idx][3] < 255 else 1,
            rgba_pal[idx][3],
            0.299 * rgba_pal[idx][0] + 0.587 * rgba_pal[idx][1] + 0.114 * rgba_pal[idx][2],
        )
    )

    remap = np.zeros(256, dtype=np.uint8)
    new_pal: list[tuple[int, int, int, int]] = []
    for new_i, old_i in enumerate(used_list):
        remap[old_i] = new_i
        new_pal.append(rgba_pal[old_i])
    remapped = remap[arr]

    bit_depth = 4 if len(new_pal) <= 16 else 8
    if bit_depth == 4:
        w_pad = (w + 1) // 2
        out_m = np.zeros((h, w_pad + 1), dtype=np.uint8)
        m2 = np.pad(remapped, ((0, 0), (0, 1))) if (w % 2 == 1) else remapped
        out_m[:, 1:] = (m2[:, 0::2] << 4) | m2[:, 1::2]
        candidates_raw = [out_m.tobytes()]
    else:
        none_m = np.zeros((h, w + 1), dtype=np.uint8)
        none_m[:, 1:] = remapped
        sub_m = np.zeros((h, w + 1), dtype=np.uint8)
        sub_m[:, 0] = 1
        sub_m[:, 1] = remapped[:, 0]
        sub_m[:, 2:] = (remapped[:, 1:].astype(np.int16) - remapped[:, :-1].astype(np.int16)) & 0xFF
        up_m = np.zeros((h, w + 1), dtype=np.uint8)
        up_m[:, 0] = 2
        up_m[0, 1:] = remapped[0]
        up_m[1:, 1:] = (remapped[1:].astype(np.int16) - remapped[:-1].astype(np.int16)) & 0xFF
        candidates_raw = [none_m.tobytes(), sub_m.tobytes(), up_m.tobytes()]

    best_raw = min(candidates_raw, key=lambda r: len(zlib.compress(r, 9)))
    idat_std = zlib.compress(best_raw, 9)
    if _zopfli_zlib is not None and zopfli_iters > 0:
        idat_z = _zopfli_zlib.compress(best_raw, numiterations=zopfli_iters)
        idat_data = idat_z if len(idat_z) < len(idat_std) else idat_std
    else:
        idat_data = idat_std

    ihdr = struct.pack(">IIBBBBB", w, h, bit_depth, 3, 0, 0, 0)
    plte = bytes(c for r, g, b, _ in new_pal for c in (r, g, b))
    alphas = [a for _, _, _, a in new_pal]
    while alphas and alphas[-1] == 255:
        alphas.pop()

    parts = [b"\x89PNG\r\n\x1a\n", _png_chunk(b"IHDR", ihdr), _png_chunk(b"PLTE", plte)]
    if alphas:
        parts.append(_png_chunk(b"tRNS", bytes(alphas)))
    parts.append(_png_chunk(b"IDAT", idat_data))
    parts.append(_png_chunk(b"IEND", b""))
    return b"".join(parts)


def encode_optimized_png(im: Image.Image, quantize_colors: int | None = 128, zopfli_iters: int = 5) -> bytes:
    """Encodes an RGBA image as the smallest crisp PNG (palette-optimized when smaller than lossless RGBA)."""
    buf_rgba = io.BytesIO()
    im.save(buf_rgba, format="PNG", compress_level=9, optimize=True)
    rgba_std = buf_rgba.getvalue()
    if quantize_colors is not None:
        q = im.quantize(colors=quantize_colors, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE)
        pal_std = _optimize_palette_png(q, zopfli_iters=0)
        if len(pal_std) < len(rgba_std):
            if zopfli_iters > 0:
                pal_z = _optimize_palette_png(q, zopfli_iters=zopfli_iters)
                return pal_z if len(pal_z) < len(pal_std) else pal_std
            return pal_std
    if zopfli_iters > 0:
        return _zopfli_recompress_png(rgba_std, iterations=zopfli_iters)
    return rgba_std


@dataclass(frozen=True)
class ProdFtSpec:
    id: str          # filename stem (e.g. "pdf", "md", "img")
    label: str       # footer badge label (e.g. "PDF", "MD", "EXPDF")
    glyph: str       # center glyph kind
    # Tango palette (light, mid, dark, chip/footer)
    t_light: str
    t_mid: str
    t_dark: str
    t_footer: str
    # GNOME palette (light, mid, footer)
    g_light: str
    g_mid: str
    g_footer: str


# Order matches RT_GROUP_ICON 2..=16 (T3), 17..=31 (G2), and 32..=46 (T1) in build.rs & associations.rs
SPECS: list[ProdFtSpec] = [
    ProdFtSpec("pdf",   "PDF",   "doc",    "#ef2929", "#cc0000", "#8b0000", "#c81e1e", "#f66151", "#e01b24", "#c01c28"),
    ProdFtSpec("md",    "MD",    "md",     "#5ca4f6", "#1e6fd9", "#12428c", "#1d68cc", "#62a0ea", "#2b7de9", "#1c71d8"),
    ProdFtSpec("epub",  "EPUB",  "book",   "#8ae234", "#4e9a06", "#2e6404", "#3d8505", "#57e389", "#2ec27e", "#26a269"),
    ProdFtSpec("djvu",  "DJVU",  "layers", "#ad7fa8", "#75507b", "#4e2a5c", "#6c4375", "#c061cb", "#9141ac", "#813d9c"),
    ProdFtSpec("xps",   "XPS",   "grid",   "#729fcf", "#3465a4", "#204a87", "#2c5a96", "#62a0ea", "#3584e4", "#1c71d8"),
    ProdFtSpec("oxps",  "OXPS",  "open",   "#5b86c5", "#25508e", "#163566", "#1f4780", "#4d8be0", "#1c71d8", "#1a5fb4"),
    ProdFtSpec("cbz",   "CBZ",   "comic",  "#fcaf3e", "#f57900", "#a84a00", "#d96800", "#ffa348", "#ff7800", "#e66100"),
    ProdFtSpec("cbr",   "CBR",   "panels", "#fce94f", "#c4a000", "#7d6200", "#b08d00", "#f8e45c", "#e5a50a", "#c68a00"),
    ProdFtSpec("mobi",  "MOBI",  "tablet", "#38b2ac", "#0b7a75", "#064e4b", "#0a6b66", "#4fd1c5", "#1e9a8a", "#147d70"),
    ProdFtSpec("prc",   "PRC",   "bmark",  "#e08b4f", "#a8551f", "#6e340e", "#944818", "#e59866", "#b86b2a", "#9c561c"),
    ProdFtSpec("fb2",   "FB2",   "nib",    "#7e7cd6", "#4c4a9c", "#2d2b6b", "#42408c", "#8e88e0", "#5d54b8", "#4a42a0"),
    ProdFtSpec("svg",   "SVG",   "bezier", "#38bdf8", "#0891b2", "#065f75", "#077d99", "#5cc8f2", "#06a6c7", "#0588a6"),
    ProdFtSpec("html",  "HTML",  "code",   "#f97352", "#dc4925", "#942b10", "#c93f1e", "#ff8450", "#e65322", "#c84014"),
    ProdFtSpec("expdf", "EXPDF", "star",   "#e05266", "#9b1c31", "#5e0d1b", "#8a162a", "#e65c70", "#a51d2d", "#861524"),
    ProdFtSpec("img",   "IMG",   "image",  "#e879b9", "#b83280", "#751a50", "#a3286f", "#dc77d8", "#c061cb", "#9a3fa6"),
]


def center_glyph_svg(kind: str, cx: float, cy: float, s: float, shadow: str) -> str:
    if kind == "doc":
        shapes = """
        <path d="M-9,-12 L4,-12 L10,-6 L10,12 L-9,12 Z" fill="none" stroke="CURRENT" stroke-width="2.4" stroke-linejoin="round"/>
        <path d="M3.5,-12 L3.5,-5.5 L10,-5.5" fill="none" stroke="CURRENT" stroke-width="2.1" stroke-linejoin="round"/>
        <line x1="-5" y1="-2" x2="6" y2="-2" stroke="CURRENT" stroke-width="2.1" stroke-linecap="round"/>
        <line x1="-5" y1="3" x2="6" y2="3" stroke="CURRENT" stroke-width="2.1" stroke-linecap="round"/>
        <line x1="-5" y1="8" x2="2.5" y2="8" stroke="CURRENT" stroke-width="2.1" stroke-linecap="round"/>
        """
    elif kind == "md":
        shapes = """
        <path d="M-12,8.5 L-12,-8.5 L-6,-0.5 L0,-8.5 L0,8.5" fill="none" stroke="CURRENT" stroke-width="3.0" stroke-linecap="round" stroke-linejoin="round"/>
        <line x1="8.5" y1="-8.5" x2="8.5" y2="7" stroke="CURRENT" stroke-width="3.0" stroke-linecap="round"/>
        <path d="M4,2.5 L8.5,8.5 L13,2.5" fill="none" stroke="CURRENT" stroke-width="3.0" stroke-linecap="round" stroke-linejoin="round"/>
        """
    elif kind == "book":
        shapes = """
        <path d="M0,-8 C-4,-10.5 -9,-10.5 -12,-8.5 L-12,8.5 C-9,6.5 -4,6.5 0,9 C4,6.5 9,6.5 12,8.5 L12,-8.5 C9,-10.5 4,-10.5 0,-8 Z" fill="none" stroke="CURRENT" stroke-width="2.3" stroke-linejoin="round"/>
        <line x1="0" y1="-8" x2="0" y2="9" stroke="CURRENT" stroke-width="2.2" stroke-linecap="round"/>
        """
    elif kind == "layers":
        shapes = """
        <rect x="-10.5" y="-10" width="14.5" height="16.5" rx="2" fill="none" stroke="CURRENT" stroke-width="2.2"/>
        <path d="M-5.5,6.5 L-5.5,10 L10,10 L10,-6 L4,-6" fill="none" stroke="CURRENT" stroke-width="2.2" stroke-linejoin="round"/>
        <line x1="-7" y1="-4.5" x2="0.5" y2="-4.5" stroke="CURRENT" stroke-width="1.9" stroke-linecap="round"/>
        <line x1="-7" y1="0" x2="0.5" y2="0" stroke="CURRENT" stroke-width="1.9" stroke-linecap="round"/>
        """
    elif kind == "grid":
        shapes = """
        <rect x="-10" y="-10" width="8" height="8" rx="1.6" fill="none" stroke="CURRENT" stroke-width="2.2"/>
        <rect x="2" y="-10" width="8" height="8" rx="1.6" fill="none" stroke="CURRENT" stroke-width="2.2"/>
        <rect x="-10" y="2" width="8" height="8" rx="1.6" fill="none" stroke="CURRENT" stroke-width="2.2"/>
        <rect x="2" y="2" width="8" height="8" rx="1.6" fill="none" stroke="CURRENT" stroke-width="2.2"/>
        """
    elif kind == "open":
        shapes = """
        <polygon points="0,-11 11,-5 0,1 -11,-5" fill="none" stroke="CURRENT" stroke-width="2.2" stroke-linejoin="round"/>
        <path d="M-11,1.5 L0,7.5 L11,1.5 M-11,6.5 L0,12.5 L11,6.5" fill="none" stroke="CURRENT" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>
        """
    elif kind == "comic":
        shapes = """
        <path d="M-11,-9 L11,-9 Q13,-9 13,-7 L13,4 Q13,6 11,6 L-1,6 L-7,12 L-6,6 L-11,6 Q-13,6 -13,4 L-13,-7 Q-13,-9 -11,-9 Z" fill="none" stroke="CURRENT" stroke-width="2.3" stroke-linejoin="round"/>
        <circle cx="-5" cy="-1.5" r="1.7" fill="CURRENT"/>
        <circle cx="0" cy="-1.5" r="1.7" fill="CURRENT"/>
        <circle cx="5" cy="-1.5" r="1.7" fill="CURRENT"/>
        """
    elif kind == "panels":
        shapes = """
        <rect x="-11" y="-10" width="22" height="20" rx="2.5" fill="none" stroke="CURRENT" stroke-width="2.3"/>
        <line x1="-11" y1="0" x2="11" y2="0" stroke="CURRENT" stroke-width="2.1"/>
        <line x1="0" y1="0" x2="0" y2="10" stroke="CURRENT" stroke-width="2.1"/>
        """
    elif kind == "tablet":
        shapes = """
        <rect x="-9" y="-12" width="18" height="24" rx="2.6" fill="none" stroke="CURRENT" stroke-width="2.3"/>
        <line x1="-4.5" y1="-6" x2="4.5" y2="-6" stroke="CURRENT" stroke-width="2.0" stroke-linecap="round"/>
        <line x1="-4.5" y1="-1" x2="4.5" y2="-1" stroke="CURRENT" stroke-width="2.0" stroke-linecap="round"/>
        <circle cx="0" cy="7.5" r="1.5" fill="CURRENT"/>
        """
    elif kind == "bmark":
        shapes = """
        <path d="M-7.5,-11 L7.5,-11 L7.5,11 L0,5.5 L-7.5,11 Z" fill="none" stroke="CURRENT" stroke-width="2.5" stroke-linejoin="round"/>
        """
    elif kind == "nib":
        shapes = """
        <path d="M0,-12 L8,1 L4.5,10.5 L-4.5,10.5 L-8,1 Z" fill="none" stroke="CURRENT" stroke-width="2.3" stroke-linejoin="round"/>
        <line x1="0" y1="-11" x2="0" y2="1" stroke="CURRENT" stroke-width="2.1"/>
        <circle cx="0" cy="1.5" r="2.0" fill="CURRENT"/>
        """
    elif kind == "bezier":
        shapes = """
        <path d="M-11,8 C-11,-5 11,-5 11,8" fill="none" stroke="CURRENT" stroke-width="2.4" stroke-linecap="round"/>
        <line x1="-11" y1="-7" x2="11" y2="-7" stroke="CURRENT" stroke-width="1.9" stroke-linecap="round"/>
        <circle cx="-11" cy="-7" r="2.3" fill="CURRENT"/>
        <circle cx="11" cy="-7" r="2.3" fill="CURRENT"/>
        <rect x="-2.8" y="-9.8" width="5.6" height="5.6" rx="1" fill="CURRENT"/>
        """
    elif kind == "code":
        shapes = """
        <path d="M-5.5,-7 L-12,0 L-5.5,7 M5.5,-7 L12,0 L5.5,7 M1.8,-9 L-1.8,9" fill="none" stroke="CURRENT" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/>
        """
    elif kind == "star":
        shapes = """
        <polygon points="0,-11.5 3.3,-3.8 11.5,-3.2 5.1,2.2 7.1,10.2 0,5.8 -7.1,10.2 -5.1,2.2 -11.5,-3.2 -3.3,-3.8" fill="none" stroke="CURRENT" stroke-width="2.3" stroke-linejoin="round"/>
        """
    else:  # image
        shapes = """
        <rect x="-11.5" y="-9.5" width="23" height="19" rx="2.4" fill="none" stroke="CURRENT" stroke-width="2.3"/>
        <circle cx="-5.5" cy="-3.5" r="2.2" fill="CURRENT"/>
        <path d="M-10.5,7 L-3.5,0.5 L1.5,5 L5.5,1 L10.5,7" fill="none" stroke="CURRENT" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>
        """
    sh = shapes.replace("CURRENT", shadow)
    fg = shapes.replace("CURRENT", "#ffffff")
    return (
        f'<g transform="translate({cx + 0.6:.2f},{cy + 1.2:.2f}) scale({s:.3f})" opacity="0.45">{sh}</g>'
        f'<g transform="translate({cx:.2f},{cy:.2f}) scale({s:.3f})">{fg}</g>'
    )


def inscribed_name_card_vector_svg(style: str, accent: str) -> str:
    """Pure-vector inscribed 'Ecclesia PDF' header nameplate with layered vector drop shadow
    (zero <feDropShadow> filters so rendering is 100% crisp vector math at every DPI)."""
    if style == "gnome":
        return f"""
        <g>
          <rect x="14.5" y="9.2" width="77" height="19.5" rx="5.2" fill="#141820" opacity="0.10"/>
          <rect x="15.0" y="8.4" width="76" height="19" rx="4.7" fill="#141820" opacity="0.16"/>
          <rect x="15" y="7" width="76" height="19" rx="4.5" fill="#ffffff" stroke="#5e5c64" stroke-width="2.1"/>
          <rect x="16.7" y="8.7" width="72.6" height="15.6" rx="3.0" fill="url(#card-sheen)"/>
          <circle cx="23.5" cy="16.5" r="3.9" fill="{accent}"/>
          <path d="M23.5,13.7 L25.2,16.8 L23.5,19.3 L21.8,16.8 Z" fill="#ffffff"/>
          <text x="30.2" y="20.3" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="9.9" fill="#1c1f24" letter-spacing="-0.25">Ecclesia PDF</text>
        </g>
        """
    return f"""
    <g>
      <rect x="14.0" y="9.3" width="77.5" height="20.5" rx="5.8" fill="#141820" opacity="0.11"/>
      <rect x="14.5" y="8.5" width="76.5" height="20" rx="5.2" fill="#141820" opacity="0.18"/>
      <rect x="14.5" y="7" width="76.5" height="20" rx="5" fill="#ffffff" stroke="#555753" stroke-width="2.3"/>
      <rect x="16.4" y="8.9" width="72.7" height="16.2" rx="3.2" fill="url(#card-sheen)"/>
      <path d="M16.4,12 C16.4,9.5 18.4,8.9 20.4,8.9 L85.1,8.9 C87.1,8.9 89.1,9.5 89.1,12 L89.1,16.5 C69,14 39,19 16.4,17 Z" fill="#ffffff" opacity="0.62"/>
      <circle cx="23.5" cy="17" r="4.2" fill="{accent}" stroke="#2e3436" stroke-width="0.9"/>
      <path d="M23.5,14.0 L25.3,17.2 L23.5,19.8 L21.7,17.2 Z" fill="#ffffff"/>
      <text x="30.4" y="20.7" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="10.0" fill="#111418" letter-spacing="-0.25">Ecclesia PDF</text>
    </g>
    """


def make_prod_filetype_svg(spec: ProdFtSpec, style: str) -> str:
    """Generates pure vector SVG (viewBox 0 0 128 128) for T3, T1, T4, G1, or G2 with tightened 'Ecclesia PDF' card."""
    is_gnome = style.startswith("g")
    is_t1 = style == "t1"
    is_t4 = style == "t4"
    is_g1 = style == "g1"
    is_g2 = style == "g2"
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
    accent = spec.g_footer if is_gnome else spec.t_footer
    defs = f"""
    <defs>
      <radialGradient id="gnd-sh" cx="50%" cy="50%" r="50%">
        <stop offset="0%" stop-color="#12161e" stop-opacity="0.38"/>
        <stop offset="100%" stop-color="#12161e" stop-opacity="0"/>
      </radialGradient>
      <radialGradient id="orb-sh-grad" cx="50%" cy="50%" r="50%">
        <stop offset="66%" stop-color="#101624" stop-opacity="0.34"/>
        <stop offset="85%" stop-color="#101624" stop-opacity="0.14"/>
        <stop offset="100%" stop-color="#101624" stop-opacity="0"/>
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

    # 1. Base page + subtle ruled lines + dog-ear fold
    if not is_gnome:
        parts.append('<ellipse cx="64" cy="118.5" rx="48" ry="6.5" fill="url(#gnd-sh)"/>')
        parts.append(f'<path d="{paper_path}" fill="url(#paper-tango)" stroke="{spec.t_dark}" stroke-width="2.4" stroke-linejoin="round"/>')
        parts.append(f'<path d="{inner_path}" fill="none" stroke="#ffffff" stroke-width="1.6" opacity="0.9"/>')
        parts.append('<g opacity="0.28" stroke="#6c737c" stroke-width="2.2" stroke-linecap="round">')
        for y_ln in (34, 43, 52, 61, 70):
            parts.append(f'<line x1="31" y1="{y_ln}" x2="{84 if y_ln == 34 else 97}" y2="{y_ln}"/>')
        parts.append('</g>')
        parts.append(f'<polygon points="{px1-fold},{py0+fold+3.5} {px1},{py0+fold+3.5} {px1-fold},{py0+4}" fill="#1a202c" opacity="0.16"/>')
        parts.append(f'<polygon points="{px1-fold},{py0} {px1},{py0+fold} {px1-fold},{py0+fold}" fill="#eceee9" stroke="{spec.t_dark}" stroke-width="2.0" stroke-linejoin="round"/>')
    else:
        parts.append('<ellipse cx="64" cy="119.5" rx="46" ry="5.5" fill="url(#gnd-sh)" opacity="0.72"/>')
        parts.append(f'<path d="{paper_path}" transform="translate(0,5.6)" fill="#141820" opacity="0.13"/>')
        parts.append(f'<path d="{paper_path}" transform="translate(0,4.2)" fill="#b8b6b0"/>')
        parts.append(f'<path d="{paper_path}" fill="url(#paper-gnome)" stroke="#8e8c86" stroke-width="1.8" stroke-linejoin="round"/>')
        parts.append('<g fill="#cbc9c2">')
        for i, y_ln in enumerate((30, 39, 48, 57, 66, 75)):
            rw = 52 if i == 0 else 68
            parts.append(f'<rect x="31" y="{y_ln}" width="{rw}" height="3.2" rx="1.6"/>')
        parts.append('</g>')
        parts.append(f'<polygon points="{px1-fold},{py0+fold+3.5} {px1},{py0+fold+3.5} {px1-fold},{py0+4}" fill="#000000" opacity="0.13"/>')
        parts.append(f'<polygon points="{px1-fold},{py0} {px1},{py0+fold} {px1-fold},{py0+fold}" fill="#deddda" stroke="#8e8c86" stroke-width="1.6" stroke-linejoin="round"/>')

    # 2. Center emblem
    orb_cy = 57.5
    if not is_gnome:
        orb_r = 24.5 if is_t4 else 23.0
        parts.append(f'<circle cx="64.6" cy="{orb_cy + 2.6}" r="{orb_r + 3.8}" fill="url(#orb-sh-grad)"/>')
        parts.append(f'<circle cx="64" cy="{orb_cy}" r="{orb_r}" fill="url(#orb-grad)" stroke="{spec.t_dark}" stroke-width="2.0"/>')
        parts.append(f'<circle cx="64" cy="{orb_cy}" r="{orb_r - 2.0}" fill="none" stroke="#ffffff" stroke-width="1.2" opacity="0.55"/>')
        parts.append(f'<ellipse cx="64" cy="{orb_cy - 8.2}" rx="{orb_r * 0.72:.1f}" ry="{orb_r * 0.44:.1f}" fill="url(#orb-gloss)"/>')
        parts.append(center_glyph_svg(spec.glyph, 64.0, orb_cy + 0.5, 1.02 if is_t4 else 0.96, spec.t_dark))
    elif is_g1:
        r_g = 22.0
        parts.append(f'<circle cx="64" cy="{orb_cy + 1.8}" r="{r_g}" fill="#000000" opacity="0.16"/>')
        parts.append(f'<circle cx="64" cy="{orb_cy}" r="{r_g}" fill="url(#g-disc)"/>')
        parts.append(center_glyph_svg(spec.glyph, 64.0, orb_cy + 0.5, 0.94, spec.g_footer))
    else:  # g2: GNOME rounded-square tile emblem + flush matte footer band
        box = 41.0
        bx, by = 64.0 - box / 2.0, orb_cy - box / 2.0
        parts.append(f'<rect x="{bx:.1f}" y="{by + 1.8:.1f}" width="{box:.1f}" height="{box:.1f}" rx="8.5" fill="#000000" opacity="0.16"/>')
        parts.append(f'<rect x="{bx:.1f}" y="{by:.1f}" width="{box:.1f}" height="{box:.1f}" rx="8.5" fill="url(#g-disc)"/>')
        parts.append(center_glyph_svg(spec.glyph, 64.0, orb_cy + 0.5, 0.94, spec.g_footer))

    # 3. Footer badge: T1 glossy pill | T4 clean ink | G1 flat rounded chip | T3 & G2 flush matte footer band
    n = len(spec.label)
    if is_t1:
        fs_pill = 18.5 if n <= 2 else (18.0 if n == 3 else (15.2 if n == 4 else 13.0))
        parts.append(f'<rect x="25" y="88" width="78" height="24" rx="6.5" fill="url(#t1-pill)" stroke="{spec.t_dark}" stroke-width="1.8"/>')
        parts.append('<rect x="27" y="90" width="74" height="9" rx="4" fill="#ffffff" opacity="0.22"/>')
        parts.append(f'<text x="64" y="106.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs_pill:.1f}" fill="#000000" opacity="0.35">{spec.label}</text>')
        parts.append(f'<text x="64" y="105.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs_pill:.1f}" fill="#ffffff">{spec.label}</text>')
    elif is_t4:
        fs_ink = 21.5 if n <= 2 else (20.0 if n == 3 else (17.2 if n == 4 else 14.8))
        parts.append(f'<text x="64" y="107.2" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs_ink:.1f}" fill="{spec.t_footer}" letter-spacing="0.4">{spec.label}</text>')
    elif is_g1:
        fs_chip = 18.5 if n <= 2 else (18.0 if n == 3 else (15.2 if n == 4 else 13.0))
        parts.append(f'<rect x="27" y="86" width="74" height="23" rx="5.2" fill="{spec.g_footer}"/>')
        parts.append(f'<text x="64" y="103.5" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs_chip:.1f}" fill="#ffffff">{spec.label}</text>')
    else:  # t3 & g2: flush matte footer band
        fs = 20.5 if n <= 2 else (19.0 if n == 3 else (16.5 if n == 4 else 14.0))
        band_y = 89 if not is_gnome else 87
        band_col = spec.g_footer if is_g2 else spec.t_footer
        border_col = "#8e8c86" if is_gnome else spec.t_dark
        border_w = 1.8 if is_gnome else 2.4
        parts.append('<g clip-path="url(#sheet-clip)">')
        parts.append(f'<rect x="{px0}" y="{band_y}" width="{px1 - px0}" height="{py1 - band_y + 2}" fill="{band_col}"/>')
        parts.append(f'<line x1="{px0}" y1="{band_y + 1}" x2="{px1}" y2="{band_y + 1}" stroke="#ffffff" stroke-width="1.4" opacity="0.35"/>')
        parts.append('</g>')
        parts.append(f'<path d="{paper_path}" fill="none" stroke="{border_col}" stroke-width="{border_w}" stroke-linejoin="round"/>')
        parts.append(f'<text x="64" y="{band_y + 20.8:.1f}" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-weight="800" font-size="{fs:.1f}" fill="#ffffff" letter-spacing="0.4">{spec.label}</text>')

    # 4. Tightened "Ecclesia PDF" inscribed header card (pure vector drop shadow)
    parts.append(inscribed_name_card_vector_svg("gnome" if is_gnome else "tango", accent))
    parts.append("</svg>")
    return "".join(parts)


def write_png_ico(
    svg_text: str,
    out_ico: Path,
    sizes: tuple[int, ...],
    quantize_colors: int | None = 40,
    crisp_vector_text: bool = False,
    optimize_palette: bool = False,
    zopfli_iters: int = 0,
) -> int:
    """Writes a multi-resolution Windows .ico with crisp PNG-compressed entries (supported by Windows Vista+ and Explorer).
    Returns file size in bytes."""
    entries: list[tuple[int, bytes]] = []
    for sz in sizes:
        if crisp_vector_text:
            im = render_crisp_svg(svg_text, sz)
            if optimize_palette:
                best = encode_optimized_png(im, quantize_colors=quantize_colors, zopfli_iters=zopfli_iters)
            else:
                buf_rgba = io.BytesIO()
                im.save(buf_rgba, format="PNG", compress_level=9, optimize=True)
                best = buf_rgba.getvalue()
                if quantize_colors is not None:
                    q = im.quantize(colors=quantize_colors, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE)
                    buf_q = io.BytesIO()
                    q.save(buf_q, format="PNG", compress_level=9, optimize=True)
                    cand = buf_q.getvalue()
                    if len(cand) < len(best):
                        best = cand
        else:
            png_bytes = cairosvg.svg2png(bytestring=svg_text.encode("utf-8"), output_width=sz, output_height=sz)
            im = Image.open(io.BytesIO(png_bytes)).convert("RGBA")
            buf_rgba = io.BytesIO()
            im.save(buf_rgba, format="PNG", compress_level=9, optimize=True)
            best = buf_rgba.getvalue() if len(buf_rgba.getvalue()) < len(png_bytes) else png_bytes
            if quantize_colors is not None:
                q = im.quantize(colors=quantize_colors, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE)
                buf_q = io.BytesIO()
                q.save(buf_q, format="PNG", compress_level=9, optimize=True)
                cand = buf_q.getvalue()
                if len(cand) < len(best):
                    best = cand
        entries.append((sz, best))

    # Build ICONDIR + ICONDIRENTRY[] + PNG payloads
    out = bytearray()
    out.extend(struct.pack("<HHH", 0, 1, len(entries)))
    offset = 6 + 16 * len(entries)
    for sz, payload in entries:
        dim = 0 if sz >= 256 else sz
        out.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(payload), offset))
        offset += len(payload)
    for _, payload in entries:
        out.extend(payload)

    out_ico.parent.mkdir(parents=True, exist_ok=True)
    data = bytes(out)
    if not out_ico.exists() or out_ico.read_bytes() != data:
        out_ico.write_bytes(data)
    return len(data)


def _generate_filetype_task(args: tuple[str, int, str, str]) -> tuple[str, str, int, bytes]:
    """Worker for parallel generation of one filetype .ico (+ optional 48x48 UI PNG and 96px QA image)."""
    style, spec_idx, ft_root_s, preview_dir_s = args
    spec = SPECS[spec_idx]
    ft_root = Path(ft_root_s)
    preview_dir = Path(preview_dir_s)
    svg = make_prod_filetype_svg(spec, style)
    ico_path = ft_root / style / f"{spec.id}.ico"
    # Full Windows HiDPI frame set: 16, 24, 32, 48, 64, 256 (crisp at 100%/125%/150%/175%/200% DPI).
    # 128-color FASTOCTREE + minimal PLTE/tRNS + zopfli keeps all 75 icons ~532 KB in LZX:21 CAB.
    sz_b = write_png_ico(
        svg,
        ico_path,
        (16, 24, 32, 48, 64, 256),
        quantize_colors=128,
        crisp_vector_text=True,
        optimize_palette=True,
        zopfli_iters=5,
    )

    # Save Settings UI 48x48 preview PNGs for PDF, MD, DJVU across all 5 packs
    if spec.id in ("pdf", "md", "djvu"):
        p48 = preview_dir / f"{style}-{spec.id}.png"
        im48 = render_crisp_svg(svg, 48)
        data48 = encode_optimized_png(im48, quantize_colors=128, zopfli_iters=5)
        if not p48.exists() or p48.read_bytes() != data48:
            p48.write_bytes(data48)

    # Render crisp 96px copy for visual QA sheet
    im96 = render_crisp_svg(svg, 96)
    buf96 = io.BytesIO()
    im96.save(buf96, format="PNG")
    return style, spec.id, sz_b, buf96.getvalue()


def main() -> None:
    # 1. Main App Icon (S1): keep untouched at (16, 32, 48, 256) full RGBA PNG (required by build-msi.ps1 Read-PngRgba)
    app_ico = REPO / "packaging" / "windows" / "ecclesiapdf.ico"
    if app_ico.exists():
        app_ico_sz = app_ico.stat().st_size
        print(f"KEPT {app_ico} untouched ({app_ico_sz / 1024:.1f} KB)")
    else:
        s1_svg = (REPO / "design" / "icon" / "ecclesiapdf-s1.svg").read_text(encoding="utf-8")
        app_ico_sz = write_png_ico(s1_svg, app_ico, (16, 32, 48, 256), quantize_colors=None)
        print(f"WROTE {app_ico} ({app_ico_sz / 1024:.1f} KB)")

    # 1b. Optional Main App Icons (RT_GROUP_ICON 77..=80): App T1, App T1 Inscribed, App G1, App G1 Inscribed
    opt_app_dir = REPO / "packaging" / "windows" / "app_icons"
    opt_app_dir.mkdir(parents=True, exist_ok=True)
    opt_ui_dir = REPO / "crates" / "ecclesia-app" / "assets" / "icons" / "app"
    opt_ui_dir.mkdir(parents=True, exist_ok=True)

    scroll_dir = REPO / "dev notes" / "dev icons" / "app_and_filetype_explorations" / "scroll_variants"
    opt_app_specs: list[tuple[str, str, int, str]] = [
        ("app-s2", "S2 — Shiny Scroll Left Tilt", 85, (scroll_dir / "s2.svg").read_text(encoding="utf-8")),
        ("app-s3", "S3 — Shiny Scroll Crimson Ribbon", 86, (scroll_dir / "s3.svg").read_text(encoding="utf-8")),
        ("app-s6", "S6 — Shiny Scroll Slate Parchment", 87, (scroll_dir / "s6.svg").read_text(encoding="utf-8")),
        ("app-v1", "V1 — Scroll Classic (Right Tilt)", 81, (scroll_dir / "v1.svg").read_text(encoding="utf-8")),
        ("app-v2", "V2 — Scroll Left Tilt", 82, (scroll_dir / "v2.svg").read_text(encoding="utf-8")),
        ("app-v3", "V3 — Scroll Crimson Ribbon", 83, (scroll_dir / "v3.svg").read_text(encoding="utf-8")),
        ("app-v6", "V6 — Scroll Slate Parchment", 84, (scroll_dir / "v6.svg").read_text(encoding="utf-8")),
        ("app-t1", "App T1 — Tango Stack", 77, app_svg_tango_unione(inscribed=False)),
        ("app-t1-inscribed", 'App T1 — "Ecclesia PDF"', 78, app_svg_tango_unione(inscribed=True)),
        ("app-g1", "App G1 — GNOME Stack", 79, app_svg_gnome_unione_stack(inscribed=False)),
        ("app-g1-inscribed", 'App G1 — "Ecclesia PDF"', 80, app_svg_gnome_unione_stack(inscribed=True)),
    ]
    opt_ico_total = 0
    opt_png_total = 0
    app_preview_svgs: list[tuple[str, str, str, Image.Image, Image.Image]] = []

    # Load S1 preview at 128px and 32px from the untouched production .ico (or SVG)
    s1_svg_path = REPO / "design" / "icon" / "ecclesiapdf-s1.svg"
    if s1_svg_path.exists():
        s1_svg_txt = s1_svg_path.read_text(encoding="utf-8")
        s1_128 = Image.open(io.BytesIO(cairosvg.svg2png(bytestring=s1_svg_txt.encode("utf-8"), output_width=128, output_height=128))).convert("RGBA")
        s1_32 = Image.open(io.BytesIO(cairosvg.svg2png(bytestring=s1_svg_txt.encode("utf-8"), output_width=32, output_height=32))).convert("RGBA")
    else:
        s1_64 = Image.open(REPO / "crates" / "ecclesia-app" / "assets" / "app-icon-64.png").convert("RGBA")
        s1_128 = s1_64.resize((128, 128), Image.Resampling.LANCZOS)
        s1_32 = s1_64.resize((32, 32), Image.Resampling.LANCZOS)
    app_preview_svgs.append(("S1 (Default)", "Golden Scroll & Quill", "RT_GROUP_ICON 1", s1_128, s1_32))

    for stem, title, res_id, svg_txt in opt_app_specs:
        ico_out = opt_app_dir / f"{stem}.ico"
        ico_sz = write_png_ico(svg_txt, ico_out, (16, 32, 48, 128), quantize_colors=64)
        opt_ico_total += ico_sz

        raw64 = cairosvg.svg2png(bytestring=svg_txt.encode("utf-8"), output_width=64, output_height=64)
        im64 = Image.open(io.BytesIO(raw64)).convert("RGBA")
        q64 = im64.quantize(colors=96, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE)
        buf64 = io.BytesIO()
        q64.save(buf64, format="PNG", compress_level=9, optimize=True)
        png64_bytes = buf64.getvalue()
        png64_out = opt_ui_dir / f"{stem}-64.png"
        if not png64_out.exists() or png64_out.read_bytes() != png64_bytes:
            png64_out.write_bytes(png64_bytes)
        opt_png_total += len(png64_bytes)
        print(
            f"WROTE {ico_out.name} ({ico_sz / 1024:.2f} KB / {ico_sz} B) + "
            f"{png64_out.name} ({len(png64_bytes) / 1024:.2f} KB / {len(png64_bytes)} B) [RT_GROUP_ICON {res_id}]"
        )

        im128 = Image.open(io.BytesIO(cairosvg.svg2png(bytestring=svg_txt.encode("utf-8"), output_width=128, output_height=128))).convert("RGBA")
        im32 = Image.open(io.BytesIO(cairosvg.svg2png(bytestring=svg_txt.encode("utf-8"), output_width=32, output_height=32))).convert("RGBA")
        app_preview_svgs.append((title, stem, f"RT_GROUP_ICON {res_id}", im128, im32))

    print(
        f"Optional 4 app icons total: .ico = {opt_ico_total / 1024:.2f} KB ({opt_ico_total} B), "
        f"64x64 UI .png = {opt_png_total / 1024:.2f} KB ({opt_png_total} B)"
    )

    # Visual QA preview of all 9 selectable Main App Icons on Light & Dark cards (5 + 4 two-row grid)
    qa_app_pad = 24
    qa_card_w = 224
    qa_gap = 16
    qa_cols = 5
    qa_rows = (len(app_preview_svgs) + qa_cols - 1) // qa_cols
    qa_w = qa_app_pad * 2 + qa_cols * qa_card_w + (qa_cols - 1) * qa_gap
    qa_row_h = 414
    qa_h = 74 + qa_rows * qa_row_h + 18
    app_sheet = Image.new("RGBA", (qa_w, qa_h), (247, 248, 251, 255))
    ad = ImageDraw.Draw(app_sheet)

    def load_ui_font(name: str, sz: int):
        p = Path(rf"C:\Windows\Fonts\{name}")
        return ImageFont.truetype(str(p), sz) if p.exists() else ImageFont.load_default()

    af_h1 = load_ui_font("segoeuib.ttf", 19)
    af_sub = load_ui_font("segoeuib.ttf", 11)
    af_lbl = load_ui_font("segoeuib.ttf", 12)
    ad.text((qa_app_pad, 18), f"Ecclesia PDF — {len(app_preview_svgs)} Selectable Main App Icons (Production Assets)", fill=(20, 24, 34, 255), font=af_h1)
    ad.text((qa_app_pad, 46), "Live hot-swap without restart (WM_SETICON + UI)  •  Light Surface (Top) & Dark Taskbar/Theme (Bottom)", fill=(90, 98, 115, 255), font=af_sub)

    for i, (title, sub, res_lbl, im128, im32) in enumerate(app_preview_svgs):
        r, c = divmod(i, qa_cols)
        x0 = qa_app_pad + c * (qa_card_w + qa_gap)
        y_base = 74 + r * qa_row_h
        # Light card
        ad.rounded_rectangle([x0, y_base, x0 + qa_card_w, y_base + 198], radius=12, fill=(255, 255, 255, 255), outline=(220, 224, 232, 255), width=1)
        app_sheet.alpha_composite(im128, (x0 + 18, y_base + 18))
        app_sheet.alpha_composite(im32, (x0 + 166, y_base + 104))
        ad.text((x0 + 14, y_base + 154), title, fill=(20, 26, 38, 255), font=af_lbl)
        ad.text((x0 + 14, y_base + 174), f"{res_lbl}  •  {sub}", fill=(95, 105, 122, 255), font=af_sub)
        # Dark card
        ad.rounded_rectangle([x0, y_base + 210, x0 + qa_card_w, y_base + 392], radius=12, fill=(28, 31, 38, 255), outline=(56, 62, 76, 255), width=1)
        app_sheet.alpha_composite(im128, (x0 + 18, y_base + 228))
        app_sheet.alpha_composite(im32, (x0 + 166, y_base + 314))
        ad.text((x0 + 14, y_base + 364), title, fill=(238, 242, 248, 255), font=af_lbl)

    app_qa_out = REPO / "dev notes" / "dev icons" / "app_and_filetype_explorations" / "production_app_icons_12.png"
    app_qa_out.parent.mkdir(parents=True, exist_ok=True)
    app_sheet.convert("RGB").save(app_qa_out, "PNG", optimize=True)
    print(f"WROTE App Icons QA sheet: {app_qa_out}")

    # 2. Generate all 15 filetype .ico files for T3 (default), T1 (Tango Pill), and G2 (GNOME)
    ft_root = REPO / "packaging" / "windows" / "filetypes"
    # Remove any stale loose legacy *.ico directly in filetypes/ so only t3/, t1/, and g2/ exist cleanly
    for old_ico in ft_root.glob("*.ico"):
        old_ico.unlink()

    preview_dir = REPO / "crates" / "ecclesia-app" / "assets" / "icons" / "filetypes"
    preview_dir.mkdir(parents=True, exist_ok=True)

    totals: dict[str, int] = {s: 0 for s in ("t3", "t1", "t4", "g1", "g2")}
    rendered_imgs: dict[tuple[str, str], Image.Image] = {}
    all_styles = ("t3", "t1", "t4", "g1", "g2")
    tasks = [
        (style, idx, str(ft_root), str(preview_dir))
        for style in all_styles
        for idx in range(len(SPECS))
    ]
    workers = min(len(tasks), max(1, (os.cpu_count() or 4) // 2))
    with concurrent.futures.ProcessPoolExecutor(max_workers=workers) as ex:
        for style, spec_id, sz_b, png96 in ex.map(_generate_filetype_task, tasks):
            totals[style] += sz_b
            rendered_imgs[(style, spec_id)] = Image.open(io.BytesIO(png96)).convert("RGBA")
    for style in all_styles:
        total_b = totals[style]
        print(f"WROTE 15 {style.upper()} icons -> {ft_root / style} ({total_b / 1024:.1f} KB / {total_b} bytes)")
    ft_total = sum(totals.values())
    print(f"Filetype packs total (75 icons: T3 + T1 + T4 + G1 + G2): {ft_total / 1024:.1f} KB ({ft_total} bytes)")
    print(f"Grand total (App S1 + 75 filetype icons): {(app_ico_sz + ft_total) / 1024:.1f} KB ({app_ico_sz + ft_total} bytes)")

    # 3. Build visual QA contact sheet of all 15 icons across all 5 packs (T3, T1, T4, G1, G2)
    cols = 5
    rows_per_pack = 3
    cell_w, cell_h = 152, 134
    pad = 28
    W = pad * 2 + cols * cell_w
    H = 92 + (rows_per_pack * cell_h + 56) * len(all_styles) + pad
    sheet = Image.new("RGBA", (W, H), (247, 248, 251, 255))
    draw = ImageDraw.Draw(sheet)

    def font(name, sz):
        p = Path(rf"C:\Windows\Fonts\{name}")
        return ImageFont.truetype(str(p), sz) if p.exists() else ImageFont.load_default()

    f_h1 = font("segoeuib.ttf", 18)
    f_sub = font("segoeuib.ttf", 11)
    f_h2 = font("segoeuib.ttf", 15)
    f_lbl = font("segoeuib.ttf", 13)

    draw.text((pad, 22), "Ecclesia PDF — Production 15-Format Filetype Icons (T3 Default, T1, T4, G1 & G2)", fill=(20, 24, 34, 255), font=f_h1)
    draw.text((pad, 52), "Tightened 'Ecclesia PDF' inscribed badge  •  Blue Markdown  •  Embedded in ecclesiapdf.exe (RT_GROUP_ICON 2..76)", fill=(90, 98, 115, 255), font=f_sub)

    y_cursor = 92
    for style, heading in [
        ("t3", "Default Pack: T3 — Tango Flush Footer Band (RT_GROUP_ICON 2..16)"),
        ("t1", "Settings Option: T1 — Tango Classic Glossy Pill (RT_GROUP_ICON 32..46)"),
        ("t4", "Settings Option: T4 — Tango Clean Printed Ink (RT_GROUP_ICON 47..61)"),
        ("g1", "Settings Option: G1 — GNOME Disc + Flat Chip (RT_GROUP_ICON 62..76)"),
        ("g2", "Settings Option: G2 — GNOME Tile + Flush Band (RT_GROUP_ICON 17..31)"),
    ]:
        draw.text((pad, y_cursor), heading, fill=(30, 41, 59, 255), font=f_h2)
        y_cursor += 32
        for idx, spec in enumerate(SPECS):
            r, c = divmod(idx, cols)
            x0 = pad + c * cell_w
            y0 = y_cursor + r * cell_h
            draw.rounded_rectangle([x0 + 4, y0 + 4, x0 + cell_w - 4, y0 + cell_h - 4], radius=10, fill=(255, 255, 255, 255), outline=(222, 226, 234, 255), width=1)
            im = rendered_imgs[(style, spec.id)]
            sheet.alpha_composite(im, (x0 + (cell_w - 96) // 2, y0 + 10))
            lbl = f".{spec.id}" if spec.id != "img" else "images (.png/.jpg/...)"
            tw = draw.textbbox((0, 0), lbl, font=f_lbl)[2]
            draw.text((x0 + (cell_w - tw) // 2, y0 + 109), lbl, fill=(55, 65, 81, 255), font=f_lbl)
        y_cursor += rows_per_pack * cell_h + 24

    qa_out = REPO / "dev notes" / "dev icons" / "app_and_filetype_explorations" / "production_all_5_packs_15_formats.png"
    qa_out.parent.mkdir(parents=True, exist_ok=True)
    sheet.convert("RGB").save(qa_out, "PNG", optimize=True)
    print(f"WROTE QA sheet: {qa_out}")


if __name__ == "__main__":
    main()
