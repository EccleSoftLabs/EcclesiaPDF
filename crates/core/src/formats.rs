//! The formats the app opens besides PDF (plan R.28), all through MuPDF: which files they are, and the pages a
//! reflowable one is laid out on.
//!
//! Fixed-layout formats (PDF, XPS, CBZ, SVG, images) have pages of their own. Reflowable ones (EPUB, FB2, MOBI,
//! HTML, Markdown) lay their text out on pages the size of the reader's window, at the reader's font size, and again
//! when either changes.

use ecclesia_mupdf::Reflow;
pub use ecclesia_mupdf::{
    ReflowStyle, build_reflow_css, build_reflow_css_with_mono, system_font_families,
};

/// The extensions of the files the app opens, as MuPDF reads them (plan D3). DjVu, CHM and CBR are R.29's.
pub const EXTENSIONS: &[&str] = &[
    "pdf", "xps", "oxps", "epub", "fb2", "mobi", "prc", "cbz", "svg", "html", "htm", "xhtml", "md",
    "markdown", // Pictures, each a one-page document.
    "png", "jpg", "jpeg", "jpe", "jfif", "gif", "bmp", "tif", "tiff", "jp2", "j2k", "jpx", "jxr",
    "wdp", "hdp", "pnm", "pbm", "pgm", "ppm", "pam", "psd",
];

/// Whether a file named with `extension` (lower case, without the dot) and starting with `head` (its first bytes,
/// up to a kilobyte) is one the app opens. Judged by the file's signature, so a renamed file is still found and a
/// file merely named `.pdf` is not; only Markdown, which has no signature, goes by its name (and must be text).
pub fn is_document(head: &[u8], extension: Option<&str>) -> bool {
    has_signature(head) || (matches!(extension, Some("md" | "markdown")) && is_text(head))
}

/// Whether `head` (a file's first bytes, up to a kilobyte) starts a PDF. PDF allows junk before its header; MuPDF
/// looks through the first kilobyte.
pub fn is_pdf(head: &[u8]) -> bool {
    head.windows(5).take(1024).any(|window| window == b"%PDF-")
}

/// Whether `head` starts the way one of the [`EXTENSIONS`]' formats does.
fn has_signature(head: &[u8]) -> bool {
    let starts = |magic: &[u8]| head.starts_with(magic);
    let pdf = is_pdf(head);
    // ZIP: EPUB, CBZ, XPS and OpenXPS.
    let zip = starts(b"PK\x03\x04");
    // Mobipocket and PalmDOC name their type at byte 60.
    let palm = matches!(head.get(60..68), Some(b"BOOKMOBI" | b"TEXtREAd"));
    let pictures = [
        b"\x89PNG\r\n\x1a\n".as_slice(),
        b"\xff\xd8\xff",
        b"GIF87a",
        b"GIF89a",
        b"BM",
        b"II*\0",
        b"MM\0*",
        // JPEG 2000 (a JP2 box, or a bare codestream), JPEG XR, Photoshop.
        b"\0\0\0\x0cjP  ",
        b"\xff\x4f\xff\x51",
        b"II\xbc",
        b"8BPS",
    ];
    let picture = pictures.iter().any(|magic| starts(magic));
    // Netpbm: "P1" to "P7", then white space.
    let netpbm = matches!(head, [b'P', b'1'..=b'7', space, ..] if space.is_ascii_whitespace());
    pdf || zip || palm || picture || netpbm || is_markup(head)
}

/// XML or HTML: FB2, SVG, XHTML and HTML.
fn is_markup(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let lower = text
        .get(..text.len().min(16))
        .unwrap_or("")
        .to_ascii_lowercase();
    ["<?xml", "<svg", "<fictionbook", "<!doctype html", "<html"]
        .iter()
        .any(|start| lower.starts_with(start))
}

/// UTF-8 text without NULs; a character cut off at the end of `head` is fine.
fn is_text(head: &[u8]) -> bool {
    let valid = match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(err) => err.error_len().is_none(),
    };
    valid && !head.contains(&0)
}

