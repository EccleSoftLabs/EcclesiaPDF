//! Crisp, color-coded `48x48` pure-vector filetype SVG icons for document tabs and the Tab List.
//!
//! Covers every document, ebook, comic, image, markup, and notebook format opened by the app with
//! optical `~82%` ink fill, automatic Light/Dark WCAG non-text contrast adaptation, and `OnceLock`
//! cached base64 SVG data URIs for zero per-frame allocations.

use std::path::Path;
use std::sync::OnceLock;

use nsh_base::theme;
use nsh_core::prelude::*;

/// Theme polarity used to choose Light-mode or Dark-mode contrast palettes for vector icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum IconThemeMode {
    /// Deeper saturated strokes calibrated for light tab surfaces.
    Light,
    /// Brighter luminous strokes calibrated for dark tab surfaces.
    Dark,
}

impl IconThemeMode {
    /// Zero-based polarity slot (`0` for Light, `1` for Dark).
    #[must_use]
    const fn slot(self) -> usize {
        match self {
            Self::Light => 0,
            Self::Dark => 1,
        }
    }
}

/// Recognizable filetype category determining the vector badge rendered beside each tab title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub(crate) enum TabFileIcon {
    /// PDF documents (`.pdf`).
    Pdf = 0,
    /// EPUB ebooks (`.epub`).
    Epub = 1,
    /// Mobipocket / Kindle ebooks (`.mobi`, `.prc`, `.azw`, `.azw3`).
    Mobi = 2,
    /// FictionBook ebooks (`.fb2`).
    Fb2 = 3,
    /// DjVu scanned documents (`.djvu`, `.djv`).
    Djvu = 4,
    /// XPS / OpenXPS fixed documents (`.xps`, `.oxps`).
    Xps = 5,
    /// Comic book archives (`.cbz`, `.cbr`, `.cb7`, `.cbt`).
    Comic = 6,
    /// Markdown documents (`.md`, `.markdown`, `.mdx`, `.mkd`).
    Markdown = 7,
    /// HTML / XHTML / XML web documents (`.html`, `.htm`, `.xhtml`, `.xml`).
    Html = 8,
    /// Scalable Vector Graphics (`.svg`).
    Svg = 9,
    /// Raster images (`.png`, `.jpg`, `.jpeg`, `.gif`, `.bmp`, `.tif`, `.webp`, `.psd`, etc.).
    Image = 10,
    /// Annotated notebook and package files (`.expdf`, `.notebook`).
    Notebook = 11,
    /// Compiled HTML Help manuals (`.chm`).
    Chm = 12,
    /// Plain text documents (`.txt`, `.log`, `.rtf`, `.rst`, `.org`, `.adoc`).
    PlainText = 13,
    /// Fallback document sheet for unrecognized extensions.
    #[default]
    Generic = 14,
}

impl TabFileIcon {
    /// Total number of [`TabFileIcon`] variants.
    pub(crate) const COUNT: usize = 15;

    /// All variants in deterministic enum order.
    #[cfg(test)]
    pub(crate) const ALL: [Self; Self::COUNT] = [
        Self::Pdf,
        Self::Epub,
        Self::Mobi,
        Self::Fb2,
        Self::Djvu,
        Self::Xps,
        Self::Comic,
        Self::Markdown,
        Self::Html,
        Self::Svg,
        Self::Image,
        Self::Notebook,
        Self::Chm,
        Self::PlainText,
        Self::Generic,
    ];

    /// Zero-based dense table index for static cache lookups.
    #[must_use]
    const fn index(self) -> usize {
        self as usize
    }

