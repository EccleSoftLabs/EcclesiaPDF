//! Anchored full-URL hover popup (Options 1, 4, and 5) and per-part URL color customization.
//!
//! Renders a floating hover card anchored directly beside a hovered external hyperlink on the PDF
//! page canvas, showing the full non-truncated URL with 3-state semantic safety coding:
//! - `https://` in emerald green with a padlock icon (safe)
//! - `http://`, `javascript:`, `data:`, and `vbscript:` in warning red with a warning triangle
//! - `mailto:`, `file:`, `ftp:`, and other/schemeless URIs in neutral slate with a link icon
//! - Distinct per-style color palettes (Oceanic Sky for Clean Pill, Teal & Amber for Micro
//!   Ribbon, Arc Indigo & Violet for Tokenized Pill)
//! - Full user-customizable colors for every URL part (`https`, `http`, domain/host, path, query)
//!   inside Settings -> Print & links, adapting cleanly to both Day and Night modes.

use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine as _;
use nsh_base::{button, input, theme};
use nsh_core::element::AdaptiveColor;
use nsh_core::prelude::*;

use crate::links::{HoverAnchor, LinkState};
use crate::settings::{Live, Settings};
use crate::settings_window::{segment_of, segmented};

/// `settings.toml` key for the anchored URL hover popup design.
pub(crate) const URL_HOVER_STYLE: &str = "url_hover_popup_style";

/// `settings.toml` key for custom `#RRGGBB` color of `https://` protocol text.
pub(crate) const URL_HOVER_COLOR_HTTPS: &str = "url_hover_color_https";

/// `settings.toml` key for custom `#RRGGBB` color of `http://` warning protocol text.
pub(crate) const URL_HOVER_COLOR_HTTP: &str = "url_hover_color_http";

/// `settings.toml` key for custom `#RRGGBB` color of the URL domain/host segment.
pub(crate) const URL_HOVER_COLOR_HOST: &str = "url_hover_color_host";

/// `settings.toml` key for custom `#RRGGBB` color of the URL path segment.
pub(crate) const URL_HOVER_COLOR_PATH: &str = "url_hover_color_path";

/// `settings.toml` key for custom `#RRGGBB` color of URL query parameters (`?key=value`).
pub(crate) const URL_HOVER_COLOR_QUERY: &str = "url_hover_color_query";

/// Floating popup minimum width in logical DIPs on narrow canvas viewports.
const POPUP_MIN_WIDTH: f32 = 220.0;
/// Floating popup max width in logical DIPs.
const POPUP_MAX_WIDTH: f32 = 430.0;
/// Horizontal margin inside the canvas viewport in logical DIPs.
const VIEWPORT_MARGIN: f32 = 10.0;
/// Vertical gap between the hovered hyperlink rect and the floating popup in logical DIPs.
const ANCHOR_GAP: f32 = 8.0;

/// Crisp Phosphor overlapping-docs Copy SVG (matches the floating selection popup icon).
const ICON_COPY_SVG: &[u8] = include_bytes!("../assets/icons/popup-copy.svg");

/// Crisp white-on-transparent Checkmark SVG shown briefly after copying a URL.
const ICON_CHECK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>"##;

/// Crisp white-on-transparent Lock SVG for secure `https://` links.
const ICON_LOCK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>"##;

/// Crisp white-on-transparent Warning Triangle SVG for unencrypted or script-bearing links.
const ICON_WARN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M10.29 3.86L1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><line x1="12" y1="9" x2="12" y2="13"/><line x1="12" y1="17" x2="12.01" y2="17"/></svg>"##;

/// Crisp white-on-transparent Open-External diagonal-arrow SVG.
const ICON_OPEN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M14 5h5v5"/><path d="M10 14L19 5"/><path d="M19 13v5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h5"/></svg>"##;

/// Crisp white-on-transparent Link Chain SVG for neutral non-HTTP/HTTPS links.
const ICON_CHAIN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>"##;

fn svg_uri(bytes: &[u8]) -> String {
    format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn copy_icon_uri() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_uri(ICON_COPY_SVG)).clone()
}

fn check_icon_uri() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_uri(ICON_CHECK_SVG)).clone()
}

fn lock_icon_uri() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_uri(ICON_LOCK_SVG)).clone()
}

fn warn_icon_uri() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_uri(ICON_WARN_SVG)).clone()
}

fn open_icon_uri() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_uri(ICON_OPEN_SVG)).clone()
}

fn chain_icon_uri() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_uri(ICON_CHAIN_SVG)).clone()
}

fn adaptive(light: u32, dark: u32) -> AdaptiveColor {
    AdaptiveColor::new(rgb(light), rgb(dark))
}

/// Selectable visual designs for the anchored URL hover popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UrlHoverStyle {
    /// Option 1 (Default): Clean frosted pill with Oceanic Sky palette and flush line-2 wrap
    /// beneath both the left lock icon and right Copy/Open icons.
    #[default]
    CleanPill,
    /// Option 4: Ultra-compact accent ribbon with Teal & Amber palette and inline Copy/Open chips.
    MicroRibbon,
    /// Option 5: Arc-style tokenized card with top host badge and Indigo & Violet anatomy.
    TokenizedPill,
    /// Disables the anchored hover popup (falls back to title-bar hint).
    Off,
}

impl UrlHoverStyle {
    /// Parses a persisted `settings.toml` token, defaulting to [`Self::CleanPill`].
    #[must_use]
    pub(crate) fn from_setting(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("micro_ribbon") => Self::MicroRibbon,
            Some("tokenized_pill") => Self::TokenizedPill,
            Some("off") => Self::Off,
            _ => Self::CleanPill,
        }
    }

    /// Stable `settings.toml` token (`None` for the default `CleanPill`).
    #[must_use]
    pub(crate) const fn to_setting(self) -> Option<&'static str> {
        match self {
            Self::CleanPill => None,
            Self::MicroRibbon => Some("micro_ribbon"),
            Self::TokenizedPill => Some("tokenized_pill"),
            Self::Off => Some("off"),
        }
    }
}

/// Which semantic part of a URL can be custom-colored by the user in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UrlColorPart {
    Https,
    Http,
    Host,
    Path,
    Query,
}

impl UrlColorPart {
    /// All 5 customizable URL parts in display order.
    pub(crate) const ALL: [Self; 5] =
        [Self::Https, Self::Http, Self::Host, Self::Path, Self::Query];

