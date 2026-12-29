//! The reading aids' settings (R.19-R.21), the app's side: the page canvas draws the reading ruler, focus mode and
//! auto-scroll itself; the app hands it their settings and keeps what the reader changes.
//!
//! Settings: `reading_ruler_height` (pixels at 96 dpi), `reading_ruler_color` (`#rrggbb`), `reading_ruler_opacity`
//! (0 to 1), `reading_ruler_invert` (yes or no), `focus_scope` (`"paragraph"` or `"line"`) and `auto_scroll_speed`
//! (pixels a second at 96 dpi). Each missing or wrong one is its default; the canvas brings each into range.
//!
//! Smart dark mode (R.14) and the reading themes (R.15) are here too, as the canvas recolours the pages:
//! `document_colors` is `"off"` (the document's own colours), `"smart"` (photos and artwork kept) or `"all"`, and
//! `reading_theme` picks the ink and paper ([`ReadingTheme::id`]; `"app"`, the app theme's, by default), with
//! `reading_ink` and `reading_paper` (`#rrggbb`) for `"custom"`.
//!
//! Books that reflow (R.28: EPUB, FB2, MOBI, HTML, Markdown) are laid out with their text at `reflow_font_size`
//! points.
//!
//! Citation and equation previews (R.25) show after the pointer rests `ref_preview_delay` milliseconds on a link or
//! citation, unless `ref_preview` is no.

use ecclesia_core::darkmode::themes::is_dark;
use ecclesia_core::darkmode::{Palette, Pictures, ReadingTheme, Rgb};
use ecclesia_features::read::autoscroll::DEFAULT_SPEED;
use nsh_base::theme;
use nsh_core::JsonValue;
use nsh_core::prelude::*;

use crate::settings::{self, Live};
use crate::theme as themes;

pub(crate) const RULER_HEIGHT: &str = "reading_ruler_height";
pub(crate) const RULER_COLOR: &str = "reading_ruler_color";
pub(crate) const RULER_OPACITY: &str = "reading_ruler_opacity";
pub(crate) const RULER_INVERT: &str = "reading_ruler_invert";
pub(crate) const FOCUS_SCOPE: &str = "focus_scope";
pub(crate) const AUTO_SCROLL_SPEED: &str = "auto_scroll_speed";
pub(crate) const DOCUMENT_COLORS: &str = "document_colors";
pub(crate) const READING_THEME: &str = "reading_theme";
pub(crate) const READING_INK: &str = "reading_ink";
pub(crate) const READING_PAPER: &str = "reading_paper";
pub(crate) const REFLOW_FONT_SIZE: &str = "reflow_font_size";
/// Settings key for the Markdown body font size in points (`None` = inherits `reflow_font_size` at `1.0x`).
pub(crate) const MARKDOWN_FONT_SIZE: &str = "markdown_font_size";
/// Settings key for the Markdown LaTeX math font size in points (`None` = matches Markdown body font size at `1.0x`).
pub(crate) const MARKDOWN_MATH_FONT_SIZE: &str = "markdown_math_font_size";
/// Settings key for the monospace / code font size in Markdown and reflowable books (`None` = `0.95x` body font size).
pub(crate) const REFLOW_MONO_FONT_SIZE: &str = "reflow_mono_font_size";
/// Settings key for the Markdown source editor font size in points (`None` = inherits monospace font size).
pub(crate) const MARKDOWN_EDITOR_FONT_SIZE: &str = "markdown_editor_font_size";
/// Minimum allowed math font size in points.
pub(crate) const MIN_MATH_FONT_SIZE_PT: f32 = 6.0;
/// Maximum allowed math font size in points.
pub(crate) const MAX_MATH_FONT_SIZE_PT: f32 = 36.0;
/// Settings key for the system font family name used for reflowable documents (`None` = built-in default).
pub(crate) const REFLOW_FONT_FAMILY: &str = "reflow_font_family";
/// Settings key for the system monospace font family used for code in Markdown/reflow documents (`None` = default).
pub(crate) const REFLOW_MONO_FONT_FAMILY: &str = "reflow_mono_font_family";
/// Settings key for whether reflowable documents apply their own embedded CSS (`true` by default).
pub(crate) const REFLOW_USE_DOCUMENT_CSS: &str = "reflow_use_document_css";
/// Settings key for an optional user `.css` stylesheet file path applied to reflowable documents.
pub(crate) const REFLOW_USER_CSS_PATH: &str = "reflow_user_css_path";
/// Settings key for justifying text across the entire Markdown/reflow document.
pub(crate) const MARKDOWN_JUSTIFY_DOCUMENT: &str = "markdown_justify_document";
/// Settings key for justifying body paragraphs, lists, and blockquotes in Markdown/reflow documents.
pub(crate) const MARKDOWN_JUSTIFY_PARAGRAPHS: &str = "markdown_justify_paragraphs";
/// Settings key for justifying table cells in Markdown/reflow documents.
pub(crate) const MARKDOWN_JUSTIFY_TABLES: &str = "markdown_justify_tables";
/// Settings key for enabling Typst-style Liang-Knuth automatic hyphenation in Markdown/reflow documents.
pub(crate) const MARKDOWN_HYPHENATE: &str = "markdown_hyphenate";
/// Settings key for rendering Markdown documents with wide tables in A4 Landscape (`false` by default).
pub(crate) const MARKDOWN_LANDSCAPE_WIDE_TABLES: &str = "markdown_landscape_wide_tables";
/// Settings key for the Markdown reader display width as a percentage of the viewport (`30..=100`, `None` = Auto `860 px`).
pub(crate) const MARKDOWN_WIDTH_PERCENT: &str = "markdown_width_percent";
/// Minimum configurable Markdown display width percentage.
pub(crate) const MIN_MARKDOWN_WIDTH_PERCENT: f32 = 30.0;
/// Maximum configurable Markdown display width percentage.
pub(crate) const MAX_MARKDOWN_WIDTH_PERCENT: f32 = 100.0;
/// Settings key for the optional system font family used for Markdown LaTeX math (`None` = built-in serif).
pub(crate) const MARKDOWN_MATH_FONT_FAMILY: &str = "markdown_math_font_family";
/// Settings key for the optional system font family used for the Markdown preview/reader pane.
pub(crate) const MARKDOWN_PREVIEW_FONT_FAMILY: &str = "markdown_preview_font_family";
/// Settings key for the optional system font family used for the Markdown source editor pane.
pub(crate) const MARKDOWN_EDITOR_FONT_FAMILY: &str = "markdown_editor_font_family";
/// Settings key for the EPUB / MOBI / reflowable book page-size preset (`"auto"`, `"a4"`, `"letter"`, `"custom"`, ...).
pub(crate) const REFLOW_PAGE_PRESET: &str = "reflow_page_preset";
/// Settings key for the custom EPUB / MOBI page width (plain number or with unit such as `"210 mm"`, `"8.5 in"`).
pub(crate) const REFLOW_PAGE_WIDTH: &str = "reflow_page_width";
/// Settings key for the custom EPUB / MOBI page height (plain number or with unit such as `"297 mm"`, `"11 in"`).
pub(crate) const REFLOW_PAGE_HEIGHT: &str = "reflow_page_height";
/// Settings key for the default unit of custom EPUB / MOBI dimensions (`"mm"`, `"cm"`, `"in"`, `"pt"`, `"px"`).
pub(crate) const REFLOW_PAGE_UNIT: &str = "reflow_page_unit";
/// Settings key for laying out fixed-size EPUB / MOBI pages in landscape orientation.
pub(crate) const REFLOW_PAGE_LANDSCAPE: &str = "reflow_page_landscape";
/// Settings keys for configurable EPUB / MOBI / reflowable book page margins (top, right, bottom, left) and unit.
pub(crate) const REFLOW_MARGIN_TOP: &str = "reflow_margin_top";
pub(crate) const REFLOW_MARGIN_RIGHT: &str = "reflow_margin_right";
pub(crate) const REFLOW_MARGIN_BOTTOM: &str = "reflow_margin_bottom";
pub(crate) const REFLOW_MARGIN_LEFT: &str = "reflow_margin_left";
pub(crate) const REFLOW_MARGIN_UNIT: &str = "reflow_margin_unit";
/// Settings key for the per-page ebook page-number overlay position (`"bottom_right"` default,
/// `"bottom_left"`, `"bottom_center"`, `"top_left"`, `"top_center"`, `"top_right"`, or `"off"`).
pub(crate) const EBOOK_PAGE_NUMBER_POSITION: &str = "ebook_page_number_position";
/// Settings key for the per-page ebook page-number overlay format (`"slash"` for `1/n` default,
/// or `"of"` for `1 of n`).
pub(crate) const EBOOK_PAGE_NUMBER_FORMAT: &str = "ebook_page_number_format";

