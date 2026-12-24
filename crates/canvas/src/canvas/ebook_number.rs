//! Per-page ebook page-number overlay (`1/n` or `1 of n`) rendered neatly inside each visible
//! reflowable page's margin at the user-configured corner or center position.

use nsh_core::JsonValue;

use super::PageCanvas;
use crate::Rect;
use crate::page::host::{Host, TextAlign};

/// Minimum on-screen page width or height (in logical 96-DPI pixels) required before stamping a page number.
const MIN_PAGE_EXTENT_DIP: f32 = 90.0;
/// Base page-number font size in PDF points (scales gently with page zoom).
const BASE_FONT_PT: f32 = 10.5;
/// Minimum rendered font size in logical 96-DPI pixels.
const MIN_FONT_DIP: f32 = 9.0;
/// Maximum rendered font size in logical 96-DPI pixels.
const MAX_FONT_DIP: f32 = 18.0;
/// Subtle charcoal ink used on light/sepia ebook pages.
const LIGHT_PAPER_INK: u32 = 0x27_272A;
/// Opacity for the page number on light/sepia ebook pages.
const LIGHT_PAPER_ALPHA: f32 = 0.62;
/// Subtle light ink used on dark/night ebook pages.
const DARK_PAPER_INK: u32 = 0xE4_E4E7;
/// Opacity for the page number on dark/night ebook pages.
const DARK_PAPER_ALPHA: f32 = 0.68;

/// Where the ebook page-number overlay appears on each rendered page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EbookNumberPosition {
    /// Hidden.
    Off,
    /// Top-left page margin.
    TopLeft,
    /// Top-center page margin.
    TopCenter,
    /// Top-right page margin.
    TopRight,
    /// Bottom-left page margin.
    BottomLeft,
    /// Bottom-center page margin.
    BottomCenter,
    /// Bottom-right page margin (default).
    #[default]
    BottomRight,
}

impl EbookNumberPosition {
    /// Parses a camelCase or snake_case position string from the canvas prop.
    pub(crate) fn parse(raw: &str) -> Self {
        match raw.trim() {
            "off" | "none" => Self::Off,
            "topLeft" | "top_left" => Self::TopLeft,
            "topCenter" | "top_center" => Self::TopCenter,
            "topRight" | "top_right" => Self::TopRight,
            "bottomLeft" | "bottom_left" => Self::BottomLeft,
            "bottomCenter" | "bottom_center" => Self::BottomCenter,
            "bottomRight" | "bottom_right" => Self::BottomRight,
            _ => Self::BottomRight,
        }
    }

    /// Horizontal text alignment matching this position.
    const fn align(self) -> TextAlign {
        match self {
            Self::TopLeft | Self::BottomLeft => TextAlign::Left,
            Self::TopCenter | Self::BottomCenter => TextAlign::Center,
            Self::TopRight | Self::BottomRight | Self::Off => TextAlign::Right,
        }
    }

    /// Whether this position sits in the top margin (`true`) or bottom margin (`false`).
    const fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopCenter | Self::TopRight)
    }
}

/// Display format for the ebook page-number overlay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EbookNumberFormat {
    /// Compact slash notation (`1/248`).
    #[default]
    Slash,
    /// Verbal notation (`1 of 248`).
    Of,
}

impl EbookNumberFormat {
    /// Parses a format string from the canvas prop.
    pub(crate) fn parse(raw: &str) -> Self {
        match raw.trim() {
            "of" => Self::Of,
            _ => Self::Slash,
        }
    }
}

/// Configured ebook page-number overlay settings on [`PageCanvas`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EbookPageNumberConfig {
    pub(crate) position: EbookNumberPosition,
    pub(crate) format: EbookNumberFormat,
}