    /// Resolves a [`TabFileIcon`] from a filesystem path.
    #[must_use]
    pub(crate) fn from_path(path: &Path) -> Self {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return Self::Generic;
        };
        Self::from_filename(name)
    }

    /// Resolves a [`TabFileIcon`] from a filename or path string (case-insensitive extension match).
    #[must_use]
    pub(crate) fn from_filename(name: &str) -> Self {
        let trimmed = name.trim();
        let base = trimmed
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(trimmed)
            .to_ascii_lowercase();
        if base.ends_with(".fb2.zip") {
            return Self::Fb2;
        }
        let Some((_, ext)) = base.rsplit_once('.') else {
            return Self::Generic;
        };
        Self::from_extension(ext)
    }

    /// Resolves a [`TabFileIcon`] from a file extension with or without leading dot.
    #[must_use]
    pub(crate) fn from_extension(ext: &str) -> Self {
        match ext
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "pdf" => Self::Pdf,
            "epub" => Self::Epub,
            "mobi" | "prc" | "azw" | "azw3" => Self::Mobi,
            "fb2" => Self::Fb2,
            "djvu" | "djv" => Self::Djvu,
            "xps" | "oxps" => Self::Xps,
            "cbz" | "cbr" | "cb7" | "cbt" => Self::Comic,
            "md" | "markdown" | "mdx" | "mkd" => Self::Markdown,
            "html" | "htm" | "xhtml" | "xml" => Self::Html,
            "svg" => Self::Svg,
            "png" | "jpg" | "jpeg" | "jpe" | "jfif" | "gif" | "bmp" | "tif" | "tiff" | "webp"
            | "avif" | "ico" | "jp2" | "j2k" | "jpx" | "jxr" | "wdp" | "hdp" | "pnm" | "pbm"
            | "pgm" | "ppm" | "pam" | "psd" => Self::Image,
            "expdf" | "notebook" => Self::Notebook,
            "chm" => Self::Chm,
            "txt" | "text" | "log" | "rtf" | "org" | "rst" | "adoc" | "asciidoc" => Self::PlainText,
            _ => Self::Generic,
        }
    }

    /// Returns `(stroke_hex, fill_opacity)` calibrated for WCAG 3:1+ contrast on Light and Dark tabs.
    #[must_use]
    const fn palette(self, mode: IconThemeMode) -> (&'static str, &'static str) {
        match (self, mode) {
            (Self::Pdf, IconThemeMode::Light) => ("#C72837", "0.22"),
            (Self::Pdf, IconThemeMode::Dark) => ("#FF6B79", "0.26"),
            (Self::Epub, IconThemeMode::Light) => ("#147D44", "0.22"),
            (Self::Epub, IconThemeMode::Dark) => ("#4AD183", "0.26"),
            (Self::Mobi, IconThemeMode::Light) => ("#9A6008", "0.22"),
            (Self::Mobi, IconThemeMode::Dark) => ("#F6BC44", "0.26"),
            (Self::Fb2, IconThemeMode::Light) => ("#0E7B74", "0.22"),
            (Self::Fb2, IconThemeMode::Dark) => ("#36D4CB", "0.26"),
            (Self::Djvu, IconThemeMode::Light) => ("#444ED4", "0.22"),
            (Self::Djvu, IconThemeMode::Dark) => ("#8692FF", "0.26"),
            (Self::Xps, IconThemeMode::Light) => ("#0A6FA8", "0.22"),
            (Self::Xps, IconThemeMode::Dark) => ("#49C2F5", "0.26"),
            (Self::Comic, IconThemeMode::Light) => ("#7C3AED", "0.22"),
            (Self::Comic, IconThemeMode::Dark) => ("#BC8CFF", "0.26"),
            (Self::Markdown, IconThemeMode::Light) => ("#1B66C9", "0.21"),
            (Self::Markdown, IconThemeMode::Dark) => ("#5EA8FF", "0.26"),
            (Self::Html, IconThemeMode::Light) => ("#C2421B", "0.22"),
            (Self::Html, IconThemeMode::Dark) => ("#FF7E57", "0.26"),
            (Self::Svg, IconThemeMode::Light) => ("#B5226A", "0.22"),
            (Self::Svg, IconThemeMode::Dark) => ("#F472B6", "0.26"),
            (Self::Image, IconThemeMode::Light) => ("#A82890", "0.22"),
            (Self::Image, IconThemeMode::Dark) => ("#F074D7", "0.26"),
            (Self::Notebook, IconThemeMode::Light) => ("#753FD1", "0.22"),
            (Self::Notebook, IconThemeMode::Dark) => ("#B88EFF", "0.26"),
            (Self::Chm, IconThemeMode::Light) => ("#0A73A1", "0.22"),
            (Self::Chm, IconThemeMode::Dark) => ("#45BFEF", "0.26"),
            (Self::PlainText, IconThemeMode::Light) => ("#4A5F78", "0.20"),
            (Self::PlainText, IconThemeMode::Dark) => ("#9EB5D1", "0.24"),
            (Self::Generic, IconThemeMode::Light) => ("#1F6EC4", "0.20"),
            (Self::Generic, IconThemeMode::Dark) => ("#65B0FF", "0.25"),
        }
    }

    /// Generates the complete `48x48` pure-vector SVG markup for this filetype icon.
    #[must_use]
    pub(crate) fn to_svg(self, mode: IconThemeMode) -> String {
        let (c, op) = self.palette(mode);
        match self {
            Self::Image => format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48" fill="none">
  <rect x="6" y="8" width="36" height="32" rx="4.5" fill="{c}" fill-opacity="{op}" stroke="{c}" stroke-width="2.4" stroke-linejoin="round"/>
  <circle cx="16.5" cy="17.5" r="3.4" fill="{c}"/>
  <path d="M8.5 34.5L19.5 23.5L27 31L31.5 26.5L39.5 34.5" stroke="{c}" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#
            ),
            Self::Epub => format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48" fill="none">
  <path d="M7 11.5C7 9.6 8.6 8 10.5 8H20c2.2 0 4 1.8 4 4v26.5c0-1.9-1.6-3.5-3.5-3.5H10.5A3.5 3.5 0 0 1 7 31.5v-20Z" fill="{c}" fill-opacity="{op}" stroke="{c}" stroke-width="2.4" stroke-linejoin="round"/>
  <path d="M41 11.5C41 9.6 39.4 8 37.5 8H28c-2.2 0-4 1.8-4 4v26.5c0-1.9 1.6-3.5 3.5-3.5h10a3.5 3.5 0 0 0 3.5-3.5v-20Z" fill="{c}" fill-opacity="{op}" stroke="{c}" stroke-width="2.4" stroke-linejoin="round"/>
  <path d="M12.5 16h6M12.5 22h6M29.5 16h6M29.5 22h6" stroke="{c}" stroke-width="2.2" stroke-linecap="round"/>
</svg>"#
            ),
            Self::Mobi => format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48" fill="none">
  <rect x="9" y="6" width="30" height="36" rx="4" fill="{c}" fill-opacity="{op}" stroke="{c}" stroke-width="2.4" stroke-linejoin="round"/>
  <path d="M15.5 6v36" stroke="{c}" stroke-width="2.3"/>
  <path d="M21 16h12M21 22.5h12M21 29h8.5" stroke="{c}" stroke-width="2.4" stroke-linecap="round"/>