/// The reflow text size the app starts with, in points.
pub const DEFAULT_FONT_SIZE: f32 = 12.0;
/// The smallest and largest reflow text sizes the reader can choose, in points.
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 8.0..=32.0;

/// The widest a reflowed page gets, in ems: about 70 characters to a line, past which lines get hard to follow.
const WIDEST: f32 = 36.0;
/// The narrowest and shortest a reflowed page gets, in ems, however small the window.
const NARROWEST: f32 = 14.0;
const SHORTEST: f32 = 12.0;

/// Minimum custom page dimension in PDF points (`2 in`) for reflowable books.
pub const REFLOW_PAGE_MIN_PT: f32 = 144.0;
/// Maximum custom page dimension in PDF points (`40 in`) for reflowable books.
pub const REFLOW_PAGE_MAX_PT: f32 = 2880.0;
/// Maximum configurable page margin per edge in PDF points (`3 in`), preventing text collapse.
pub const REFLOW_MARGIN_MAX_PT: f32 = 216.0;

/// Optional per-edge page margins in PDF points for EPUB, MOBI, HTML, FB2, and Markdown views.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ReflowMargins {
    /// Top margin in PDF points, when configured.
    pub top_pt: Option<f32>,
    /// Right margin in PDF points, when configured.
    pub right_pt: Option<f32>,
    /// Bottom margin in PDF points, when configured.
    pub bottom_pt: Option<f32>,
    /// Left margin in PDF points, when configured.
    pub left_pt: Option<f32>,
}

impl ReflowMargins {
    /// Returns `true` when at least one edge has an explicit user-configured margin.
    pub const fn any_set(self) -> bool {
        self.top_pt.is_some()
            || self.right_pt.is_some()
            || self.bottom_pt.is_some()
            || self.left_pt.is_some()
    }

    /// Formats a MuPDF `@page` CSS block overriding any configured margins with `!important`.
    pub fn to_at_page_css(self) -> Option<String> {
        if !self.any_set() {
            return None;
        }
        let mut css = String::from("@page {\n");
        if let Some(t) = self.top_pt {
            css.push_str(&format!("  margin-top: {t:.2}pt !important;\n"));
        }
        if let Some(r) = self.right_pt {
            css.push_str(&format!("  margin-right: {r:.2}pt !important;\n"));
        }
        if let Some(b) = self.bottom_pt {
            css.push_str(&format!("  margin-bottom: {b:.2}pt !important;\n"));
        }
        if let Some(l) = self.left_pt {
            css.push_str(&format!("  margin-left: {l:.2}pt !important;\n"));
        }
        css.push_str("}\n");
        Some(css)
    }
}

/// Parses a single user-entered margin (allowing `0` as well as positive lengths with optional
/// inline units such as `"15 mm"`, `"1.5 cm"`, `"0.75 in"`, `"36 pt"`, `"40 px"`), clamped to
/// `[0.0, REFLOW_MARGIN_MAX_PT]`.
pub fn parse_margin_to_points(input: &str, default_unit: LengthUnit) -> Option<f32> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let split_idx = trimmed
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '+' | '-')))
        .unwrap_or(trimmed.len());
    let num_raw = trimmed[..split_idx].trim();
    let unit_raw = trimmed[split_idx..].trim();
    if num_raw.is_empty() {
        return None;
    }
    let value = num_raw.replace(',', ".").parse::<f32>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let unit = if unit_raw.is_empty() {
        default_unit
    } else {
        LengthUnit::parse(unit_raw)?
    };
    let pts = unit.to_points(value);
    pts.is_finite()
        .then_some(pts.clamp(0.0, REFLOW_MARGIN_MAX_PT))
}

/// Resolves the four configured page-margin strings using `default_unit` into a [`ReflowMargins`].
pub fn resolve_reflow_margins(
    top: Option<&str>,
    right: Option<&str>,
    bottom: Option<&str>,
    left: Option<&str>,
    default_unit: LengthUnit,
) -> ReflowMargins {
    ReflowMargins {
        top_pt: top.and_then(|s| parse_margin_to_points(s, default_unit)),
        right_pt: right.and_then(|s| parse_margin_to_points(s, default_unit)),
        bottom_pt: bottom.and_then(|s| parse_margin_to_points(s, default_unit)),
        left_pt: left.and_then(|s| parse_margin_to_points(s, default_unit)),
    }
}