    /// `settings.toml` key storing an optional `#RRGGBB` override for this part.
    #[must_use]
    pub(crate) const fn setting_key(self) -> &'static str {
        match self {
            Self::Https => URL_HOVER_COLOR_HTTPS,
            Self::Http => URL_HOVER_COLOR_HTTP,
            Self::Host => URL_HOVER_COLOR_HOST,
            Self::Path => URL_HOVER_COLOR_PATH,
            Self::Query => URL_HOVER_COLOR_QUERY,
        }
    }

    /// Localization key for this part's Settings label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Https => "settings.url_color_https",
            Self::Http => "settings.url_color_http",
            Self::Host => "settings.url_color_host",
            Self::Path => "settings.url_color_path",
            Self::Query => "settings.url_color_query",
        }
    }

    /// Curated swatch presets offered in Settings for this part.
    #[must_use]
    pub(crate) const fn presets(self) -> &'static [u32] {
        match self {
            Self::Https => &[0x059669, 0x16A34A, 0x0D9488, 0x15803D, 0x0284C7, 0x10B981],
            Self::Http => &[0xDC2626, 0xE11D48, 0xEA580C, 0xD97706, 0xB91C1C, 0xF43F5E],
            Self::Host => &[0x0369A1, 0x0F766E, 0x3730A3, 0x2563EB, 0x7C3AED, 0x0F172A],
            Self::Path => &[0x1E293B, 0x334155, 0x475569, 0x0F766E, 0x1D4ED8, 0x6B21A8],
            Self::Query => &[0x0284C7, 0xB45309, 0x7E22CE, 0x059669, 0xBE123C, 0x4F46E5],
        }
    }
}

/// Parses a `#RRGGBB` or `RRGGBB` hex string into a 24-bit RGB integer.
#[must_use]
pub(crate) fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let cleaned = raw.trim().trim_start_matches('#');
    if cleaned.len() != 6 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(cleaned, 16).ok()
}

/// Formats a 24-bit RGB integer as uppercase `#RRGGBB`.
#[must_use]
pub(crate) fn format_hex_rgb(rgb24: u32) -> String {
    format!("#{:06X}", rgb24 & 0xFFFFFF)
}

/// Derives high-contrast Day and Night colors from a custom `#RRGGBB` input so pale custom colors
/// stay legible on white Day Mode cards and dark custom colors stay legible in Night Mode.
#[must_use]
fn adaptive_from_custom(rgb24: u32) -> AdaptiveColor {
    let mut light = Hsla::from(rgb(rgb24));
    if light.l > 0.42 {
        light.l = 0.42;
    }
    let mut dark = Hsla::from(rgb(rgb24));
    dark.l = if dark.l < 0.66 {
        (dark.l + 0.30).clamp(0.66, 0.86)
    } else {
        dark.l.clamp(0.66, 0.86)
    };
    AdaptiveColor::new(light, dark)
}

/// Resolved Day/Night colors for every semantic segment of a hovered URL.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ResolvedUrlColors {
    pub(crate) https: AdaptiveColor,
    pub(crate) http: AdaptiveColor,
    pub(crate) host: AdaptiveColor,
    pub(crate) path: AdaptiveColor,
    pub(crate) query_fg: AdaptiveColor,
    pub(crate) query_bg: AdaptiveColor,
}

impl ResolvedUrlColors {
    /// Resolves effective Day/Night colors for `style`, honoring any user overrides in `settings`.
    #[must_use]
    pub(crate) fn from_settings(settings: &Settings, style: UrlHoverStyle) -> Self {
        let https = settings
            .text(URL_HOVER_COLOR_HTTPS)
            .and_then(parse_hex_rgb)
            .map_or_else(|| adaptive(0x059669, 0x34D399), adaptive_from_custom);
        let http = settings
            .text(URL_HOVER_COLOR_HTTP)
            .and_then(parse_hex_rgb)
            .map_or_else(|| adaptive(0xDC2626, 0xF87171), adaptive_from_custom);

        let default_host = match style {
            UrlHoverStyle::CleanPill | UrlHoverStyle::Off => adaptive(0x0369A1, 0x38BDF8),
            UrlHoverStyle::MicroRibbon => adaptive(0x0F766E, 0x2DD4BF),
            UrlHoverStyle::TokenizedPill => adaptive(0x3730A3, 0xA5B4FC),
        };
        let host = settings
            .text(URL_HOVER_COLOR_HOST)
            .and_then(parse_hex_rgb)
            .map_or(default_host, adaptive_from_custom);

        let path = settings
            .text(URL_HOVER_COLOR_PATH)
            .and_then(parse_hex_rgb)
            .map_or_else(|| adaptive(0x1E293B, 0xE2E8F0), adaptive_from_custom);

        let (query_fg, query_bg) =
            match settings.text(URL_HOVER_COLOR_QUERY).and_then(parse_hex_rgb) {
                Some(custom) => {
                    let fg = adaptive_from_custom(custom);
                    let bg = AdaptiveColor::new(fg.light.alpha(0.14), fg.dark.alpha(0.24));
                    (fg, bg)
                }
                None => match style {
                    UrlHoverStyle::CleanPill | UrlHoverStyle::Off => (
                        adaptive(0x0284C7, 0x7DD3FC),
                        AdaptiveColor::new(
                            Hsla::from(rgb(0xE0F2FE)),
                            Hsla::from(rgb(0x38BDF8)).alpha(0.18),
                        ),
                    ),
                    UrlHoverStyle::MicroRibbon => (
                        adaptive(0xB45309, 0xFCD34D),
                        AdaptiveColor::new(
                            Hsla::from(rgb(0xFEF3C7)),
                            Hsla::from(rgb(0xF59E0B)).alpha(0.22),
                        ),
                    ),
                    UrlHoverStyle::TokenizedPill => (
                        adaptive(0x7E22CE, 0xC4B5FD),
                        AdaptiveColor::new(
                            Hsla::from(rgb(0xF3E8FF)),
                            Hsla::from(rgb(0x8B5CF6)).alpha(0.24),
                        ),
                    ),
                },
            };

        Self {
            https,
            http,
            host,
            path,
            query_fg,
            query_bg,
        }
    }
}

/// Three-state security classification of a parsed URL scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemeSafety {
    /// Encrypted `https://` link (green padlock and emerald accents).
    Https,
    /// Unencrypted or script-bearing scheme (`http`, `javascript`, `data`, `vbscript`).
    Warning,
    /// Non-HTTP/HTTPS or schemeless URI (`mailto`, `file`, `ftp`, relative paths, etc.).
    Neutral,
}

/// Semantic breakdown of a URL into individually colorable parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub(crate) scheme: String,
    pub(crate) sep: String,
    pub(crate) host: String,
    pub(crate) path: String,
    pub(crate) query: String,
}

impl ParsedUrl {
    /// Splits `raw` into `(scheme, sep, host, path, query)` without losing any character.
    #[must_use]
    pub(crate) fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        let Some((scheme_part, after_colon)) = trimmed.split_once(':') else {
            return Self {
                scheme: String::new(),
                sep: String::new(),
                host: String::new(),
                path: trimmed.to_owned(),
                query: String::new(),
            };
        };
        let valid_scheme = !scheme_part.is_empty()
            && scheme_part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        if !valid_scheme {
            return Self {
                scheme: String::new(),
                sep: String::new(),
                host: String::new(),
                path: trimmed.to_owned(),
                query: String::new(),
            };
        }