/// Placement of the per-page page-number overlay on reflowable ebooks (EPUB, MOBI, FB2, HTML).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EbookPageNumberPosition {
    Off,
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    #[default]
    BottomRight,
}

impl EbookPageNumberPosition {
    /// All selectable positions in Settings display order.
    pub(crate) const ALL: [Self; 7] = [
        Self::Off,
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];

    /// Parses a persisted setting string into a position, defaulting to [`Self::BottomRight`].
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("off" | "none") => Self::Off,
            Some("top_left" | "topLeft") => Self::TopLeft,
            Some("top_center" | "topCenter") => Self::TopCenter,
            Some("top_right" | "topRight") => Self::TopRight,
            Some("bottom_left" | "bottomLeft") => Self::BottomLeft,
            Some("bottom_center" | "bottomCenter") => Self::BottomCenter,
            Some("bottom_right" | "bottomRight") => Self::BottomRight,
            _ => Self::BottomRight,
        }
    }

    /// Persisted setting string (`None` for the default [`Self::BottomRight`]).
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::Off => Some("off"),
            Self::TopLeft => Some("top_left"),
            Self::TopCenter => Some("top_center"),
            Self::TopRight => Some("top_right"),
            Self::BottomLeft => Some("bottom_left"),
            Self::BottomCenter => Some("bottom_center"),
            Self::BottomRight => None,
        }
    }

    /// Canvas JSON prop value for this position.
    pub(crate) const fn prop_value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::TopLeft => "topLeft",
            Self::TopCenter => "topCenter",
            Self::TopRight => "topRight",
            Self::BottomLeft => "bottomLeft",
            Self::BottomCenter => "bottomCenter",
            Self::BottomRight => "bottomRight",
        }
    }

    /// Localization key for this position's short label.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Off => "settings.ebook_page_number_position.off",
            Self::TopLeft => "settings.ebook_page_number_position.top_left",
            Self::TopCenter => "settings.ebook_page_number_position.top_center",
            Self::TopRight => "settings.ebook_page_number_position.top_right",
            Self::BottomLeft => "settings.ebook_page_number_position.bottom_left",
            Self::BottomCenter => "settings.ebook_page_number_position.bottom_center",
            Self::BottomRight => "settings.ebook_page_number_position.bottom_right",
        }
    }
}

/// Format of the per-page page-number overlay on reflowable ebooks (`1/n` or `1 of n`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EbookPageNumberFormat {
    #[default]
    Slash,
    Of,
}

impl EbookPageNumberFormat {
    /// All selectable formats in Settings display order.
    pub(crate) const ALL: [Self; 2] = [Self::Slash, Self::Of];

    /// Parses a persisted setting string into a format, defaulting to [`Self::Slash`].
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("of") => Self::Of,
            _ => Self::Slash,
        }
    }

    /// Persisted setting string (`None` for the default [`Self::Slash`]).
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::Slash => None,
            Self::Of => Some("of"),
        }
    }

    /// Canvas JSON prop value for this format.
    pub(crate) const fn prop_value(self) -> &'static str {
        match self {
            Self::Slash => "slash",
            Self::Of => "of",
        }
    }

    /// Localization key for this format's short label.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Slash => "settings.ebook_page_number_format.slash",
            Self::Of => "settings.ebook_page_number_format.of",
        }
    }
}
/// Settings keys for configurable Markdown page margins (top, right, bottom, left) and unit.
pub(crate) const MARKDOWN_MARGIN_TOP: &str = "markdown_margin_top";
pub(crate) const MARKDOWN_MARGIN_RIGHT: &str = "markdown_margin_right";
pub(crate) const MARKDOWN_MARGIN_BOTTOM: &str = "markdown_margin_bottom";
pub(crate) const MARKDOWN_MARGIN_LEFT: &str = "markdown_margin_left";
pub(crate) const MARKDOWN_MARGIN_UNIT: &str = "markdown_margin_unit";
pub(crate) const REF_PREVIEW: &str = "ref_preview";

/// The settings flag for the paper's grain over the pages (R.23); off by default.
pub(crate) const PAPER_TEXTURE: &str = "paper_texture";
pub(crate) const REF_PREVIEW_DELAY: &str = "ref_preview_delay";
/// How long the pointer rests before a preview shows, in milliseconds: Enhanced's `CitationHoverDelay`.
pub(crate) const DEFAULT_PREVIEW_DELAY: f64 = 300.0;
/// The longest delay the settings offer, in milliseconds.
pub(crate) const MAX_PREVIEW_DELAY: f64 = 2000.0;
/// Settings key for the maximum reference preview width as a percentage of the page width.
pub(crate) const REF_PREVIEW_MAX_WIDTH: &str = "ref_preview_max_width";
/// Settings key for reopening documents at their last remembered reading position (`true` by default).
pub(crate) const REMEMBER_READING_POSITION: &str = "remember_reading_position";
/// Default maximum initial reference preview width percentage.
pub(crate) const DEFAULT_PREVIEW_MAX_WIDTH: f64 = 90.0;
/// Minimum configurable initial reference preview width percentage.
pub(crate) const MIN_PREVIEW_MAX_WIDTH: f64 = 40.0;
/// Maximum configurable initial reference preview width percentage (never pops up wider than 90%).
pub(crate) const MAX_PREVIEW_MAX_WIDTH: f64 = 90.0;

/// Whether opening a document restores its last remembered page, scroll position, zoom, layout, and rotation.
pub(crate) fn remember_reading_position(settings: &crate::settings::Settings) -> bool {
    settings.flag(REMEMBER_READING_POSITION).unwrap_or(true)
}

/// The reading aids' settings, followed while the app runs, and the reading theme shown for a moment while the reader
/// moves through the reading-theme bar.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reading {
    live: Live,
    preview: Signal<Option<ReadingTheme>>,
}

impl Reading {
    pub(crate) fn new(live: Live) -> Self {
        Self {
            live,
            preview: signal(None),
        }
    }

