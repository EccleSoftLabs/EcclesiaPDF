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
/// Settings key for the optional system font family used for Markdown LaTeX math (`None` = built-in serif).
pub(crate) const MARKDOWN_MATH_FONT_FAMILY: &str = "markdown_math_font_family";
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
/// Default maximum initial reference preview width percentage (SumatraPDF Enhanced default).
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

    /// The canvas's `reflowStyle` prop: `{useDocumentCss, userCss, markdownLandscapeWideTables, markdownMathFontFamily}`
    /// synthesized from the chosen system font family, optional custom `.css` file, and Markdown
    /// reading preferences.
    pub(crate) fn reflow_style_prop(self) -> JsonValue {
        const MAX_CSS_BYTES: usize = 1024 * 1024;
        self.live.read(|settings| {
            let use_document_css = settings.flag(REFLOW_USE_DOCUMENT_CSS).unwrap_or(true);
            let font_family = settings
                .text(REFLOW_FONT_FAMILY)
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
            let combined_user_css = match (file_css.as_deref(), justify_css.as_deref()) {
                (Some(file), Some(just)) => Some(format!("{file}\n{just}")),
                (Some(file), None) => Some(file.to_owned()),
                (None, Some(just)) => Some(just.to_owned()),
                (None, None) => None,
            };
            let user_css = ecclesia_core::formats::build_reflow_css_with_mono(
                font_family,
                mono_font_family,
                combined_user_css.as_deref(),
            );
            let landscape_wide = settings
                .flag(MARKDOWN_LANDSCAPE_WIDE_TABLES)
                .unwrap_or(false);
            let mut obj = serde_json::Map::new();
            obj.insert("useDocumentCss".into(), JsonValue::Bool(use_document_css));
            obj.insert(
                "markdownLandscapeWideTables".into(),
                JsonValue::Bool(landscape_wide),
            );
            if let Some(font) = font_family {
                obj.insert("fontFamily".into(), JsonValue::String(font.to_owned()));
            }
            if let Some(css) = user_css {
                obj.insert("userCss".into(), JsonValue::String(css));
            }
            if let Some(font) = math_font_family {
                obj.insert(
                    "markdownMathFontFamily".into(),
                    JsonValue::String(font.to_owned()),
                );
            }
            JsonValue::Object(obj)
        })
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
        self.preview.set(reading_theme);
    }

    /// The colours of `theme`: the app theme's text, background and (on dark paper) primary colour, the reader's own,
    /// or the built-in ones.
    pub(crate) fn palette(self, reading_theme: ReadingTheme) -> Palette {
        match reading_theme {
            ReadingTheme::App => {
                let paper = themes::rgb(theme().background);
                Palette {
                    ink: themes::rgb(theme().foreground),
                    paper,
                    link: is_dark(paper).then(|| themes::rgb(theme().primary)),
                }
            }
            ReadingTheme::Custom => self.custom_palette(),
            built_in => built_in
                .palette()
                .expect("every other theme has colours of its own"),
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
        rules.push_str("body, p, li, blockquote, td, th { text-align: justify; }\n");
    } else {
        if paragraphs {
            rules.push_str("p, li, blockquote { text-align: justify; }\n");
        }
        if tables {
            rules.push_str("td, th { text-align: justify; }\n");
        }
    }
    if hyphenate {
        rules.push_str("body, p, li, blockquote, td, th { hyphens: auto; }\n");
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
        assert!(doc.contains("body, p, li, blockquote, td, th") && doc.contains("justify"));
        let para = build_markdown_justify_css(false, true, false).expect("para css");
        assert!(para.contains("p, li, blockquote") && !para.contains("td, th"));
        let tbl = build_markdown_justify_css(false, false, true).expect("table css");
        assert!(tbl.contains("td, th") && !para.contains("td, th"));
        let both = build_markdown_justify_css(false, true, true).expect("both css");
        assert!(both.contains("p, li, blockquote") && both.contains("td, th"));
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
}