        if let Some(after_slashes) = after_colon.strip_prefix("//") {
            let (before_q, query) = split_query_or_hash(after_slashes);
            let (host, path) = match before_q.find('/') {
                Some(idx) => (&before_q[..idx], &before_q[idx..]),
                None => (before_q, ""),
            };
            Self {
                scheme: scheme_part.to_owned(),
                sep: "://".to_owned(),
                host: host.to_owned(),
                path: path.to_owned(),
                query: query.to_owned(),
            }
        } else {
            let (before_q, query) = split_query_or_hash(after_colon);
            Self {
                scheme: scheme_part.to_owned(),
                sep: ":".to_owned(),
                host: String::new(),
                path: before_q.to_owned(),
                query: query.to_owned(),
            }
        }
    }

    /// Classifies this URL's scheme into [`SchemeSafety::Https`], [`SchemeSafety::Warning`],
    /// or [`SchemeSafety::Neutral`].
    #[must_use]
    pub(crate) fn scheme_safety(&self) -> SchemeSafety {
        if self.scheme.eq_ignore_ascii_case("https") {
            SchemeSafety::Https
        } else if self.scheme.eq_ignore_ascii_case("http")
            || self.scheme.eq_ignore_ascii_case("javascript")
            || self.scheme.eq_ignore_ascii_case("data")
            || self.scheme.eq_ignore_ascii_case("vbscript")
        {
            SchemeSafety::Warning
        } else {
            SchemeSafety::Neutral
        }
    }
}

fn split_query_or_hash(s: &str) -> (&str, &str) {
    match s.find(['?', '#']) {
        Some(idx) => (&s[..idx], &s[idx..]),
        None => (s, ""),
    }
}

/// One styled run inside a color-coded URL line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UrlRun {
    text: String,
    color: AdaptiveColor,
    bg: Option<AdaptiveColor>,
    bold: bool,
}

fn build_url_runs(parsed: &ParsedUrl, colors: ResolvedUrlColors) -> Vec<UrlRun> {
    let mut runs = Vec::new();
    if !parsed.scheme.is_empty() || !parsed.sep.is_empty() {
        let scheme_color = match parsed.scheme_safety() {
            SchemeSafety::Https => colors.https,
            SchemeSafety::Warning => colors.http,
            SchemeSafety::Neutral => colors.host,
        };
        runs.push(UrlRun {
            text: format!("{}{}", parsed.scheme, parsed.sep),
            color: scheme_color,
            bg: None,
            bold: true,
        });
    }
    if !parsed.host.is_empty() {
        runs.push(UrlRun {
            text: parsed.host.clone(),
            color: colors.host,
            bg: None,
            bold: true,
        });
    }
    if !parsed.path.is_empty() {
        runs.push(UrlRun {
            text: parsed.path.clone(),
            color: colors.path,
            bg: None,
            bold: false,
        });
    }
    if !parsed.query.is_empty() {
        runs.push(UrlRun {
            text: parsed.query.clone(),
            color: colors.query_fg,
            bg: Some(colors.query_bg),
            bold: false,
        });
    }
    runs
}

/// Splits `runs` at `max_chars` characters so Line 1 fits cleanly between the left & right icons
/// in Option 1 (`CleanPill`), and Line 2+ flows full-width underneath both icons!
fn split_runs_at_char_budget(runs: &[UrlRun], max_chars: usize) -> (Vec<UrlRun>, Vec<UrlRun>) {
    let mut head = Vec::new();
    let mut tail = Vec::new();
    let mut remaining = max_chars;

    for run in runs {
        let len = run.text.chars().count();
        if remaining == 0 {
            tail.push(run.clone());
        } else if len <= remaining {
            head.push(run.clone());
            remaining -= len;
        } else {
            let split_byte = run
                .text
                .char_indices()
                .nth(remaining)
                .map_or(run.text.len(), |(b, _)| b);
            let (first, rest) = run.text.split_at(split_byte);
            if !first.is_empty() {
                head.push(UrlRun {
                    text: first.to_owned(),
                    ..run.clone()
                });
            }
            if !rest.is_empty() {
                tail.push(UrlRun {
                    text: rest.to_owned(),
                    ..run.clone()
                });
            }
            remaining = 0;
        }
    }
    (head, tail)
}

/// Breaks long runs into wrap-friendly chunks (<= `chunk_chars` chars, preferring `/`, `&`, `?`,
/// `-`, `_` boundaries) so NSH flexbox wraps full URLs cleanly with zero horizontal clipping.
fn chunk_runs_for_wrap(runs: &[UrlRun], chunk_chars: usize) -> Vec<UrlRun> {
    let chunk_chars = chunk_chars.max(1);
    let mut out = Vec::new();
    for run in runs {
        let mut slice = run.text.as_str();
        while !slice.is_empty() {
            if slice.chars().count() <= chunk_chars {
                out.push(UrlRun {
                    text: slice.to_owned(),
                    ..run.clone()
                });
                break;
            }
            let hard_byte = slice
                .char_indices()
                .nth(chunk_chars)
                .map_or(slice.len(), |(b, _)| b);
            let candidate = &slice[..hard_byte];
            let split_byte = candidate
                .rfind(['/', '&', '?', '=', '-', '_', '.'])
                .filter(|&pos| pos > 2)
                .map_or(hard_byte, |pos| pos + 1);
            let (part, rest) = slice.split_at(split_byte);
            out.push(UrlRun {
                text: part.to_owned(),
                ..run.clone()
            });
            slice = rest;
        }
    }
    out
}