/// Physical length unit for custom EPUB / MOBI / reflowable page dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LengthUnit {
    /// Millimetres (`1 mm = 72 / 25.4 pt`).
    #[default]
    Mm,
    /// Centimetres (`1 cm = 72 / 2.54 pt`).
    Cm,
    /// Inches (`1 in = 72 pt`).
    In,
    /// Typographic points (`1 pt = 1 pt`).
    Pt,
    /// CSS / screen pixels at 96 DPI (`1 px = 0.75 pt`).
    Px,
}

impl LengthUnit {
    /// Every supported unit in display order.
    pub const ALL: [Self; 5] = [Self::Mm, Self::Cm, Self::In, Self::Pt, Self::Px];

    /// Stable identifier stored in `settings.toml` and displayed as short unit suffix.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Mm => "mm",
            Self::Cm => "cm",
            Self::In => "in",
            Self::Pt => "pt",
            Self::Px => "px",
        }
    }

    /// Parses a unit string (case-insensitive, accepting `"in"`, `"inch"`, `"inches"`, `"\""`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => Some(Self::Mm),
            "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => Some(Self::Cm),
            "in" | "inch" | "inches" | "\"" => Some(Self::In),
            "pt" | "pts" | "point" | "points" => Some(Self::Pt),
            "px" | "pixel" | "pixels" => Some(Self::Px),
            _ => None,
        }
    }

    /// Converts `value` in this unit into PDF points (`1/72 in`).
    pub fn to_points(self, value: f32) -> f32 {
        match self {
            Self::Mm => value * (72.0 / 25.4),
            Self::Cm => value * (72.0 / 2.54),
            Self::In => value * 72.0,
            Self::Pt => value,
            Self::Px => value * (72.0 / 96.0),
        }
    }
}

/// Standard and custom page-size presets for reflowable books (EPUB, MOBI, FB2, HTML).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReflowPagePreset {
    /// Adapts automatically to the viewer window (default).
    #[default]
    Auto,
    /// ISO A4 (`210 × 297 mm`).
    A4,
    /// ISO A5 (`148 × 210 mm`).
    A5,
    /// ISO B5 (`176 × 250 mm`).
    B5,
    /// US Letter (`8.5 × 11 in`).
    Letter,
    /// US Legal (`8.5 × 14 in`).
    Legal,
    /// Trade paperback (`6 × 9 in`).
    Trade6x9,
    /// Compact e-reader (`90 × 122 mm`).
    Ereader,
    /// User-defined width and height in any supported unit.
    Custom,
}

impl ReflowPagePreset {
    /// Every preset in settings dropdown order.
    pub const ALL: [Self; 9] = [
        Self::Auto,
        Self::A4,
        Self::A5,
        Self::B5,
        Self::Letter,
        Self::Legal,
        Self::Trade6x9,
        Self::Ereader,
        Self::Custom,
    ];