</svg>"#
            ),
            Self::Comic => format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48" fill="none">
  <rect x="6.5" y="7" width="35" height="34" rx="4" fill="{c}" fill-opacity="{op}" stroke="{c}" stroke-width="2.4" stroke-linejoin="round"/>
  <path d="M6.5 24h35M23.5 7v17M27.5 24v17" stroke="{c}" stroke-width="2.4"/>
  <circle cx="15" cy="15.5" r="2.6" fill="{c}"/>
  <path d="M12 31.5h10M31.5 15.5h5.5" stroke="{c}" stroke-width="2.3" stroke-linecap="round"/>
</svg>"#
            ),
            _ => {
                let inner = match self {
                    Self::Pdf => format!(
                        r#"<rect x="13" y="23" width="22" height="12.5" rx="3" fill="{c}" fill-opacity="0.28" stroke="{c}" stroke-width="2.2"/>
  <path d="M17.5 32.5v-6.5h2.8a2.1 2.1 0 0 1 0 4.2h-2.8M25 26h2.2a3.2 3.2 0 0 1 0 6.5H25V26ZM31.5 32.5v-6.5h3.5M31.5 29.2h2.6" stroke="{c}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#
                    ),
                    Self::Fb2 => format!(
                        r#"<path d="M16 35V22.5h9.5M16 28.5h7.5M28.5 24.8a2.7 2.7 0 0 1 5.2.9c0 2.5-5.2 4.5-5.2 9.3h5.6" stroke="{c}" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/>"#
                    ),
                    Self::Djvu => format!(
                        r#"<rect x="13.5" y="22" width="14.5" height="11.5" rx="2" fill="{c}" fill-opacity="0.24" stroke="{c}" stroke-width="2.2"/>
  <path d="M20 35.5h13a2 2 0 0 0 2-2v-8.5" stroke="{c}" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M17 26.5h7.5M17 30h5" stroke="{c}" stroke-width="2" stroke-linecap="round"/>"#
                    ),
                    Self::Xps => format!(
                        r#"<path d="M15 23l6.5 11M21.5 23L15 34M26.5 34V23h3.8a3.2 3.2 0 0 1 0 6.4h-3.8" stroke="{c}" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>"#
                    ),
                    Self::Markdown => format!(
                        r#"<path d="M13.5 34V22.5l5.5 6.2 5.5-6.2V34M31.5 22.5v10.5M28 29.8l3.5 3.6 3.5-3.6" stroke="{c}" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>"#
                    ),
                    Self::Html => format!(
                        r#"<path d="M19 23l-5.5 6 5.5 6M29 23l5.5 6-5.5 6M26 21.5l-4 15" stroke="{c}" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>"#
                    ),
                    Self::Svg => format!(
                        r#"<path d="M14.5 34.5C15.5 24 32.5 34 33.5 23.5" stroke="{c}" stroke-width="2.5" stroke-linecap="round"/>
  <circle cx="14.5" cy="34.5" r="2.6" fill="{c}"/>
  <circle cx="33.5" cy="23.5" r="2.6" fill="{c}"/>
  <circle cx="24" cy="29" r="2.1" stroke="{c}" stroke-width="2"/>"#
                    ),
                    Self::Notebook => format!(
                        r#"<path d="M14.5 23h13M14.5 29h9.5M14.5 35h8" stroke="{c}" stroke-width="2.4" stroke-linecap="round"/>
  <path d="M26 35.5l8.8-8.8 3.2 3.2-8.8 8.8-4.2 1 1-4.2Z" fill="{c}" fill-opacity="0.32" stroke="{c}" stroke-width="2.1" stroke-linejoin="round"/>"#
                    ),
                    Self::Chm => format!(
                        r#"<path d="M20.5 25.5a3.7 3.7 0 1 1 6.2 2.7c-1.1.9-2.2 1.4-2.2 3.1" stroke="{c}" stroke-width="2.5" stroke-linecap="round"/>
  <circle cx="24.5" cy="35.2" r="1.7" fill="{c}"/>"#
                    ),
                    Self::PlainText
                    | Self::Generic
                    | Self::Image
                    | Self::Epub
                    | Self::Mobi
                    | Self::Comic => format!(
                        r#"<path d="M14.5 22.5h19M14.5 29h19M14.5 35.5h12" stroke="{c}" stroke-width="2.5" stroke-linecap="round"/>"#
                    ),
                };

                format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48" fill="none">
  <path d="M8.5 5.5h19.5L39.5 17v23.5a2.5 2.5 0 0 1-2.5 2.5H11a2.5 2.5 0 0 1-2.5-2.5V5.5Z" fill="{c}" fill-opacity="{op}" stroke="{c}" stroke-width="2.4" stroke-linejoin="round"/>
  <path d="M28 5.5V17h11.5" stroke="{c}" stroke-width="2.3" stroke-linejoin="round"/>
  {inner}
</svg>"#
                )
            }
        }
    }

    /// Returns the lazily cached `data:image/svg+xml;base64,...` URI for `mode`.
    #[must_use]
    pub(crate) fn data_uri(self, mode: IconThemeMode) -> String {
        const TOTAL: usize = TabFileIcon::COUNT * 2;
        static CACHE: [OnceLock<String>; TOTAL] = [const { OnceLock::new() }; TOTAL];
        let slot = self.index() * 2 + mode.slot();
        CACHE[slot]
            .get_or_init(|| {
                use base64::Engine as _;
                let markup = self.to_svg(mode);
                format!(
                    "data:image/svg+xml;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(markup.as_bytes())
                )
            })
            .clone()
    }
}