fn render_runs_flow(runs: Vec<UrlRun>, size_px: f32) -> View {
    runs.into_iter().fold(
        view().flex_row().flex_wrap().items_center().gap_y(px(2.0)),
        |row, run| {
            let label = text(run.text)
                .text_size(px(size_px))
                .line_height(px(size_px * 1.48))
                .font_weight(if run.bold {
                    FontWeight::BOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(run.color);
            if let Some(bg) = run.bg {
                row.child(
                    view()
                        .px(px(3.0))
                        .py(px(0.5))
                        .rounded(px(3.5))
                        .bg(bg)
                        .child(label),
                )
            } else {
                row.child(label)
            }
        },
    )
}

fn render_runs_single_line(runs: Vec<UrlRun>, size_px: f32) -> View {
    runs.into_iter().fold(
        view().flex_row().items_center().min_w(px(0.0)),
        |row, run| {
            let label = text(run.text)
                .text_size(px(size_px))
                .line_height(px(size_px * 1.48))
                .font_weight(if run.bold {
                    FontWeight::BOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(run.color);
            if let Some(bg) = run.bg {
                row.child(
                    view()
                        .px(px(3.0))
                        .py(px(0.5))
                        .rounded(px(3.5))
                        .bg(bg)
                        .child(label),
                )
            } else {
                row.child(label)
            }
        },
    )
}

fn tinted_svg(uri: String, size_px: f32, tint: AdaptiveColor) -> AnyElement {
    image(uri)
        .w(px(size_px))
        .h(px(size_px))
        .object_fit(ResizeMode::Contain)
        .tint_color(tint)
        .into_element()
}

/// Sizing mode for a rendered URL hover popup card.
#[derive(Debug, Clone, Copy)]
enum CardWidth {
    /// Fixed width clamped to the active canvas viewport.
    Fixed(f32),
    /// Responsive width (`max_w` + `w_full`) for inline Settings previews.
    Responsive(f32),
}

impl CardWidth {
    const fn budget_px(self) -> f32 {
        match self {
            Self::Fixed(width) | Self::Responsive(width) => width,
        }
    }

    fn apply(self, card: View) -> View {
        match self {
            Self::Fixed(width) => card.w(px(width)),
            Self::Responsive(max_width) => card.max_w(px(max_width)).w_full(),
        }
    }
}

/// Computes the responsive floating card width for a canvas viewport of `view_w` logical DIPs.
#[must_use]
pub(crate) fn compute_card_width(view_w: f32) -> f32 {
    (view_w - 2.0 * VIEWPORT_MARGIN).clamp(POPUP_MIN_WIDTH, POPUP_MAX_WIDTH)
}

/// Renders one concrete URL hover popup card for `style`, `parsed`, `colors`, and `card_width`.
/// Used both in the live canvas overlay and inside Settings -> Print & links as a live preview.
fn render_popup_card(
    style: UrlHoverStyle,
    parsed: &ParsedUrl,
    colors: ResolvedUrlColors,
    card_width: CardWidth,
    copied: bool,
    on_copy: impl Fn() + 'static,
    on_open: impl Fn() + 'static,
) -> View {
    let safety = parsed.scheme_safety();
    let runs = build_url_runs(parsed, colors);
    let budget_px = card_width.budget_px();
    let badge_tint = match safety {
        SchemeSafety::Https => colors.https,
        SchemeSafety::Warning => colors.http,
        SchemeSafety::Neutral => adaptive(0x475569, 0x94A3B8),
    };
    let badge_bg = match safety {
        SchemeSafety::Https => AdaptiveColor::new(
            Hsla::from(rgb(0xECFDF5)),
            Hsla::from(rgb(0x10B981)).alpha(0.18),
        ),
        SchemeSafety::Warning => AdaptiveColor::new(
            Hsla::from(rgb(0xFEE2E2)),
            Hsla::from(rgb(0xEF4444)).alpha(0.22),
        ),
        SchemeSafety::Neutral => AdaptiveColor::new(
            Hsla::from(rgb(0xF1F5F9)),
            Hsla::from(rgb(0x94A3B8)).alpha(0.18),
        ),
    };
    let status_icon_uri = match safety {
        SchemeSafety::Https => lock_icon_uri(),
        SchemeSafety::Warning => warn_icon_uri(),
        SchemeSafety::Neutral => chain_icon_uri(),
    };
    let copy_a11y = String::from(if copied { "Copied link" } else { "Copy link" });
    let open_a11y = String::from("Open link");

    match style {
        UrlHoverStyle::CleanPill | UrlHoverStyle::Off => {
            // Option 1: Line 1 sits neatly between the left status icon and fixed-width right
            // Copy/Open buttons; starting directly on Line 2, the remaining URL spans 100% of
            // the card width underneath both icons.
            let line1_budget = ((budget_px - 98.0).max(60.0) / 8.2).floor().max(8.0) as usize;
            let rest_chunk_chars = ((budget_px - 24.0).max(120.0) / 7.5).floor().max(16.0) as usize;
            let (line1, rest) = split_runs_at_char_budget(&runs, line1_budget);
            let rest_chunks = chunk_runs_for_wrap(&rest, rest_chunk_chars);
            let border_col = match safety {
                SchemeSafety::Warning => adaptive(0xFCA5A5, 0x991B1B),
                SchemeSafety::Https | SchemeSafety::Neutral => adaptive(0xCBD5E1, 0x384660),
            };
            let btn_bg = adaptive(0xF8FAFC, 0x273247);
            let btn_border = adaptive(0xD8E0EA, 0x384660);
            let btn_tint = adaptive(0x334155, 0xCBD5E1);
            let copy_btn_bg = if copied {
                AdaptiveColor::new(
                    Hsla::from(rgb(0xECFDF5)),
                    Hsla::from(rgb(0x10B981)).alpha(0.20),
                )
            } else {
                btn_bg
            };
            let copy_btn_border = if copied { colors.https } else { btn_border };

            let top_row = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .gap(px(6.0))
                        .child(
                            view()
                                .w(px(19.0))
                                .h(px(19.0))
                                .flex_shrink(0.0)
                                .rounded(px(5.0))
                                .items_center()
                                .justify_center()
                                .bg(badge_bg)
                                .child(tinted_svg(status_icon_uri, 12.0, badge_tint)),
                        )
                        .child(render_runs_single_line(line1, 12.0)),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_shrink(0.0)
                        .gap(px(4.0))
                        .child(
                            button()
                                .accessibility_label(copy_a11y)
                                .on_press(on_copy)
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(copy_btn_border)
                                .bg(copy_btn_bg)
                                .items_center()
                                .justify_center()
                                .child(if copied {
                                    tinted_svg(check_icon_uri(), 12.0, colors.https)
                                } else {
                                    tinted_svg(copy_icon_uri(), 12.5, btn_tint)
                                }),
                        )
                        .child(
                            button()
                                .accessibility_label(open_a11y)
                                .on_press(on_open)
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(btn_border)
                                .bg(btn_bg)
                                .items_center()
                                .justify_center()
                                .child(tinted_svg(open_icon_uri(), 11.5, btn_tint)),
                        ),
                );

            let mut card = card_width
                .apply(view())
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(border_col)
                .bg(adaptive(0xFFFFFF, 0x1E2636))
                .gap(px(2.0))
                .child(top_row);
            if !rest_chunks.is_empty() {
                card = card.child(render_runs_flow(rest_chunks, 12.0));
            }
            card
        }

        UrlHoverStyle::MicroRibbon => {
            // Option 4: Ultra-compact accent ribbon with left safety stripe, inline lock / alert /
            // link glyph, full edge-to-edge URL, and compact Copy / Open chips.
            let accent = match safety {
                SchemeSafety::Https => colors.https,
                SchemeSafety::Warning => colors.http,
                SchemeSafety::Neutral => adaptive(0x64748B, 0x94A3B8),
            };
            let border_col = match safety {
                SchemeSafety::Warning => adaptive(0xFECACA, 0x7F1D1D),
                SchemeSafety::Https | SchemeSafety::Neutral => adaptive(0xCBD5E1, 0x334155),
            };
            let bg = match safety {
                SchemeSafety::Warning => adaptive(0xFFFAFA, 0x23191E),
                SchemeSafety::Https | SchemeSafety::Neutral => adaptive(0xFAFAF8, 0x1A222B),
            };
            let open_bg = match safety {
                SchemeSafety::Https => adaptive(0x0F766E, 0x14B8A6),
                SchemeSafety::Warning => adaptive(0xDC2626, 0xEF4444),
                SchemeSafety::Neutral => adaptive(0x475569, 0x64748B),
            };
            let open_fg = match safety {
                SchemeSafety::Https => adaptive(0xFFFFFF, 0x042F2E),
                SchemeSafety::Warning | SchemeSafety::Neutral => adaptive(0xFFFFFF, 0xFFFFFF),
            };
            let ribbon_chunk_chars =
                ((budget_px - 44.0).max(100.0) / 7.5).floor().max(14.0) as usize;
            let chunks = chunk_runs_for_wrap(&runs, ribbon_chunk_chars);
            let mut flow = render_runs_flow(chunks, 11.8);
            flow = flow.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .pl(px(6.0))
                    .child(
                        button()
                            .accessibility_label(copy_a11y)
                            .on_press(on_copy)
                            .px(px(7.0))
                            .py(px(1.5))
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(adaptive(0xCBD5E1, 0x3B4A66))
                            .bg(adaptive(0xFFFFFF, 0x253045))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(tinted_svg(
                                        if copied {
                                            check_icon_uri()
                                        } else {
                                            copy_icon_uri()
                                        },
                                        11.0,
                                        if copied {
                                            colors.https
                                        } else {
                                            adaptive(0x1E293B, 0xE2E8F0)
                                        },
                                    ))
                                    .child(
                                        text(if copied { "Copied" } else { "Copy" })
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(if copied {
                                                colors.https
                                            } else {
                                                adaptive(0x1E293B, 0xE2E8F0)
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        button()
                            .accessibility_label(open_a11y)
                            .on_press(on_open)
                            .px(px(7.0))
                            .py(px(1.5))
                            .rounded(px(5.0))
                            .bg(open_bg)
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        text("Open")
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(open_fg),
                                    )
                                    .child(tinted_svg(open_icon_uri(), 10.5, open_fg)),
                            ),
                    ),
            );

            card_width
                .apply(view())
                .flex_row()
                .rounded(px(8.0))
                .border_1()
                .border_color(border_col)
                .bg(bg)
                .overflow_hidden()
                .child(view().w(px(3.5)).flex_shrink(0.0).bg(accent))
                .child(
                    view()
                        .flex_1()
                        .px(px(9.0))
                        .py(px(7.0))
                        .flex_row()
                        .items_start()
                        .gap(px(6.0))
                        .child(view().pt(px(2.5)).flex_shrink(0.0).child(tinted_svg(
                            status_icon_uri,
                            12.5,
                            accent,
                        )))
                        .child(view().flex_1().min_w(px(0.0)).child(flow)),
                )
        }

        UrlHoverStyle::TokenizedPill => {
            // Option 5: Top host badge with 3-state safety icon (lock, warning triangle, or link
            // chain) + Copy/Open pills above the full color-coded URL anatomy.
            let border_col = match safety {
                SchemeSafety::Warning => adaptive(0xFCA5A5, 0x991B1B),
                SchemeSafety::Https => adaptive(0xC7D2FE, 0x4C5686),
                SchemeSafety::Neutral => adaptive(0xCBD5E1, 0x475569),
            };
            let host_pill_bg = match safety {
                SchemeSafety::Warning => AdaptiveColor::new(
                    Hsla::from(rgb(0xFEF2F2)),
                    Hsla::from(rgb(0xEF4444)).alpha(0.20),
                ),
                SchemeSafety::Https => AdaptiveColor::new(
                    Hsla::from(rgb(0xEEF2FF)),
                    Hsla::from(rgb(0x6366F1)).alpha(0.22),
                ),
                SchemeSafety::Neutral => AdaptiveColor::new(
                    Hsla::from(rgb(0xF1F5F9)),
                    Hsla::from(rgb(0x94A3B8)).alpha(0.18),
                ),
            };
            let host_pill_fg = match safety {
                SchemeSafety::Warning => adaptive(0x991B1B, 0xFECACA),
                SchemeSafety::Https => colors.host,
                SchemeSafety::Neutral => adaptive(0x334155, 0xCBD5E1),
            };
            let host_label = if parsed.host.is_empty() {
                if parsed.scheme.is_empty() {
                    "External link".to_owned()
                } else {
                    parsed.scheme.clone()
                }
            } else {
                parsed.host.clone()
            };
            let tokenized_chunk_chars =
                ((budget_px - 24.0).max(120.0) / 7.5).floor().max(16.0) as usize;
            let chunks = chunk_runs_for_wrap(&runs, tokenized_chunk_chars);

            card_width
                .apply(view())
                .px(px(11.0))
                .py(px(9.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(border_col)
                .bg(adaptive(0xFFFFFF, 0x1F263A))
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .min_w(px(0.0))
                                .gap(px(5.0))
                                .px(px(9.0))
                                .py(px(2.5))
                                .rounded(px(99.0))
                                .border_1()
                                .border_color(border_col)
                                .bg(host_pill_bg)
                                .child(tinted_svg(status_icon_uri, 11.5, badge_tint))
                                .child(
                                    text(host_label)
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(host_pill_fg),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .flex_shrink(0.0)
                                .gap(px(5.0))
                                .child(
                                    button()
                                        .accessibility_label(copy_a11y)
                                        .on_press(on_copy)
                                        .px(px(9.0))
                                        .py(px(2.5))
                                        .rounded(px(99.0))
                                        .border_1()
                                        .border_color(adaptive(0xC7D2FE, 0x4C5686))
                                        .bg(adaptive(0xFFFFFF, 0x262F47))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(4.0))
                                                .child(tinted_svg(
                                                    if copied {
                                                        check_icon_uri()
                                                    } else {
                                                        copy_icon_uri()
                                                    },
                                                    11.0,
                                                    if copied {
                                                        colors.https
                                                    } else {
                                                        adaptive(0x4338CA, 0xE0E7FF)
                                                    },
                                                ))
                                                .child(
                                                    text(if copied { "Copied" } else { "Copy" })
                                                        .text_size(px(10.8))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(if copied {
                                                            colors.https
                                                        } else {
                                                            adaptive(0x4338CA, 0xE0E7FF)
                                                        }),
                                                ),
                                        ),
                                )
                                .child(
                                    button()
                                        .accessibility_label(open_a11y)
                                        .on_press(on_open)
                                        .px(px(9.0))
                                        .py(px(2.5))
                                        .rounded(px(99.0))
                                        .bg(adaptive(0x4338CA, 0x6366F1))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(4.0))
                                                .child(
                                                    text("Open")
                                                        .text_size(px(10.8))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(adaptive(0xFFFFFF, 0xFFFFFF)),
                                                )
                                                .child(tinted_svg(
                                                    open_icon_uri(),
                                                    10.5,
                                                    adaptive(0xFFFFFF, 0xFFFFFF),
                                                )),
                                        ),
                                ),
                        ),
                )
                .child(render_runs_flow(chunks, 11.8))
        }
    }
}