    /// The live settings handle backing reading and toolbar preferences.
    pub(crate) fn live(self) -> Live {
        self.live
    }

    /// The canvas's `readingRuler` prop, `{height, color, opacity, invert}`: the values the settings hold.
    pub(crate) fn ruler_prop(self) -> JsonValue {
        self.live.read(|settings| {
            let mut ruler = serde_json::Map::new();
            let invert = settings.flag(RULER_INVERT).unwrap_or(false);
            ruler.insert("invert".into(), invert.into());
            for key in [RULER_HEIGHT, RULER_OPACITY] {
                if let Some(value) = settings.number(key) {
                    ruler.insert(prop_name(key).into(), value.into());
                }
            }
            if let Some(color) = settings.text(RULER_COLOR) {
                ruler.insert("color".into(), color.into());
            }
            JsonValue::Object(ruler)
        })
    }

    /// The canvas's `focusScope` prop: the setting, or `null` for the default.
    pub(crate) fn focus_scope_prop(self) -> JsonValue {
        self.live
            .read(|settings| settings.text(FOCUS_SCOPE).map(JsonValue::from))
            .unwrap_or(JsonValue::Null)
    }

    /// The canvas's `ebookPageNumber` prop (`{position, format}` or `null` when hidden).
    pub(crate) fn ebook_page_number_prop(self) -> JsonValue {
        self.live.read(|settings| {
            let pos = EbookPageNumberPosition::parse(settings.text(EBOOK_PAGE_NUMBER_POSITION));
            if pos == EbookPageNumberPosition::Off {
                return JsonValue::Null;
            }
            let fmt = EbookPageNumberFormat::parse(settings.text(EBOOK_PAGE_NUMBER_FORMAT));
            serde_json::json!({
                "position": pos.prop_value(),
                "format": fmt.prop_value(),
            })
        })
    }

    /// The canvas's `autoScrollSpeed` prop: the setting, or `null` for the default.
    pub(crate) fn speed_prop(self) -> JsonValue {
        self.live
            .read(|settings| settings.number(AUTO_SCROLL_SPEED))
            .map_or(JsonValue::Null, JsonValue::from)
    }

    /// The canvas's `reflowFontSize` prop (R.28): the setting, or `null` for the default.
    pub(crate) fn reflow_font_size_prop(self) -> JsonValue {
        self.live
            .read(|settings| settings.number(REFLOW_FONT_SIZE))
            .map_or(JsonValue::Null, JsonValue::from)
    }

    /// The canvas's `reflowPageSize` prop for EPUB / MOBI / reflowable books: `{width, height}` in
    /// PDF points when a fixed preset or custom dimension is configured, or `null` for Auto (window).
    pub(crate) fn reflow_page_size_prop(self) -> JsonValue {
        self.live.read(|settings| {
            let preset =
                ecclesia_core::formats::ReflowPagePreset::parse(settings.text(REFLOW_PAGE_PRESET));
            let unit = settings
                .text(REFLOW_PAGE_UNIT)
                .and_then(ecclesia_core::formats::LengthUnit::parse)
                .unwrap_or_default();
            let landscape = settings.flag(REFLOW_PAGE_LANDSCAPE).unwrap_or(false);
            let Some((width, height)) = ecclesia_core::formats::resolve_reflow_page_points(
                preset,
                settings.text(REFLOW_PAGE_WIDTH),
                settings.text(REFLOW_PAGE_HEIGHT),
                unit,
                landscape,
            ) else {
                return JsonValue::Null;
            };
            serde_json::json!({ "width": f64::from(width), "height": f64::from(height) })
        })
    }

    /// Resolves the user's configured EPUB / MOBI / reflowable book page margins (top, right, bottom, left)
    /// in PDF points.
    #[allow(dead_code)]
    pub(crate) fn reflow_margins(self) -> ecclesia_core::formats::ReflowMargins {
        self.live.read(|settings| {
            let unit = settings
                .text(REFLOW_MARGIN_UNIT)
                .and_then(ecclesia_core::formats::LengthUnit::parse)
                .unwrap_or_default();
            ecclesia_core::formats::resolve_reflow_margins(
                settings.text(REFLOW_MARGIN_TOP),
                settings.text(REFLOW_MARGIN_RIGHT),
                settings.text(REFLOW_MARGIN_BOTTOM),
                settings.text(REFLOW_MARGIN_LEFT),
                unit,
            )
        })
    }

    /// Resolves the user's configured Markdown page margins (top, right, bottom, left) in PDF points.
    pub(crate) fn markdown_margins(self) -> ecclesia_core::formats::ReflowMargins {
        self.live.read(|settings| {
            let unit = settings
                .text(MARKDOWN_MARGIN_UNIT)
                .and_then(ecclesia_core::formats::LengthUnit::parse)
                .unwrap_or_default();
            ecclesia_core::formats::resolve_reflow_margins(
                settings.text(MARKDOWN_MARGIN_TOP),
                settings.text(MARKDOWN_MARGIN_RIGHT),
                settings.text(MARKDOWN_MARGIN_BOTTOM),
                settings.text(MARKDOWN_MARGIN_LEFT),
                unit,
            )
        })
    }