impl EbookPageNumberConfig {
    /// Parses the `"ebookPageNumber"` JSON prop (`{ position, format }` or `null`).
    pub(crate) fn from_json(value: Option<&JsonValue>) -> Self {
        let Some(val) = value else {
            return Self::default();
        };
        if val.is_null() {
            return Self {
                position: EbookNumberPosition::Off,
                format: EbookNumberFormat::default(),
            };
        }
        let position = val
            .get("position")
            .and_then(JsonValue::as_str)
            .map_or(EbookNumberPosition::BottomRight, EbookNumberPosition::parse);
        let format = val
            .get("format")
            .and_then(JsonValue::as_str)
            .map_or(EbookNumberFormat::Slash, EbookNumberFormat::parse);
        Self { position, format }
    }
}

/// Formats `page_one_based` out of `total` according to `format`.
pub(super) fn format_page_number(
    page_one_based: usize,
    total: usize,
    format: EbookNumberFormat,
) -> String {
    match format {
        EbookNumberFormat::Slash => format!("{page_one_based}/{total}"),
        EbookNumberFormat::Of => format!("{page_one_based} of {total}"),
    }
}

/// Computes the margin text box and horizontal alignment inside a rendered page rectangle `page`.
/// Returns `None` when the position is [`EbookNumberPosition::Off`] or `page` is too small.
pub(super) fn label_box(
    page: &Rect,
    position: EbookNumberPosition,
    font_size: f32,
    dpi_scale: f32,
) -> Option<(Rect, TextAlign)> {
    if position == EbookNumberPosition::Off {
        return None;
    }
    let min_extent = MIN_PAGE_EXTENT_DIP * dpi_scale;
    if page.width() < min_extent || page.height() < min_extent {
        return None;
    }
    let pad_x = (page.width() * 0.055).clamp(10.0 * dpi_scale, 36.0 * dpi_scale);
    let pad_y = (page.height() * 0.018).clamp(4.0 * dpi_scale, 16.0 * dpi_scale);
    let box_h = (font_size * 1.45).max(16.0 * dpi_scale);
    let box_w = (page.width() - 2.0 * pad_x).max(0.0);
    if box_w <= 0.0 {
        return None;
    }
    let y0 = if position.is_top() {
        page.y0 + pad_y
    } else {
        (page.y1 - pad_y - box_h).max(page.y0)
    };
    Some((
        Rect::new(page.x0 + pad_x, y0, box_w, box_h),
        position.align(),
    ))
}

/// Picks `(rgb, alpha)` ink contrast-matched to `paper_rgb`.
fn ink_for_paper(paper_rgb: u32) -> (u32, f32) {
    let r = ((paper_rgb >> 16) & 0xff) as f32;
    let g = ((paper_rgb >> 8) & 0xff) as f32;
    let b = (paper_rgb & 0xff) as f32;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if luma < 128.0 {
        (DARK_PAPER_INK, DARK_PAPER_ALPHA)
    } else {
        (LIGHT_PAPER_INK, LIGHT_PAPER_ALPHA)
    }
}

impl<H: Host> PageCanvas<H> {
    /// Updates the ebook per-page number overlay settings and repaints when changed.
    pub(crate) fn set_ebook_page_number(&mut self, config: EbookPageNumberConfig) {
        if self.ebook_number != config {
            self.ebook_number = config;
            self.invalidate();
        }
    }