/// Computes `(left, top)` in logical DIPs for anchoring the URL hover popup of width `card_width`
/// and `style` directly beneath `anchor` (flipping above when near the bottom edge of the
/// viewport, and clamping cleanly inside the viewport in both branches).
#[must_use]
pub(crate) fn compute_popup_position(
    anchor: &HoverAnchor,
    uri_len: usize,
    card_width: f32,
    style: UrlHoverStyle,
) -> (f32, f32) {
    let chars_per_line = ((card_width - 24.0).max(120.0) / 6.7).floor().max(18.0) as usize;
    let est_lines = (uri_len / chars_per_line + 1).clamp(1, 16) as f32;
    let frame_height = match style {
        UrlHoverStyle::TokenizedPill => 56.0,
        UrlHoverStyle::MicroRibbon => 34.0,
        UrlHoverStyle::CleanPill | UrlHoverStyle::Off => 32.0,
    };
    let est_height = frame_height + est_lines * 18.5;
    let max_left = (anchor.view_w - card_width - VIEWPORT_MARGIN).max(VIEWPORT_MARGIN);
    let left = anchor.left.clamp(VIEWPORT_MARGIN, max_left);
    let max_top = (anchor.view_h - est_height - VIEWPORT_MARGIN).max(VIEWPORT_MARGIN);
    let below_top = anchor.bottom_y + ANCHOR_GAP;
    let top = if below_top + est_height <= anchor.view_h - VIEWPORT_MARGIN {
        below_top.clamp(VIEWPORT_MARGIN, max_top)
    } else {
        (anchor.top_y - est_height - ANCHOR_GAP).clamp(VIEWPORT_MARGIN, max_top)
    };
    (left, top)
}