/// Renders a reactive, theme-adaptive filetype SVG icon sized by `size_px`.
pub(crate) fn tab_file_icon_view(
    kind: TabFileIcon,
    size_px: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    image(move || {
        let _ = theme();
        let mode = if dark() {
            IconThemeMode::Dark
        } else {
            IconThemeMode::Light
        };
        kind.data_uri(mode)
    })
    .w(move || px(size_px()))
    .h(move || px(size_px()))
    .flex_shrink(0.0)
    .object_fit(ResizeMode::Contain)
    .accessibility_elements_hidden(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_all_supported_document_extensions_to_distinct_icons() {
        for &ext in ecclesia_core::formats::EXTENSIONS {
            let icon = TabFileIcon::from_extension(ext);
            assert_ne!(
                icon,
                TabFileIcon::Generic,
                "supported extension .{ext} should map to a dedicated filetype icon"
            );
        }
        assert_eq!(TabFileIcon::from_filename("thesis.pdf"), TabFileIcon::Pdf);
        assert_eq!(TabFileIcon::from_filename("book.EPUB"), TabFileIcon::Epub);
        assert_eq!(TabFileIcon::from_filename("guide.mobi"), TabFileIcon::Mobi);
        assert_eq!(
            TabFileIcon::from_filename("novel.fb2.zip"),
            TabFileIcon::Fb2
        );
        assert_eq!(TabFileIcon::from_filename("scan.djvu"), TabFileIcon::Djvu);
        assert_eq!(TabFileIcon::from_filename("spec.oxps"), TabFileIcon::Xps);
        assert_eq!(
            TabFileIcon::from_filename("issue01.cbz"),
            TabFileIcon::Comic
        );
        assert_eq!(
            TabFileIcon::from_filename("issue02.cbr"),
            TabFileIcon::Comic
        );
        assert_eq!(
            TabFileIcon::from_filename("README.md"),
            TabFileIcon::Markdown
        );
        assert_eq!(TabFileIcon::from_filename("page.html"), TabFileIcon::Html);
        assert_eq!(TabFileIcon::from_filename("diagram.svg"), TabFileIcon::Svg);
        assert_eq!(TabFileIcon::from_filename("photo.png"), TabFileIcon::Image);
        assert_eq!(
            TabFileIcon::from_filename("notes.expdf"),
            TabFileIcon::Notebook
        );
        assert_eq!(TabFileIcon::from_filename("manual.chm"), TabFileIcon::Chm);
        assert_eq!(
            TabFileIcon::from_filename("notes.txt"),
            TabFileIcon::PlainText
        );
        assert_eq!(TabFileIcon::from_filename("untitled"), TabFileIcon::Generic);
    }

    #[test]
    fn all_tab_filetype_svgs_rasterize_cleanly_in_light_and_dark_modes() {
        assert_eq!(TabFileIcon::ALL.len(), TabFileIcon::COUNT);
        for kind in TabFileIcon::ALL {
            for mode in [IconThemeMode::Light, IconThemeMode::Dark] {
                let markup = kind.to_svg(mode);
                assert!(
                    markup.trim_start().starts_with("<svg ")
                        && markup.trim_end().ends_with("</svg>"),
                    "malformed SVG wrapper for {kind:?} ({mode:?})"
                );
                assert!(
                    !markup.contains("<text"),
                    "pure-vector SVG must not depend on <text>: {kind:?}"
                );
                let raster = nsh_core::svg::rasterize(markup.as_bytes(), 48)
                    .unwrap_or_else(|e| panic!("{kind:?} ({mode:?}) failed svg::rasterize: {e}"));
                let visible = raster
                    .pixels
                    .iter()
                    .skip(3)
                    .step_by(4)
                    .filter(|&&a| a > 24)
                    .count();
                assert!(
                    visible > 80,
                    "{kind:?} ({mode:?}) rendered too few visible pixels: {visible}"
                );
                assert!(
                    kind.data_uri(mode)
                        .starts_with("data:image/svg+xml;base64,")
                );
            }
        }
    }

    fn hex_luminance(hex: &str) -> f64 {
        let hex = hex.strip_prefix('#').expect("hex color");
        let ch = |range: std::ops::Range<usize>| {
            let v = f64::from(u8::from_str_radix(&hex[range], 16).expect("hex byte")) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(0..2) + 0.7152 * ch(2..4) + 0.0722 * ch(4..6)
    }

    fn hex_contrast(a: &str, b: &str) -> f64 {
        let la = hex_luminance(a);
        let lb = hex_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn all_tab_filetype_icon_strokes_meet_wcag_non_text_contrast() {
        for kind in TabFileIcon::ALL {
            let (light_stroke, _) = kind.palette(IconThemeMode::Light);
            for light_surface in ["#EAEAEA", "#FFFFFF"] {
                let ratio = hex_contrast(light_stroke, light_surface);
                assert!(
                    ratio >= 3.0,
                    "Light {kind:?} stroke {light_stroke} on {light_surface} contrast {ratio:.2}:1 < 3.0:1"
                );
            }
            let (dark_stroke, _) = kind.palette(IconThemeMode::Dark);
            for dark_surface in ["#282A36", "#1E1F29"] {
                let ratio = hex_contrast(dark_stroke, dark_surface);
                assert!(
                    ratio >= 3.0,
                    "Dark {kind:?} stroke {dark_stroke} on {dark_surface} contrast {ratio:.2}:1 < 3.0:1"
                );
            }
        }
    }
}