    /// Reads the custom `.css` file configured at `reflow_user_css_path`, if any (capped at 1 MiB).
    pub(crate) fn read_custom_css(self) -> Option<String> {
        const MAX_CSS_BYTES: usize = 1024 * 1024;
        self.live.read(|settings| {
            settings
                .text(REFLOW_USER_CSS_PATH)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|path| match std::fs::read(path) {
                    Ok(bytes) if bytes.len() <= MAX_CSS_BYTES => String::from_utf8(bytes).ok(),
                    _ => None,
                })
        })
    }

    /// Builds [`ecclesia_mupdf::ReflowStyle`] directly from live user settings without a JSON
    /// round-trip. When `for_markdown` is `true`, uses Markdown's dedicated preview font and
    /// margin settings; otherwise uses the EPUB/MOBI reflow settings.
    fn reflow_style_for(self, for_markdown: bool) -> ecclesia_mupdf::ReflowStyle {
        const MAX_CSS_BYTES: usize = 1024 * 1024;
        self.live.read(|settings| {
            let use_document_css = settings.flag(REFLOW_USE_DOCUMENT_CSS).unwrap_or(true);
            let font_family = if for_markdown {
                settings
                    .text(MARKDOWN_PREVIEW_FONT_FAMILY)
                    .or_else(|| settings.text(REFLOW_FONT_FAMILY))
            } else {
                settings.text(REFLOW_FONT_FAMILY)
            }
            .map(str::trim)
            .filter(|s| !s.is_empty());
            let mono_font_family = settings
                .text(REFLOW_MONO_FONT_FAMILY)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let math_font_family = settings
                .text(MARKDOWN_MATH_FONT_FAMILY)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let file_css = settings
                .text(REFLOW_USER_CSS_PATH)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|path| match std::fs::read(path) {
                    Ok(bytes) if bytes.len() <= MAX_CSS_BYTES => match String::from_utf8(bytes) {
                        Ok(text) => Some(text),
                        Err(err) => {
                            log::warn!("custom CSS file `{path}` is not valid UTF-8: {err}");
                            None
                        }
                    },
                    Ok(bytes) => {
                        log::warn!(
                            "custom CSS file `{path}` is too large ({} bytes, max {MAX_CSS_BYTES})",
                            bytes.len()
                        );
                        None
                    }
                    Err(err) => {
                        log::warn!("cannot read custom CSS file `{path}`: {err}");
                        None
                    }
                });
            let justify_doc = settings.flag(MARKDOWN_JUSTIFY_DOCUMENT).unwrap_or(false);
            let justify_para = settings.flag(MARKDOWN_JUSTIFY_PARAGRAPHS).unwrap_or(false);
            let justify_tables = settings.flag(MARKDOWN_JUSTIFY_TABLES).unwrap_or(false);
            let hyphenate = settings.flag(MARKDOWN_HYPHENATE).unwrap_or(false);
            let justify_css =
                build_markdown_typography_css(justify_doc, justify_para, justify_tables, hyphenate);
            let body_pt = if for_markdown {
                resolve_markdown_font_size_pt(settings)
            } else {
                resolve_reflow_font_size_pt(settings)
            };
            let mono_size_opt = settings
                .number(REFLOW_MONO_FONT_SIZE)
                .filter(|v| v.is_finite())
                .map(clamp_mono_font_size);
            let mono_size_css = if mono_size_opt.is_some() || for_markdown || !use_document_css {
                Some(build_mono_font_size_css(mono_size_opt, body_pt))
            } else {
                None
            };
            let markdown_math_font_size_pt = settings
                .number(MARKDOWN_MATH_FONT_SIZE)
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(clamp_math_font_size);
            let (m_top, m_right, m_bottom, m_left, m_unit) = if for_markdown {
                (
                    MARKDOWN_MARGIN_TOP,
                    MARKDOWN_MARGIN_RIGHT,
                    MARKDOWN_MARGIN_BOTTOM,
                    MARKDOWN_MARGIN_LEFT,
                    MARKDOWN_MARGIN_UNIT,
                )
            } else {
                (
                    REFLOW_MARGIN_TOP,
                    REFLOW_MARGIN_RIGHT,
                    REFLOW_MARGIN_BOTTOM,
                    REFLOW_MARGIN_LEFT,
                    REFLOW_MARGIN_UNIT,
                )
            };
            let unit = settings
                .text(m_unit)
                .and_then(ecclesia_core::formats::LengthUnit::parse)
                .unwrap_or_default();
            let margin_css = ecclesia_core::formats::resolve_reflow_margins(
                settings.text(m_top),
                settings.text(m_right),
                settings.text(m_bottom),
                settings.text(m_left),
                unit,
            )
            .to_at_page_css();
            let mut combined = String::new();
            for part in [
                justify_css.as_deref(),
                mono_size_css.as_deref(),
                margin_css.as_deref(),
                file_css.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(part);
            }
            let combined_user_css = (!combined.is_empty()).then_some(combined);
            let user_css = ecclesia_core::formats::build_reflow_css_with_mono(
                font_family,
                mono_font_family,
                combined_user_css.as_deref(),
            );
            let markdown_landscape_wide_tables = settings
                .flag(MARKDOWN_LANDSCAPE_WIDE_TABLES)
                .unwrap_or(false);
            ecclesia_mupdf::ReflowStyle {
                use_document_css,
                user_css,
                font_family: font_family.map(str::to_owned),
                markdown_landscape_wide_tables,
                markdown_math_font_family: math_font_family.map(str::to_owned),
                markdown_math_font_size_pt,
            }
        })
    }

    /// Builds [`ecclesia_mupdf::ReflowStyle`] for EPUB / MOBI / HTML / FB2 books.
    fn reflow_style(self) -> ecclesia_mupdf::ReflowStyle {
        self.reflow_style_for(false)
    }

    /// The canvas's `reflowStyle` prop: `{useDocumentCss, userCss, markdownLandscapeWideTables, markdownMathFontFamily, markdownMathFontSizePt}`
    /// synthesized from the chosen system font family, optional custom `.css` file, and Markdown
    /// reading preferences.
    pub(crate) fn reflow_style_prop(self) -> JsonValue {
        let style = self.reflow_style();
        let mut obj = serde_json::Map::new();
        obj.insert(
            "useDocumentCss".into(),
            JsonValue::Bool(style.use_document_css),
        );
        obj.insert(
            "markdownLandscapeWideTables".into(),
            JsonValue::Bool(style.markdown_landscape_wide_tables),
        );
        if let Some(font) = style.font_family {
            obj.insert("fontFamily".into(), JsonValue::String(font));
        }
        if let Some(css) = style.user_css {
            obj.insert("userCss".into(), JsonValue::String(css));
        }
        if let Some(font) = style.markdown_math_font_family {
            obj.insert("markdownMathFontFamily".into(), JsonValue::String(font));
        }
        if let Some(size_pt) = style.markdown_math_font_size_pt {
            obj.insert(
                "markdownMathFontSizePt".into(),
                JsonValue::from(f64::from(size_pt)),
            );
        }
        JsonValue::Object(obj)
    }

    /// Returns `(font_size_pt, ReflowStyle)` from live user settings for exporting Markdown to A4 PDF.
    pub(crate) fn markdown_export_config(self) -> (f32, ecclesia_mupdf::ReflowStyle) {
        let font_size = self.live.read(resolve_markdown_font_size_pt);
        let style = self.reflow_style_for(true);
        (font_size, style)
    }

    /// Current Markdown body font size in points (`8.0..=32.0`), reading `markdown_font_size`
    /// first and falling back to `reflow_font_size` (`12 pt` default).
    pub(crate) fn markdown_font_size_pt(self) -> f32 {
        self.live.read(resolve_markdown_font_size_pt)
    }

    /// Steps the Markdown body font size by `delta_pt`, clamping to `[8.0, 32.0]`, persists
    /// `markdown_font_size` (removing it when equal to the inherited `reflow_font_size` default),
    /// and returns the resulting size in points.
    pub(crate) fn step_markdown_font_size(self, delta_pt: f32) -> f32 {
        let (current, fallback_pt) = untracked(|| {
            self.live.read(|s| {
                (
                    resolve_markdown_font_size_pt(s),
                    resolve_reflow_font_size_pt(s),
                )
            })
        });
        let next =
            ecclesia_core::markdown_pdf::clamp_markdown_font_size((current + delta_pt).round());
        self.live.change(|s| {
            let is_default = (next - fallback_pt).abs() < 0.01;
            s.set_number(MARKDOWN_FONT_SIZE, (!is_default).then_some(f64::from(next)));
        });
        next
    }

    /// Resets the Markdown body font size back to the inherited `reflow_font_size` default and
    /// returns it.
    pub(crate) fn reset_markdown_font_size(self) -> f32 {
        let mut reset_pt = ecclesia_core::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT;
        self.live.change(|s| {
            s.set_number(MARKDOWN_FONT_SIZE, None);
            reset_pt = resolve_markdown_font_size_pt(s);
        });
        reset_pt
    }

    /// Current Markdown display width percentage (`30.0..=100.0`), or `None` for Auto (`860 px`).
    #[must_use]
    pub(crate) fn markdown_width_percent(self) -> Option<f32> {
        clamp_markdown_width_percent(self.live.read(|s| {
            s.number(MARKDOWN_WIDTH_PERCENT)
                .filter(|v| v.is_finite())
                .map(|v| v as f32)
        }))
    }

    /// Sets the Markdown display width percentage (`Some(30.0..=100.0)`), or clears it for Auto (`None`).
    pub(crate) fn set_markdown_width_percent(self, percent: Option<f32>) {
        let clamped = clamp_markdown_width_percent(percent);
        self.live.change(|s| {
            s.set_number(MARKDOWN_WIDTH_PERCENT, clamped.map(f64::from));
        });
    }

    /// Steps the Markdown display width percentage by `delta` (starting from `75.0%` when currently
    /// Auto), clamping to `[30.0, 100.0]`, persists it, and returns the resulting percentage.
    pub(crate) fn step_markdown_width_percent(self, delta: f32) -> f32 {
        let current = untracked(|| self.markdown_width_percent()).unwrap_or(75.0);
        let next = (current + delta)
            .clamp(MIN_MARKDOWN_WIDTH_PERCENT, MAX_MARKDOWN_WIDTH_PERCENT)
            .round();
        self.set_markdown_width_percent(Some(next));
        next
    }

    /// Returns the resolved [`Palette`] (`paper`, `ink`, and optional `link`) for the native
    /// Markdown reader, honoring the active Reading Theme (`Light`, `SoftPaper`, `Sepia`, `Dark`,
    /// `Charcoal`, `Espresso`, `Oled`, `HighContrast`, `Custom`, or `App`) and live previews.
    ///
    /// When `document_colors` is `Own` (and no preview is active), falls back to the App theme's
    /// palette so Markdown matches the window theme while keeping AA-readable link colors.
    pub(crate) fn markdown_palette(self) -> Palette {
        let preview = self.preview.get();
        if self.document_colors() == DocumentColors::Own && preview.is_none() {
            return self.palette(ReadingTheme::App);
        }
        self.palette(preview.unwrap_or_else(|| self.reading_theme()))
    }

    /// Returns `(paper_background, ink_foreground)` for the native Markdown reader, honoring the
    /// active Reading Theme (Light, Sepia, Dark, Custom, or App theme).
    #[allow(dead_code)]
    pub(crate) fn markdown_paper_ink(self) -> (AdaptiveColor, AdaptiveColor) {
        let palette = self.markdown_palette();
        let to_adaptive = |c: Rgb| {
            let value = u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
            Hsla::from(rgb(value)).into()
        };
        (to_adaptive(palette.paper), to_adaptive(palette.ink))
    }

    /// The canvas's `paperTexture` prop: the grain's strength, or 0 while the setting is off (R.23).
    pub(crate) fn paper_texture_prop(self) -> JsonValue {
        let on = self.live.read(|s| s.flag(PAPER_TEXTURE).unwrap_or(false));
        JsonValue::from(if on {
            ecclesia_core::darkmode::paper::DEFAULT_STRENGTH
        } else {
            0.0
        })
    }

    /// The canvas's `hoverDelay` prop (R.25): the delay in milliseconds, or `false` when previews are off.
    pub(crate) fn hover_delay_prop(self) -> JsonValue {
        self.live.read(|settings| {
            if settings.flag(REF_PREVIEW) == Some(false) {
                return JsonValue::Bool(false);
            }
            let delay = settings
                .number(REF_PREVIEW_DELAY)
                .unwrap_or(DEFAULT_PREVIEW_DELAY);
            delay.clamp(0.0, MAX_PREVIEW_DELAY).into()
        })
    }

    /// The canvas's `hoverMaxWidthPct` prop: maximum initial reference preview width as a
    /// percentage of the page width (`40..=90`, default `90`).
    pub(crate) fn hover_max_width_pct_prop(self) -> JsonValue {
        self.live
            .read(|settings| clamp_preview_max_width(settings.number(REF_PREVIEW_MAX_WIDTH)).into())
    }

    /// How the pages take the theme's colours now (R.14).
    pub(crate) fn document_colors(self) -> DocumentColors {
        self.live.read(|settings| {
            settings
                .text(DOCUMENT_COLORS)
                .and_then(DocumentColors::of)
                .unwrap_or_default()
        })
    }

    /// Keeps `colors` as the way the pages take the theme's colours.
    pub(crate) fn set_document_colors(self, colors: DocumentColors) {
        self.live.change(|settings| {
            let is_default = colors == DocumentColors::default();
            settings.set_text(DOCUMENT_COLORS, (!is_default).then_some(colors.id()));
        });
    }

    /// The pages in the theme's colours (keeping pictures), or in the document's own again.
    pub(crate) fn toggle_document_colors(self) {
        self.set_document_colors(match self.document_colors() {
            DocumentColors::Own => DocumentColors::Smart,
            DocumentColors::Smart | DocumentColors::Everything => DocumentColors::Own,
        });
    }

    /// The reading theme kept in the settings (R.15).
    pub(crate) fn reading_theme(self) -> ReadingTheme {
        self.live.read(|settings| {
            settings
                .text(READING_THEME)
                .and_then(ReadingTheme::parse)
                .unwrap_or_default()
        })
    }

    /// Keeps `reading_theme` as the reading theme. Choosing one says the reader wants the pages in it, so pages in
    /// the document's own colours switch to smart.
    pub(crate) fn set_reading_theme(self, reading_theme: ReadingTheme) {
        let is_default = reading_theme == ReadingTheme::default();
        let own = untracked(|| self.document_colors()) == DocumentColors::Own;
        self.live.change(|settings| {
            settings.set_text(READING_THEME, (!is_default).then_some(reading_theme.id()));
            if own {
                settings.set_text(DOCUMENT_COLORS, Some(DocumentColors::Smart.id()));
            }
        });
    }

    /// Shows `reading_theme` on the pages without keeping it (`None`: the kept one again).
    pub(crate) fn preview(self, reading_theme: Option<ReadingTheme>) {
        let _ = self.preview.try_set(reading_theme);
    }

    /// The colours of `theme`: the app theme's text, background and AA-readable accent link,
    /// the reader's own, or the built-in ones.
    pub(crate) fn palette(self, reading_theme: ReadingTheme) -> Palette {
        match reading_theme {
            ReadingTheme::App => Self::resolve_app_palette(
                themes::rgb(theme().background),
                themes::rgb(theme().foreground),
                themes::rgb(theme().primary),
                themes::rgb(theme().ring),
            ),
            ReadingTheme::Custom => self.custom_palette(),
            built_in => built_in
                .palette()
                .expect("every other theme has colours of its own"),
        }
    }

    /// Derives the `ReadingTheme::App` reading palette from an app theme's `background`,
    /// `foreground`, `primary`, and `ring` colors, ensuring links stay distinct and WCAG AA
    /// readable on `paper`.
    pub(crate) fn resolve_app_palette(paper: Rgb, ink: Rgb, primary: Rgb, ring: Rgb) -> Palette {
        // Prefer `primary` when chromatic; for monochrome themes (Quiet Light/Dark, Neutral) use
        // `ring` if chromatic so links remain visually distinct from body ink, then guarantee
        // WCAG AA (4.5:1) contrast on `paper`.
        let chroma = |c: Rgb| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
        let raw_link = if chroma(primary) >= 24 {
            primary
        } else if chroma(ring) >= 24 {
            ring
        } else if is_dark(paper) {
            [0x8a, 0xb4, 0xf8]
        } else {
            [0x09, 0x69, 0xda]
        };
        let safe_link = themes::readable(raw_link, &[paper], ink);
        Palette {
            ink,
            paper,
            link: Some(safe_link),
        }
    }

    /// The reader's own ink and paper; each one unset or not `#rrggbb` is the light theme's.
    pub(crate) fn custom_palette(self) -> Palette {
        let light = ReadingTheme::Light
            .palette()
            .expect("the light theme has colours of its own");
        let (ink, paper) = self.live.read(|settings| {
            let color = |key| settings.text(key).and_then(parse_hex);
            (color(READING_INK), color(READING_PAPER))
        });
        Palette::custom(ink.unwrap_or(light.ink), paper.unwrap_or(light.paper))
    }

    /// Keeps `color` as the custom theme's ink or paper (`key`), `None` to forget it.
    pub(crate) fn set_custom_color(self, key: &'static str, color: Option<Rgb>) {
        self.live
            .change(|settings| settings.set_text(key, color.map(hex).as_deref()));
    }

    /// The canvas's `pageColors` prop: `null` for the document's own colours, else `{ink, paper, link, pictures}`
    /// from the reading theme (the one previewed, while the reader moves through the bar). Reading it subscribes to
    /// the settings, the preview and the app theme.
    pub(crate) fn page_colors_prop(self) -> JsonValue {
        let preview = self.preview.get();
        let pictures = match (self.document_colors(), preview) {
            (DocumentColors::Own, None) => return JsonValue::Null,
            (DocumentColors::Own | DocumentColors::Smart, _) => Pictures::Keep,
            (DocumentColors::Everything, _) => Pictures::Recolor,
        };
        let colors = self
            .palette(preview.unwrap_or_else(|| self.reading_theme()))
            .page_colors(pictures);
        let mut prop = serde_json::json!({
            "ink": hex(colors.ink),
            "paper": hex(colors.paper),
            "pictures": match colors.pictures {
                Pictures::Keep => "keep",
                Pictures::Recolor => "recolor",
            },
        });
        if let Some(link) = colors.link {
            prop["link"] = hex(link).into();
        }
        prop
    }

    /// Switches between tinting the band and dimming the page around it, and keeps the choice.
    pub(crate) fn toggle_invert(self) {
        self.live.change(|settings| {
            let invert = !settings.flag(RULER_INVERT).unwrap_or(false);
            settings.set_flag(RULER_INVERT, invert.then_some(true));
        });
    }

    /// Keeps the auto-scroll speed the reader picked (the canvas's `autoScrollSpeed` event). The canvas has it
    /// already, so nothing that shows the settings needs telling.
    pub(crate) fn on_canvas_event(self, event: &NativeEvent) {
        if &*event.name != "autoScrollSpeed" {
            return;
        }
        if let Some(speed) = event.data.get("speed").and_then(JsonValue::as_f64) {
            let mut settings = settings::shared();
            let changed = speed != f64::from(DEFAULT_SPEED);
            settings.set_number(AUTO_SCROLL_SPEED, changed.then_some(speed));
            settings.save();
        }
    }
}