    /// Stamps the configured page number (`1/n` or `1 of n`) inside the margin of every visible
    /// reflowable ebook page.
    pub(super) fn draw_ebook_page_numbers(&mut self) -> Result<(), H::Error> {
        if self.reflow.is_none() || self.ebook_number.position == EbookNumberPosition::Off {
            return Ok(());
        }
        let total = self.layout.len();
        if total == 0 {
            return Ok(());
        }
        let dpi_scale = self.dpi_scale();
        let font_size = (BASE_FONT_PT * self.viewport.scale())
            .clamp(MIN_FONT_DIP * dpi_scale, MAX_FONT_DIP * dpi_scale);
        let (ink_rgb, ink_alpha) = ink_for_paper(self.paper());
        let visible = self.viewport.visible();
        let position = self.ebook_number.position;
        let format = self.ebook_number.format;
        let pages: Vec<(usize, Rect)> = self
            .layout
            .pages_in(&visible)
            .map(|(index, page)| (index, self.viewport.to_screen(&page)))
            .collect();
        for (index, on_screen) in pages {
            let Some((rect, align)) = label_box(&on_screen, position, font_size, dpi_scale) else {
                continue;
            };
            let label = format_page_number(index + 1, total, format);
            self.host
                .draw_text(&rect, &label, font_size, ink_rgb, ink_alpha, align)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_slash_and_of_styles() {
        assert_eq!(
            format_page_number(1, 240, EbookNumberFormat::Slash),
            "1/240"
        );
        assert_eq!(
            format_page_number(18, 320, EbookNumberFormat::Of),
            "18 of 320"
        );
    }

    #[test]
    fn parses_all_positions_and_formats_from_json() {
        assert_eq!(
            EbookPageNumberConfig::from_json(None),
            EbookPageNumberConfig::default()
        );
        assert_eq!(
            EbookPageNumberConfig::from_json(Some(&JsonValue::Null)).position,
            EbookNumberPosition::Off
        );
        for (raw, expected) in [
            ("off", EbookNumberPosition::Off),
            ("topLeft", EbookNumberPosition::TopLeft),
            ("topCenter", EbookNumberPosition::TopCenter),
            ("topRight", EbookNumberPosition::TopRight),
            ("bottomLeft", EbookNumberPosition::BottomLeft),
            ("bottomCenter", EbookNumberPosition::BottomCenter),
            ("bottomRight", EbookNumberPosition::BottomRight),
        ] {
            let val = serde_json::json!({ "position": raw, "format": "of" });
            let cfg = EbookPageNumberConfig::from_json(Some(&val));
            assert_eq!(cfg.position, expected);
            assert_eq!(cfg.format, EbookNumberFormat::Of);
        }
    }

    #[test]
    fn label_box_places_top_and_bottom_within_page_bounds() {
        let page = Rect::new(100.0, 50.0, 500.0, 700.0);
        let (top_left, align_tl) =
            label_box(&page, EbookNumberPosition::TopLeft, 12.0, 1.0).expect("top left");
        assert_eq!(align_tl, TextAlign::Left);
        assert!(top_left.y0 > page.y0 && top_left.y1 < page.y0 + 80.0);
        assert!(top_left.x0 > page.x0 && top_left.x1 < page.x1);

        let (bot_right, align_br) =
            label_box(&page, EbookNumberPosition::BottomRight, 12.0, 1.0).expect("bottom right");
        assert_eq!(align_br, TextAlign::Right);
        assert!(bot_right.y0 > page.y1 - 80.0 && bot_right.y1 < page.y1);

        let (bot_center, align_bc) =
            label_box(&page, EbookNumberPosition::BottomCenter, 12.0, 1.0).expect("bottom center");
        assert_eq!(align_bc, TextAlign::Center);
        assert!((bot_center.x0 - top_left.x0).abs() < 1e-3);

        assert!(label_box(&page, EbookNumberPosition::Off, 12.0, 1.0).is_none());
        let tiny = Rect::new(0.0, 0.0, 40.0, 60.0);
        assert!(label_box(&tiny, EbookNumberPosition::BottomRight, 12.0, 1.0).is_none());
    }

    #[test]
    fn ink_for_paper_switches_on_dark_vs_light_paper() {
        assert_eq!(ink_for_paper(0xFF_FFFF).0, LIGHT_PAPER_INK);
        assert_eq!(ink_for_paper(0xF5_ECD7).0, LIGHT_PAPER_INK);
        assert_eq!(ink_for_paper(0x18_181B).0, DARK_PAPER_INK);
    }
}