    /// Stable settings identifier.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::A4 => "a4",
            Self::A5 => "a5",
            Self::B5 => "b5",
            Self::Letter => "letter",
            Self::Legal => "legal",
            Self::Trade6x9 => "trade_6x9",
            Self::Ereader => "ereader",
            Self::Custom => "custom",
        }
    }

    /// Parses a persisted preset identifier, defaulting to [`Self::Auto`].
    pub fn parse(raw: Option<&str>) -> Self {
        match raw
            .map(str::trim)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "a4" => Self::A4,
            "a5" => Self::A5,
            "b5" => Self::B5,
            "letter" | "us-letter" | "us_letter" => Self::Letter,
            "legal" | "us-legal" | "us_legal" => Self::Legal,
            "trade_6x9" | "6x9" => Self::Trade6x9,
            "ereader" | "kindle" => Self::Ereader,
            "custom" => Self::Custom,
            _ => Self::Auto,
        }
    }

    /// Portrait `(width_pt, height_pt)` for fixed presets, or `None` for `Auto` / `Custom`.
    pub fn portrait_points(self) -> Option<(f32, f32)> {
        match self {
            Self::Auto | Self::Custom => None,
            Self::A4 => Some((
                LengthUnit::Mm.to_points(210.0),
                LengthUnit::Mm.to_points(297.0),
            )),
            Self::A5 => Some((
                LengthUnit::Mm.to_points(148.0),
                LengthUnit::Mm.to_points(210.0),
            )),
            Self::B5 => Some((
                LengthUnit::Mm.to_points(176.0),
                LengthUnit::Mm.to_points(250.0),
            )),
            Self::Letter => Some((
                LengthUnit::In.to_points(8.5),
                LengthUnit::In.to_points(11.0),
            )),
            Self::Legal => Some((
                LengthUnit::In.to_points(8.5),
                LengthUnit::In.to_points(14.0),
            )),
            Self::Trade6x9 => Some((LengthUnit::In.to_points(6.0), LengthUnit::In.to_points(9.0))),
            Self::Ereader => Some((
                LengthUnit::Mm.to_points(90.0),
                LengthUnit::Mm.to_points(122.0),
            )),
        }
    }
}

/// Parses a user-entered dimension such as `"210"`, `"210 mm"`, `"21cm"`, `"8.5 in"`, `"8.5\""`,
/// `"612pt"`, or `"800px"` into PDF points, falling back to `default_unit` when no unit suffix is
/// typed. Returns `None` for blank, non-numeric, or non-positive values.
pub fn parse_length_to_points(input: &str, default_unit: LengthUnit) -> Option<f32> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let split_idx = trimmed
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '+' | '-')))
        .unwrap_or(trimmed.len());
    let num_raw = trimmed[..split_idx].trim();
    let unit_raw = trimmed[split_idx..].trim();
    if num_raw.is_empty() {
        return None;
    }
    let normalized = num_raw.replace(',', ".");
    let value = normalized.parse::<f32>().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let unit = if unit_raw.is_empty() {
        default_unit
    } else {
        LengthUnit::parse(unit_raw)?
    };
    let pts = unit.to_points(value);
    pts.is_finite().then_some(pts)
}

/// Resolves the configured reflow page size into `(width_pt, height_pt)` (clamped to
/// `[REFLOW_PAGE_MIN_PT, REFLOW_PAGE_MAX_PT]`), or `None` when [`ReflowPagePreset::Auto`] is active.
pub fn resolve_reflow_page_points(
    preset: ReflowPagePreset,
    custom_width: Option<&str>,
    custom_height: Option<&str>,
    unit: LengthUnit,
    landscape: bool,
) -> Option<(f32, f32)> {
    let (mut w, mut h) = match preset {
        ReflowPagePreset::Auto => return None,
        ReflowPagePreset::Custom => {
            let fallback = ReflowPagePreset::A4.portrait_points().unwrap();
            let w = custom_width
                .and_then(|s| parse_length_to_points(s, unit))
                .unwrap_or(fallback.0);
            let h = custom_height
                .and_then(|s| parse_length_to_points(s, unit))
                .unwrap_or(fallback.1);
            (w, h)
        }
        other => other.portrait_points()?,
    };
    if landscape && h > w {
        std::mem::swap(&mut w, &mut h);
    }
    Some((
        w.clamp(REFLOW_PAGE_MIN_PT, REFLOW_PAGE_MAX_PT),
        h.clamp(REFLOW_PAGE_MIN_PT, REFLOW_PAGE_MAX_PT),
    ))
}

/// Builds a [`Reflow`] layout using explicit fixed page dimensions in PDF points (clamped safely)
/// and `font_size` clamped to [`FONT_SIZES`].
pub fn reflow_pages_fixed(width_pt: f32, height_pt: f32, font_size: f32) -> Reflow {
    let em = font_size.clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
    Reflow {
        width: width_pt.clamp(REFLOW_PAGE_MIN_PT, REFLOW_PAGE_MAX_PT),
        height: height_pt.clamp(REFLOW_PAGE_MIN_PT, REFLOW_PAGE_MAX_PT),
        font_size: em,
    }
}