/// How the pages take the theme's colours (R.14), as `document_colors` keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DocumentColors {
    /// The document's own colours.
    #[default]
    Own,
    /// The theme's text and background; photos and artwork keep their colours (Enhanced's smart dark mode).
    Smart,
    /// The theme's text and background, pictures included.
    Everything,
}

impl DocumentColors {
    /// Every choice, in the order the settings window shows them.
    pub(crate) const ALL: [Self; 3] = [Self::Own, Self::Smart, Self::Everything];

    /// Its value in `settings.toml`.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Own => "off",
            Self::Smart => "smart",
            Self::Everything => "all",
        }
    }

    fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|colors| colors.id() == id)
    }

    /// The localization key of its name.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Own => "settings.document_colors.own",
            Self::Smart => "settings.document_colors.smart",
            Self::Everything => "settings.document_colors.everything",
        }
    }
}

/// `#rrggbb` (either case) as a colour.
/// Parses `#rrggbb` or `rgb(r, g, b)` into an `[r, g, b]` triple.
pub(crate) fn parse_hex(text: &str) -> Option<Rgb> {
    let trimmed = text.trim();
    if let Some(inner) = trimmed
        .strip_prefix("rgb(")
        .or_else(|| trimmed.strip_prefix("RGB("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let mut parts = inner.split(',').map(|s| s.trim().parse::<u8>().ok());
        let r = parts.next()??;
        let g = parts.next()??;
        let b = parts.next()??;
        return parts.next().is_none().then_some([r, g, b]);
    }
    let hex = trimmed.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    Some([16, 8, 0].map(|shift| ((value >> shift) & 0xff) as u8))
}

/// A colour as `#rrggbb`.
pub(crate) fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The `readingRuler` prop's name for a ruler setting (`reading_ruler_height`: `height`).
fn prop_name(key: &str) -> &str {
    key.strip_prefix("reading_ruler_").unwrap_or(key)
}

/// Clamps a configured initial reference preview width percentage into `40..=90`, falling back to
/// [`DEFAULT_PREVIEW_MAX_WIDTH`] when missing or non-finite.
fn clamp_preview_max_width(pct: Option<f64>) -> f64 {
    pct.filter(|v| v.is_finite())
        .unwrap_or(DEFAULT_PREVIEW_MAX_WIDTH)
        .clamp(MIN_PREVIEW_MAX_WIDTH, MAX_PREVIEW_MAX_WIDTH)
}

/// Clamps an optional Markdown display width percentage into `[30.0, 100.0]` rounded to whole
/// percent, returning `None` when unset or non-finite (`Auto (860 px)`).
#[must_use]
pub(crate) fn clamp_markdown_width_percent(raw: Option<f32>) -> Option<f32> {
    raw.filter(|v| v.is_finite()).map(|v| {
        v.clamp(MIN_MARKDOWN_WIDTH_PERCENT, MAX_MARKDOWN_WIDTH_PERCENT)
            .round()
    })
}

/// Clamps a configured Markdown/reflow font size in points into `[8.0, 32.0]`, falling back to
/// [`ecclesia_core::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT`] when missing or non-finite.
pub(crate) fn clamp_markdown_font_size(size: Option<f64>) -> f32 {
    match size {
        Some(v) if v.is_finite() => ecclesia_core::markdown_pdf::clamp_markdown_font_size(v as f32),
        _ => ecclesia_core::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT,
    }
}

/// Clamps an explicit monospace / code font size in points to `[6.0, 32.0]`.
pub(crate) fn clamp_mono_font_size(size: f64) -> f32 {
    if size.is_finite() {
        (size as f32).clamp(6.0, 32.0)
    } else {
        ecclesia_core::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT
            * ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE
    }
}

/// Clamps an explicit Markdown math font size in points to `[6.0, 36.0]`.
pub(crate) fn clamp_math_font_size(raw: f64) -> f32 {
    if raw.is_finite() {
        (raw as f32).clamp(MIN_MATH_FONT_SIZE_PT, MAX_MATH_FONT_SIZE_PT)
    } else {
        ecclesia_core::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT
    }
}

/// Resolves the reflowable book (EPUB, FB2, MOBI, HTML) body font size in points (`8.0..=32.0`,
/// default `12.0 pt`).
#[must_use]
pub(crate) fn resolve_reflow_font_size_pt(settings: &crate::settings::Settings) -> f32 {
    clamp_markdown_font_size(settings.number(REFLOW_FONT_SIZE))
}

/// Resolves the Markdown body font size in points (`8.0..=32.0`), falling back to
/// `reflow_font_size` (`1.0x`, default `12.0 pt`) when `markdown_font_size` is unset.
#[must_use]
pub(crate) fn resolve_markdown_font_size_pt(settings: &crate::settings::Settings) -> f32 {
    let raw = settings
        .number(MARKDOWN_FONT_SIZE)
        .filter(|v| v.is_finite())
        .or_else(|| settings.number(REFLOW_FONT_SIZE));
    clamp_markdown_font_size(raw)
}

/// Resolves the monospace / code font size in points (`6.0..=32.0`), defaulting to
/// `DEFAULT_MONO_FONT_SCALE` (`0.95x`) of `body_pt` when `reflow_mono_font_size` is unset.
#[must_use]
pub(crate) fn resolve_mono_font_size_pt(settings: &crate::settings::Settings, body_pt: f32) -> f32 {
    if let Some(raw) = settings
        .number(REFLOW_MONO_FONT_SIZE)
        .filter(|v| v.is_finite())
    {
        clamp_mono_font_size(raw)
    } else {
        (body_pt * ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE).clamp(6.0, 32.0)
    }
}

/// Resolves the Markdown LaTeX math font size in points (`6.0..=36.0`), defaulting to `1.0x` of
/// the resolved Markdown body font size when `markdown_math_font_size` is unset.
#[must_use]
pub(crate) fn resolve_math_font_size_pt(settings: &crate::settings::Settings) -> f32 {
    if let Some(raw) = settings
        .number(MARKDOWN_MATH_FONT_SIZE)
        .filter(|v| v.is_finite())
    {
        clamp_math_font_size(raw)
    } else {
        resolve_markdown_font_size_pt(settings)
    }
}

/// Resolves the Markdown source editor font size in points (`6.0..=32.0`), falling back to the
/// resolved Markdown monospace font size (`0.95x` Markdown body size by default) when
/// `markdown_editor_font_size` is unset.
#[must_use]
pub(crate) fn resolve_editor_font_size_pt(settings: &crate::settings::Settings) -> f32 {
    if let Some(raw) = settings
        .number(MARKDOWN_EDITOR_FONT_SIZE)
        .filter(|v| v.is_finite())
    {
        clamp_mono_font_size(raw)
    } else {
        let md_body = resolve_markdown_font_size_pt(settings);
        resolve_mono_font_size_pt(settings, md_body)
    }
}

/// Builds the CSS rule governing monospace/code font size as a proportional `em` ratio relative
/// to the enclosing context (`0.95em` by default, or `mono_pt / body_pt` clamped to `[0.4, 2.5]`
/// when customized) so code inside headings, tables, and footnotes scales harmoniously while
/// nested `pre code` never double-scales.
pub(crate) fn build_mono_font_size_css(mono_pt: Option<f32>, body_pt: f32) -> String {
    let ratio = match mono_pt {
        Some(pt) if pt.is_finite() && pt > 0.0 && body_pt.is_finite() && body_pt > 0.0 => {
            (pt / body_pt).clamp(0.4, 2.5)
        }
        _ => ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE,
    };
    format!(
        "code, pre, tt, kbd, samp {{ font-size: {ratio:.4}em !important; }}\n\
         pre code {{ font-size: 1em !important; }}\n"
    )
}

/// Builds CSS text-justification rules for Markdown/reflow documents from the user's toggles.
#[cfg(test)]
pub(crate) fn build_markdown_justify_css(
    whole_document: bool,
    paragraphs: bool,
    tables: bool,
) -> Option<String> {
    build_markdown_typography_css(whole_document, paragraphs, tables, false)
}

/// Builds CSS text-justification and Typst-style automatic hyphenation rules for Markdown/reflow documents.
pub(crate) fn build_markdown_typography_css(
    whole_document: bool,
    paragraphs: bool,
    tables: bool,
    hyphenate: bool,
) -> Option<String> {
    let mut rules = String::new();
    if whole_document {
        rules
            .push_str("body, div, p, li, blockquote, td, th { text-align: justify !important; }\n");
        rules.push_str("code, pre, pre code, tt, kbd, samp { text-align: left !important; }\n");
    } else {
        if paragraphs {
            rules.push_str("div, p, li, blockquote { text-align: justify !important; }\n");
        }
        if tables {
            rules.push_str("td, th { text-align: justify !important; }\n");
        }
    }
    if hyphenate {
        rules.push_str("body, div, p, li, blockquote, td, th { hyphens: auto !important; }\n");
        rules.push_str("code, pre, pre code, tt, kbd, samp { hyphens: none !important; }\n");
    }
    if rules.is_empty() { None } else { Some(rules) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_justify_css_covers_document_paragraphs_and_tables() {
        assert_eq!(build_markdown_justify_css(false, false, false), None);
        let doc = build_markdown_justify_css(true, false, false).expect("doc css");
        assert!(
            doc.contains("body, div, p, li, blockquote, td, th")
                && doc.contains("text-align: justify !important")
        );
        let para = build_markdown_justify_css(false, true, false).expect("para css");
        assert!(para.contains("div, p, li, blockquote") && !para.contains("td, th"));
        let tbl = build_markdown_justify_css(false, false, true).expect("table css");
        assert!(tbl.contains("td, th") && !para.contains("td, th"));
        let both = build_markdown_justify_css(false, true, true).expect("both css");
        assert!(both.contains("div, p, li, blockquote") && both.contains("td, th"));
        let hyph = build_markdown_typography_css(false, false, false, true).expect("hyph css");
        assert!(hyph.contains("hyphens: auto !important"));
        let default_mono_css = build_mono_font_size_css(None, 12.0);
        assert!(default_mono_css.contains("font-size: 0.9500em !important"));
        assert!(default_mono_css.contains("pre code { font-size: 1em !important; }"));
        let custom_mono_css = build_mono_font_size_css(Some(12.0), 15.0);
        assert!(custom_mono_css.contains("font-size: 0.8000em !important"));
        assert!(custom_mono_css.contains("pre code { font-size: 1em !important; }"));
    }

    #[test]
    fn preview_max_width_never_exceeds_90_percent() {
        assert_eq!(DEFAULT_PREVIEW_MAX_WIDTH, 90.0);
        assert_eq!(MAX_PREVIEW_MAX_WIDTH, 90.0);
        assert_eq!(clamp_preview_max_width(None), 90.0);
        assert_eq!(clamp_preview_max_width(Some(90.0)), 90.0);
        assert_eq!(clamp_preview_max_width(Some(95.0)), 90.0);
        assert_eq!(clamp_preview_max_width(Some(100.0)), 90.0);
        assert_eq!(clamp_preview_max_width(Some(150.0)), 90.0);
        assert_eq!(clamp_preview_max_width(Some(65.0)), 65.0);
        assert_eq!(clamp_preview_max_width(Some(10.0)), 40.0);
        assert_eq!(clamp_preview_max_width(Some(f64::NAN)), 90.0);
    }

    #[test]
    fn document_colours_round_trip_and_unknown_values_are_the_default() {
        for colors in DocumentColors::ALL {
            assert_eq!(DocumentColors::of(colors.id()), Some(colors));
        }
        assert_eq!(DocumentColors::of("sepia"), None);
        assert_eq!(DocumentColors::default().id(), "off");
    }

    #[test]
    fn hex_colours_round_trip() {
        assert_eq!(parse_hex("#F4ecD8"), Some([0xf4, 0xec, 0xd8]));
        assert_eq!(parse_hex("rgb(244, 236, 216)"), Some([0xf4, 0xec, 0xd8]));
        assert_eq!(hex([0xf4, 0xec, 0xd8]), "#f4ecd8");
        assert_eq!(parse_hex("f4ecd8"), None);
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(parse_hex("#f4ecdz"), None);
        assert_eq!(parse_hex("rgb(300, 0, 0)"), None);
    }

    #[test]
    fn clamp_markdown_font_size_handles_nan_infinity_and_bounds() {
        let default_pt = ecclesia_core::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT;
        assert_eq!(clamp_markdown_font_size(None), default_pt);
        assert_eq!(clamp_markdown_font_size(Some(f64::NAN)), default_pt);
        assert_eq!(clamp_markdown_font_size(Some(f64::INFINITY)), default_pt);
        assert_eq!(
            clamp_markdown_font_size(Some(f64::NEG_INFINITY)),
            default_pt
        );
        assert_eq!(clamp_markdown_font_size(Some(2.0)), 8.0);
        assert_eq!(clamp_markdown_font_size(Some(14.5)), 14.5);
        assert_eq!(clamp_markdown_font_size(Some(99.0)), 32.0);
    }

    #[test]
    fn clamp_markdown_width_percent_handles_auto_bounds_and_non_finite() {
        assert_eq!(clamp_markdown_width_percent(None), None);
        assert_eq!(clamp_markdown_width_percent(Some(f32::NAN)), None);
        assert_eq!(clamp_markdown_width_percent(Some(f32::INFINITY)), None);
        assert_eq!(clamp_markdown_width_percent(Some(f32::NEG_INFINITY)), None);
        assert_eq!(clamp_markdown_width_percent(Some(10.0)), Some(30.0));
        assert_eq!(clamp_markdown_width_percent(Some(74.6)), Some(75.0));
        assert_eq!(clamp_markdown_width_percent(Some(140.0)), Some(100.0));
    }

    #[test]
    fn ebook_page_number_position_and_format_round_trip() {
        assert_eq!(
            EbookPageNumberPosition::default(),
            EbookPageNumberPosition::BottomRight
        );
        assert_eq!(
            EbookPageNumberPosition::parse(None),
            EbookPageNumberPosition::BottomRight
        );
        for pos in EbookPageNumberPosition::ALL {
            assert_eq!(EbookPageNumberPosition::parse(pos.setting_value()), pos);
            assert_eq!(EbookPageNumberPosition::parse(Some(pos.prop_value())), pos);
        }
        assert_eq!(
            EbookPageNumberFormat::default(),
            EbookPageNumberFormat::Slash
        );
        assert_eq!(
            EbookPageNumberFormat::parse(None),
            EbookPageNumberFormat::Slash
        );
        for fmt in EbookPageNumberFormat::ALL {
            assert_eq!(EbookPageNumberFormat::parse(fmt.setting_value()), fmt);
            assert_eq!(EbookPageNumberFormat::parse(Some(fmt.prop_value())), fmt);
        }
    }

    #[test]
    fn font_size_resolution_matches_default_ratios_and_allows_independent_overrides() {
        let mut s = crate::settings::Settings::default();

        // 1. Default 12 pt base with no overrides: Reflow = 12, Markdown = 12 (1.0x),
        //    Math = 12 (1.0x), Monospace = 11.4 (0.95x), Editor = 11.4 (0.95x).
        let reflow = resolve_reflow_font_size_pt(&s);
        let md = resolve_markdown_font_size_pt(&s);
        let math = resolve_math_font_size_pt(&s);
        let mono = resolve_mono_font_size_pt(&s, md);
        let editor = resolve_editor_font_size_pt(&s);
        assert!((reflow - 12.0).abs() < 1e-4);
        assert!((md - 12.0).abs() < 1e-4);
        assert!((math - 12.0).abs() < 1e-4);
        assert!((mono - 11.4).abs() < 1e-4);
        assert!((editor - 11.4).abs() < 1e-4);

        // 2. Raising base reflow size to 15 pt scales inherited defaults cleanly:
        //    Reflow = 15, Markdown = 15 (1.0x), Math = 15 (1.0x),
        //    Monospace = 14.25 (0.95x), Editor = 14.25 (0.95x).
        s.set_number(REFLOW_FONT_SIZE, Some(15.0));
        let reflow = resolve_reflow_font_size_pt(&s);
        let md = resolve_markdown_font_size_pt(&s);
        let math = resolve_math_font_size_pt(&s);
        let mono = resolve_mono_font_size_pt(&s, md);
        let editor = resolve_editor_font_size_pt(&s);
        assert!((reflow - 15.0).abs() < 1e-4);
        assert!((md - 15.0).abs() < 1e-4);
        assert!((math - 15.0).abs() < 1e-4);
        assert!((mono - 14.25).abs() < 1e-4);
        assert!((editor - 14.25).abs() < 1e-4);

        // 3. Overriding Markdown body leaves reflowable books untouched while Math, Monospace,
        //    and Editor inherit from Markdown body.
        s.set_number(MARKDOWN_FONT_SIZE, Some(16.0));
        assert!((resolve_reflow_font_size_pt(&s) - 15.0).abs() < 1e-4);
        assert!((resolve_markdown_font_size_pt(&s) - 16.0).abs() < 1e-4);
        assert!((resolve_math_font_size_pt(&s) - 16.0).abs() < 1e-4);
        assert!((resolve_mono_font_size_pt(&s, 16.0) - 15.2).abs() < 1e-4);
        assert!((resolve_editor_font_size_pt(&s) - 15.2).abs() < 1e-4);

        // 4. Overriding Monospace updates Editor fallback without changing Math or body sizes.
        s.set_number(REFLOW_MONO_FONT_SIZE, Some(13.5));
        assert!((resolve_mono_font_size_pt(&s, 16.0) - 13.5).abs() < 1e-4);
        assert!((resolve_editor_font_size_pt(&s) - 13.5).abs() < 1e-4);
        assert!((resolve_math_font_size_pt(&s) - 16.0).abs() < 1e-4);

        // 5. Overriding Math and Editor independently leaves all other sizes unaffected.
        s.set_number(MARKDOWN_MATH_FONT_SIZE, Some(19.5));
        s.set_number(MARKDOWN_EDITOR_FONT_SIZE, Some(11.0));
        assert!((resolve_reflow_font_size_pt(&s) - 15.0).abs() < 1e-4);
        assert!((resolve_markdown_font_size_pt(&s) - 16.0).abs() < 1e-4);
        assert!((resolve_math_font_size_pt(&s) - 19.5).abs() < 1e-4);
        assert!((resolve_mono_font_size_pt(&s, 16.0) - 13.5).abs() < 1e-4);
        assert!((resolve_editor_font_size_pt(&s) - 11.0).abs() < 1e-4);

        // 6. Clamping boundaries and non-finite inputs for math font size.
        assert_eq!(clamp_math_font_size(2.0), MIN_MATH_FONT_SIZE_PT);
        assert_eq!(clamp_math_font_size(99.0), MAX_MATH_FONT_SIZE_PT);
        assert_eq!(
            clamp_math_font_size(f64::NAN),
            ecclesia_core::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT
        );
    }
}