/// Floating URL hover popup overlay mounted directly over each document pane's page canvas.
pub(crate) fn url_hover_popup_overlay(link_state: LinkState, live: Live) -> impl IntoElement {
    let copied_url = signal(Option::<String>::None);

    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(dynamic(move || {
            let style = live.read(|s| UrlHoverStyle::from_setting(s.text(URL_HOVER_STYLE)));
            if style == UrlHoverStyle::Off {
                return view();
            }
            let Some((uri, anchor)) = link_state.hovered_external_anchor() else {
                return view();
            };
            let colors = live.read(|s| ResolvedUrlColors::from_settings(s, style));
            let parsed = ParsedUrl::parse(&uri);
            let card_width = compute_card_width(anchor.view_w);
            let (left, top) =
                compute_popup_position(&anchor, uri.chars().count(), card_width, style);
            let is_copied = copied_url.with(|c| c.as_deref() == Some(uri.as_str()));

            let uri_copy = uri.clone();
            let on_copy = move || {
                let answer = set_clipboard_text(uri_copy.as_str());
                let expected = uri_copy.clone();
                spawn(async move {
                    let outcome = answer.await;
                    if matches!(outcome, ClipboardWrite::Written | ClipboardWrite::Requested) {
                        copied_url.set(Some(expected.clone()));
                        drop(set_timeout(Duration::from_millis(1400), move || {
                            if untracked(|| {
                                copied_url.with(|c| c.as_deref() == Some(expected.as_str()))
                            }) {
                                copied_url.set(None);
                            }
                        }));
                    } else {
                        log::warn!("url hover: failed to copy link to clipboard");
                    }
                });
            };

            let uri_open = uri.clone();
            let on_open = move || {
                link_state.clear_hover();
                link_state.follow_url(&uri_open);
            };

            let card = render_popup_card(
                style,
                &parsed,
                colors,
                CardWidth::Fixed(card_width),
                is_copied,
                on_copy,
                on_open,
            );

            view()
                .absolute()
                .left(px(left))
                .top(px(top))
                .on_mouse_enter(move |_: &MouseEvent| link_state.set_popup_hovered(true))
                .on_mouse_leave(move |_: &MouseEvent| link_state.set_popup_hovered(false))
                .child(card)
        }))
}