/// The pages a reflowable document is laid out on in a window with `width` × `height` points of room for a page
/// (its size at zoom 1, less the gaps the layout puts around a page): as tall as that room, so a page is a screen,
/// and as wide as it up to a comfortable line length, with the text at `font_size` points (clamped to
/// [`FONT_SIZES`]).
pub fn reflow_pages(width: f32, height: f32, font_size: f32) -> Reflow {
    let em = font_size.clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
    Reflow {
        width: width.max(0.0).clamp(NARROWEST * em, WIDEST * em),
        height: height.max(0.0).max(SHORTEST * em),
        font_size: em,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_known_by_their_contents() {
        for head in [
            b"%PDF-1.7\n".as_slice(),
            b"\r\n%PDF-2.0",
            b"PK\x03\x04mimetypeapplication/epub+zip",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
            b"\xff\xd8\xff\xe0\0\x10JFIF",
            b"GIF89a",
            b"II*\0\x08\0",
            b"\0\0\0\x0cjP  \r\n\x87\n",
            b"P6\n120 160\n255\n",
            b"\xef\xbb\xbf<?xml version=\"1.0\"?>",
            b"<FictionBook xmlns=",
            b"<svg xmlns=",
            b"  <!DOCTYPE html>\n<html>",
            b"<HTML><BODY>",
        ] {
            assert!(
                is_document(head, None),
                "{:?}",
                String::from_utf8_lossy(head)
            );
        }
        let mut mobi = vec![0; 60];
        mobi.extend_from_slice(b"BOOKMOBI");
        assert!(is_document(&mobi, Some("mobi")));

        for head in [
            b"MZ\x90\0".as_slice(),
            b"hello",
            b"AT&TFORM\0\0",
            b"Rar!\x1a\x07",
            b"P9 ",
        ] {
            assert!(
                !is_document(head, Some("pdf")),
                "{:?}",
                String::from_utf8_lossy(head)
            );
        }
    }

    #[test]
    fn markdown_goes_by_its_name_and_must_be_text() {
        assert!(is_document(b"# Notes\n\nSome text.\n", Some("md")));
        assert!(!is_document(b"# Notes\n\nSome text.\n", Some("txt")));
        assert!(!is_document(b"# Notes\0\x01\x02", Some("md")));
        // A two-byte character cut off by the end of the head.
        assert!(is_document(
            "caf\u{e9}".as_bytes().split_last().expect("bytes").1,
            Some("md")
        ));
    }

    #[test]
    fn every_extension_is_lower_case_and_listed_once() {
        for (i, ext) in EXTENSIONS.iter().enumerate() {
            assert_eq!(*ext, ext.to_ascii_lowercase());
            assert!(!EXTENSIONS[..i].contains(ext), "{ext} twice");
        }
        assert!(!EXTENSIONS.contains(&"djvu"), "DjVu is R.29's");
    }

    #[test]
    fn reflowed_pages_fill_the_window_up_to_a_readable_line() {
        // A small window: the page is the room it has.
        let page = reflow_pages(384.0, 684.0, 12.0);
        assert_eq!(
            (page.width, page.height, page.font_size),
            (384.0, 684.0, 12.0)
        );
        // A wide window: lines stop at 36 ems.
        assert_eq!(reflow_pages(2000.0, 700.0, 12.0).width, 36.0 * 12.0);
        // A tiny window still gets a page that holds some text.
        let tiny = reflow_pages(10.0, 10.0, 12.0);
        assert_eq!((tiny.width, tiny.height), (14.0 * 12.0, 12.0 * 12.0));
        // Out-of-range sizes are clamped.
        assert_eq!(reflow_pages(500.0, 700.0, 2.0).font_size, 8.0);
        assert_eq!(reflow_pages(500.0, 700.0, 99.0).font_size, 32.0);
    }

    #[test]
    fn reflow_page_size_presets_and_custom_units_convert_cleanly() {
        assert_eq!(
            resolve_reflow_page_points(ReflowPagePreset::Auto, None, None, LengthUnit::Mm, false),
            None
        );
        let (a4_w, a4_h) =
            resolve_reflow_page_points(ReflowPagePreset::A4, None, None, LengthUnit::Mm, false)
                .expect("A4 points");
        assert!((a4_w - 595.28).abs() < 0.2);
        assert!((a4_h - 841.89).abs() < 0.2);

        let (a4_lw, a4_lh) =
            resolve_reflow_page_points(ReflowPagePreset::A4, None, None, LengthUnit::Mm, true)
                .expect("A4 landscape");
        assert!((a4_lw - a4_h).abs() < 0.01);
        assert!((a4_lh - a4_w).abs() < 0.01);

        let (lt_w, lt_h) =
            resolve_reflow_page_points(ReflowPagePreset::Letter, None, None, LengthUnit::In, false)
                .expect("US Letter");
        assert!((lt_w - 612.0).abs() < 0.01);
        assert!((lt_h - 792.0).abs() < 0.01);

        // Explicit inline units override the default unit picker.
        assert!((parse_length_to_points("15 cm", LengthUnit::Mm).unwrap() - 425.197).abs() < 0.2);
        assert!((parse_length_to_points("8.5 in", LengthUnit::Mm).unwrap() - 612.0).abs() < 0.01);
        assert!((parse_length_to_points("6\"", LengthUnit::Mm).unwrap() - 432.0).abs() < 0.01);
        assert!((parse_length_to_points("600px", LengthUnit::Mm).unwrap() - 450.0).abs() < 0.01);
        assert!((parse_length_to_points("21,0 cm", LengthUnit::In).unwrap() - 595.28).abs() < 0.2);
        assert!(parse_length_to_points("0", LengthUnit::Mm).is_none());
        assert!(parse_length_to_points("abc", LengthUnit::Mm).is_none());

        // Extreme values clamp safely inside [REFLOW_PAGE_MIN_PT, REFLOW_PAGE_MAX_PT].
        let (cw, ch) = resolve_reflow_page_points(
            ReflowPagePreset::Custom,
            Some("10 mm"),
            Some("500 cm"),
            LengthUnit::Mm,
            false,
        )
        .expect("clamped custom");
        assert_eq!(cw, REFLOW_PAGE_MIN_PT);
        assert_eq!(ch, REFLOW_PAGE_MAX_PT);
    }

    #[test]
    fn reflow_margins_parse_clamp_and_emit_at_page_css() {
        assert_eq!(parse_margin_to_points("0", LengthUnit::Mm), Some(0.0));
        assert_eq!(parse_margin_to_points("0 mm", LengthUnit::In), Some(0.0));
        assert!((parse_margin_to_points("20", LengthUnit::Mm).unwrap() - 56.69).abs() < 0.1);
        assert!((parse_margin_to_points("1 in", LengthUnit::Mm).unwrap() - 72.0).abs() < 0.01);
        assert_eq!(
            parse_margin_to_points("500 mm", LengthUnit::Mm),
            Some(REFLOW_MARGIN_MAX_PT)
        );
        assert_eq!(parse_margin_to_points("-5 mm", LengthUnit::Mm), None);
        assert_eq!(parse_margin_to_points("auto", LengthUnit::Mm), None);

        let empty = resolve_reflow_margins(None, None, None, None, LengthUnit::Mm);
        assert!(!empty.any_set());
        assert_eq!(empty.to_at_page_css(), None);

        let margins = resolve_reflow_margins(
            Some("1 in"),
            Some("2 cm"),
            None,
            Some("18 pt"),
            LengthUnit::Mm,
        );
        assert!(margins.any_set());
        let css = margins.to_at_page_css().expect("margin css");
        assert!(css.contains("@page {"));
        assert!(css.contains("margin-top: 72.00pt !important;"));
        assert!(css.contains("margin-right: 56.69pt !important;"));
        assert!(!css.contains("margin-bottom:"));
        assert!(css.contains("margin-left: 18.00pt !important;"));
    }
}