/// Builds the Settings -> Print & links card for choosing the URL Hover Popup style and custom
/// color for every color-coded part of a URL (`https`, `http`, host, path, query).
pub(crate) fn url_hover_settings_section(live: Live) -> View {
    let style_now = move || live.read(|s| UrlHoverStyle::from_setting(s.text(URL_HOVER_STYLE)));
    let set_style = move |next: UrlHoverStyle| {
        live.change(|s| s.set_text(URL_HOVER_STYLE, next.to_setting()));
    };

    let style_picker = segmented()
        .child(segment_of(
            move || t!("settings.url_hover_style.clean_pill"),
            move || style_now() == UrlHoverStyle::CleanPill,
            move || set_style(UrlHoverStyle::CleanPill),
        ))
        .child(segment_of(
            move || t!("settings.url_hover_style.micro_ribbon"),
            move || style_now() == UrlHoverStyle::MicroRibbon,
            move || set_style(UrlHoverStyle::MicroRibbon),
        ))
        .child(segment_of(
            move || t!("settings.url_hover_style.tokenized_pill"),
            move || style_now() == UrlHoverStyle::TokenizedPill,
            move || set_style(UrlHoverStyle::TokenizedPill),
        ))
        .child(segment_of(
            move || t!("settings.url_hover_style.off"),
            move || style_now() == UrlHoverStyle::Off,
            move || set_style(UrlHoverStyle::Off),
        ));

    let drafts: [Signal<Option<String>>; 5] = std::array::from_fn(|_| signal(None));

    let color_rows =
        UrlColorPart::ALL
            .into_iter()
            .enumerate()
            .fold(view().gap_2(), |col, (idx, part)| {
                let key = part.setting_key();
                let draft = drafts[idx];
                let part_label = t!(part.label_key());
                let swatches = part.presets().iter().copied().fold(
                    view().flex_row().items_center().gap(px(6.0)),
                    |row, hex| {
                        let hex_str = format_hex_rgb(hex);
                        let swatch_a11y = format!("{part_label}: {hex_str}");
                        let is_sel =
                            move || live.read(|s| s.text(key).and_then(parse_hex_rgb) == Some(hex));
                        row.child(
                            button()
                                .accessibility_label(swatch_a11y)
                                .on_press(move || {
                                    draft.set(None);
                                    live.change(|s| s.set_text(key, Some(&hex_str)));
                                })
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(99.0))
                                .border_2()
                                .border_color(move || {
                                    if is_sel() {
                                        theme().foreground
                                    } else {
                                        theme().border
                                    }
                                })
                                .bg(Hsla::from(rgb(hex))),
                        )
                    },
                );

                let hex_value = move || {
                    live.read(|s| {
                        s.text(key)
                            .and_then(parse_hex_rgb)
                            .map(format_hex_rgb)
                            .unwrap_or_default()
                    })
                };

                let commit = move || {
                    let Some(raw) = draft.get_untracked() else {
                        return;
                    };
                    draft.set(None);
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        live.change(|s| s.set_text(key, None));
                    } else if let Some(rgb24) = parse_hex_rgb(trimmed) {
                        let norm = format_hex_rgb(rgb24);
                        live.change(|s| s.set_text(key, Some(&norm)));
                    }
                };

                let reset_part = button()
                    .on_press(move || {
                        draft.set(None);
                        live.change(|s| s.set_text(key, None));
                    })
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().background)
                    .child(
                        text(move || t!("settings.url_color_auto"))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().muted_foreground),
                    );

                col.child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .py(px(4.0))
                        .border_b_1()
                        .border_b_color(move || theme().border)
                        .child(
                            text(move || t!(part.label_key()))
                                .w(px(170.0))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(swatches)
                                .child(
                                    input()
                                        .value(move || draft.get().unwrap_or_else(hex_value))
                                        .placeholder("#RRGGBB")
                                        .on_change(move |raw: &str| {
                                            draft.set(Some(raw.to_owned()));
                                            let trimmed = raw.trim();
                                            if trimmed.is_empty() {
                                                live.change(|s| s.set_text(key, None));
                                            } else if let Some(rgb24) = parse_hex_rgb(trimmed) {
                                                let norm = format_hex_rgb(rgb24);
                                                live.change(|s| s.set_text(key, Some(&norm)));
                                            }
                                        })
                                        .on_submit(move |_: &str| commit())
                                        .on_blur(commit)
                                        .label(t!(part.label_key()))
                                        .w(px(88.0))
                                        .h(px(30.0))
                                        .px_2()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(move || theme().input)
                                        .focus(|s| s.border_color(move || theme().ring))
                                        .text_size(px(12.5))
                                        .tabular_nums()
                                        .text_color(move || theme().foreground),
                                )
                                .child(reset_part),
                        ),
                )
            });

    let live_preview = dynamic(move || {
        let style = style_now();
        if style == UrlHoverStyle::Off {
            return view();
        }
        let colors = live.read(|s| ResolvedUrlColors::from_settings(s, style));
        let https_sample = ParsedUrl::parse(
            "https://jobs.micro1.ai/post/mathematics-expert?utm_source=ecclesia&role_id=88421",
        );
        let http_sample =
            ParsedUrl::parse("http://legacy.micro1.ai/apply/math-expert?ref=unencrypted");
        let neutral_sample = ParsedUrl::parse("mailto:hello@ecclesiapdf.org?subject=Feedback");
        view()
            .gap_2()
            .pt_2()
            .child(
                text(move || t!("settings.url_hover_preview"))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(render_popup_card(
                        style,
                        &https_sample,
                        colors,
                        CardWidth::Responsive(POPUP_MAX_WIDTH),
                        false,
                        || {},
                        || {},
                    ))
                    .child(render_popup_card(
                        style,
                        &http_sample,
                        colors,
                        CardWidth::Responsive(POPUP_MAX_WIDTH),
                        false,
                        || {},
                        || {},
                    ))
                    .child(render_popup_card(
                        style,
                        &neutral_sample,
                        colors,
                        CardWidth::Responsive(POPUP_MAX_WIDTH),
                        false,
                        || {},
                        || {},
                    )),
            )
    });

    let reset_all = button()
        .on_press(move || {
            for draft in drafts {
                draft.set(None);
            }
            live.change(|s| {
                for part in UrlColorPart::ALL {
                    s.set_text(part.setting_key(), None);
                }
            });
        })
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(
            text(move || t!("settings.url_color_reset_all"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        );

    view()
        .gap_3()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .gap(px(2.0))
                        .child(
                            text(move || t!("settings.url_hover_style"))
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            text(move || t!("settings.url_hover_style_hint"))
                                .text_size(px(11.5))
                                .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(style_picker),
        )
        .child(
            view()
                .gap_1()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(move || t!("settings.url_hover_colors"))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(reset_all),
                )
                .child(color_rows),
        )
        .child(live_preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_http_and_mailto_urls_losslessly() {
        let https = ParsedUrl::parse(
            "https://jobs.micro1.ai/post/math-expert?utm_source=ecclesia&role_id=88421#top",
        );
        assert_eq!(https.scheme_safety(), SchemeSafety::Https);
        assert_eq!(https.scheme, "https");
        assert_eq!(https.sep, "://");
        assert_eq!(https.host, "jobs.micro1.ai");
        assert_eq!(https.path, "/post/math-expert");
        assert_eq!(https.query, "?utm_source=ecclesia&role_id=88421#top");

        let http = ParsedUrl::parse("http://example.org/docs");
        assert_eq!(http.scheme_safety(), SchemeSafety::Warning);
        assert_eq!(http.host, "example.org");
        assert_eq!(http.path, "/docs");
        assert_eq!(http.query, "");

        let mailto = ParsedUrl::parse("mailto:hello@ecclesiapdf.org?subject=Hi");
        assert_eq!(mailto.scheme_safety(), SchemeSafety::Neutral);
        assert_eq!(mailto.scheme, "mailto");
        assert_eq!(mailto.sep, ":");
        assert_eq!(mailto.path, "hello@ecclesiapdf.org");
        assert_eq!(mailto.query, "?subject=Hi");
    }

    #[test]
    fn scheme_safety_classifies_https_warning_and_neutral_schemes() {
        assert_eq!(
            ParsedUrl::parse("https://ecclesiapdf.org/docs").scheme_safety(),
            SchemeSafety::Https
        );
        assert_eq!(
            ParsedUrl::parse("HTTPS://ECCLESIAPDF.ORG").scheme_safety(),
            SchemeSafety::Https
        );

        for warning_uri in [
            "http://example.org/page",
            "HTTP://example.org",
            "javascript:alert(1)",
            "data:text/html,<h1>Hi</h1>",
            "vbscript:msgbox(1)",
        ] {
            assert_eq!(
                ParsedUrl::parse(warning_uri).scheme_safety(),
                SchemeSafety::Warning,
                "expected Warning for {warning_uri}"
            );
        }

        for neutral_uri in [
            "file:///C:/docs/report.pdf",
            "mailto:reader@ecclesiapdf.org",
            "ftp://files.example.org/archive.zip",
            "relative/path/manual.pdf",
            "",
        ] {
            assert_eq!(
                ParsedUrl::parse(neutral_uri).scheme_safety(),
                SchemeSafety::Neutral,
                "expected Neutral for {neutral_uri}"
            );
        }
    }

    #[test]
    fn adaptive_custom_colors_enforce_day_and_night_contrast() {
        let pale_yellow = adaptive_from_custom(0xFACC15);
        assert!(
            pale_yellow.light.l <= 0.42 + f32::EPSILON,
            "day mode lightness should clamp <= 0.42, got {}",
            pale_yellow.light.l
        );
        assert!(
            (0.66..=0.86).contains(&pale_yellow.dark.l),
            "night mode lightness should be in 0.66..=0.86, got {}",
            pale_yellow.dark.l
        );

        let dark_slate = adaptive_from_custom(0x0F172A);
        assert!(dark_slate.light.l <= 0.42 + f32::EPSILON);
        assert!((0.66..=0.86).contains(&dark_slate.dark.l));

        let mut settings = Settings::default();
        settings.set_text(URL_HOVER_COLOR_QUERY, Some("#0F172A"));
        let resolved = ResolvedUrlColors::from_settings(&settings, UrlHoverStyle::CleanPill);
        assert!(
            resolved.query_bg.dark.l >= 0.66 - f32::EPSILON,
            "night mode query_bg should derive from lightened dark color, got {}",
            resolved.query_bg.dark.l
        );
    }

    #[test]
    fn chunk_runs_handles_zero_chunk_budget_safely() {
        let parsed = ParsedUrl::parse("https://example.org/abc");
        let colors =
            ResolvedUrlColors::from_settings(&Settings::default(), UrlHoverStyle::CleanPill);
        let runs = build_url_runs(&parsed, colors);
        let chunked = chunk_runs_for_wrap(&runs, 0);
        let rebuilt: String = chunked.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(rebuilt, "https://example.org/abc");
    }

    #[test]
    fn compute_popup_position_clamps_narrow_viewports_and_tall_urls() {
        let narrow = HoverAnchor {
            left: 240.0,
            x: 240.0,
            top_y: 260.0,
            bottom_y: 276.0,
            view_w: 300.0,
            view_h: 320.0,
        };
        let width = compute_card_width(narrow.view_w);
        assert_eq!(width, 280.0);

        let (left, top) = compute_popup_position(&narrow, 420, width, UrlHoverStyle::TokenizedPill);
        assert!(left >= VIEWPORT_MARGIN);
        assert!(left + width <= narrow.view_w - VIEWPORT_MARGIN + f32::EPSILON);
        assert!(top >= VIEWPORT_MARGIN);
        assert!(top <= narrow.view_h - VIEWPORT_MARGIN);

        let off_top = HoverAnchor {
            left: 20.0,
            x: 20.0,
            top_y: -30.0,
            bottom_y: -12.0,
            view_w: 800.0,
            view_h: 600.0,
        };
        let (_, clamped_top) = compute_popup_position(
            &off_top,
            40,
            compute_card_width(off_top.view_w),
            UrlHoverStyle::CleanPill,
        );
        assert!(clamped_top >= VIEWPORT_MARGIN);
    }

    #[test]
    fn hex_color_round_trip_and_style_defaults() {
        assert_eq!(UrlHoverStyle::from_setting(None), UrlHoverStyle::CleanPill);
        assert_eq!(
            UrlHoverStyle::from_setting(Some("micro_ribbon")),
            UrlHoverStyle::MicroRibbon
        );
        assert_eq!(
            UrlHoverStyle::from_setting(Some("tokenized_pill")),
            UrlHoverStyle::TokenizedPill
        );
        assert_eq!(UrlHoverStyle::from_setting(Some("off")), UrlHoverStyle::Off);

        assert_eq!(parse_hex_rgb("#059669"), Some(0x059669));
        assert_eq!(parse_hex_rgb("dc2626"), Some(0xDC2626));
        assert_eq!(parse_hex_rgb("#12345"), None);
        assert_eq!(format_hex_rgb(0x0369A1), "#0369A1");
    }

    #[test]
    fn split_runs_preserves_every_character_across_line1_and_remainder() {
        let parsed = ParsedUrl::parse(
            "https://jobs.micro1.ai/post/mathematics-expert-msc-phd-numerical-methods?utm_source=ecclesia&id=88421",
        );
        let colors =
            ResolvedUrlColors::from_settings(&Settings::default(), UrlHoverStyle::CleanPill);
        let runs = build_url_runs(&parsed, colors);
        let (head, tail) = split_runs_at_char_budget(&runs, 40);
        let rebuilt: String = head
            .iter()
            .chain(tail.iter())
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(
            rebuilt,
            "https://jobs.micro1.ai/post/mathematics-expert-msc-phd-numerical-methods?utm_source=ecclesia&id=88421"
        );
        assert_eq!(
            head.iter().map(|r| r.text.chars().count()).sum::<usize>(),
            40
        );
    }

    #[test]
    fn scheme_run_includes_delimiter_with_scheme_styling() {
        let https = ParsedUrl::parse("https://jobs.micro1.ai/post/math?ref=1");
        let http = ParsedUrl::parse("http://legacy.micro1.ai/apply?ref=unencrypted");
        let mailto = ParsedUrl::parse("mailto:hello@ecclesiapdf.org?subject=Hi");
        let file = ParsedUrl::parse("file:///C:/docs/guide.pdf");
        let settings = Settings::default();

        for style in [
            UrlHoverStyle::CleanPill,
            UrlHoverStyle::MicroRibbon,
            UrlHoverStyle::TokenizedPill,
        ] {
            let colors = ResolvedUrlColors::from_settings(&settings, style);

            let https_runs = build_url_runs(&https, colors);
            assert_eq!(
                https_runs.first(),
                Some(&UrlRun {
                    text: "https://".to_owned(),
                    color: colors.https,
                    bg: None,
                    bold: true,
                }),
                "https:// should include :// in the bold green scheme run for {style:?}"
            );
            assert_eq!(
                https_runs.get(1).map(|r| r.text.as_str()),
                Some("jobs.micro1.ai"),
                "host run should follow https:// directly for {style:?}"
            );

            let http_runs = build_url_runs(&http, colors);
            assert_eq!(
                http_runs.first(),
                Some(&UrlRun {
                    text: "http://".to_owned(),
                    color: colors.http,
                    bg: None,
                    bold: true,
                }),
                "http:// should include :// in the bold red warning run for {style:?}"
            );
            assert_eq!(
                http_runs.get(1).map(|r| r.text.as_str()),
                Some("legacy.micro1.ai"),
                "host run should follow http:// directly for {style:?}"
            );

            let mailto_runs = build_url_runs(&mailto, colors);
            assert_eq!(
                mailto_runs.first(),
                Some(&UrlRun {
                    text: "mailto:".to_owned(),
                    color: colors.host,
                    bg: None,
                    bold: true,
                }),
                "mailto: should include : in the scheme run for {style:?}"
            );

            let file_runs = build_url_runs(&file, colors);
            assert_eq!(
                file_runs.first(),
                Some(&UrlRun {
                    text: "file://".to_owned(),
                    color: colors.host,
                    bg: None,
                    bold: true,
                }),
                "file:// should include :// in the scheme run for {style:?}"
            );
        }
    }
}
