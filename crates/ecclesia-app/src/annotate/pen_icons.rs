//! Pure-Rust Atelier Pen SVG generator and bounded data-URI icon cache.
//!
//! Generates crisp vector SVGs at runtime for all 7 [`PenKind`] instruments, the studio eraser,
//! the optical laser pointer, all 6 [`InkEffect`] finishes, the 8 duo-tone `+ Add` menu nibs, and
//! the 22 monochrome shapes, coordinate graphs, and Write ribbon icons.
//!
//! Supports three user-switchable visual styles via [`PenIconStyle`] (`pen_icon_style` in
//! `settings.toml`) and two vertical framings via [`PenIconLength`]:
//! - [`PenIconLength::Compact`]: upper-barrel-cropped silhouettes (`72x78` Atelier / `36x39`
//!   Classic) for the docked Write toolbar so the toolbar row keeps its standard compact height
//!   while keeping every collar, button, and writing tip sharp and unobstructed.
//! - [`PenIconLength::Full`]: full-length luxury silhouettes (`72x116` Atelier / `36x56` Classic),
//!   preserved for the Customize Pen Slot / Settings previews and the upcoming floating writing
//!   toolbar.
//! - [`PenIconStyle::AtelierDarkEdge`] (default, Plate 3): wide 3D Atelier instruments with crisp
//!   `#0F172A` outer contours and collar seam lines.
//! - [`PenIconStyle::AtelierSoftEdge`] (Plate 1): wide 3D Atelier instruments with a soft outer
//!   rim.
//! - [`PenIconStyle::OneNoteClassic`]: classic flat OneNote-style instruments with clean bold
//!   `#18181B` outlines.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};

use base64::Engine as _;
use ecclesia_ink::pens::{InkEffect, PenKind};
use nsh_core::element::AdaptiveColor;
use nsh_core::prelude::*;

use crate::settings::{Live, Settings};

/// `settings.toml` key selecting the visual style of Write-mode pen, eraser, and laser icons.
pub(crate) const PEN_ICON_STYLE_KEY: &str = "pen_icon_style";

/// Maximum cached SVG data URIs kept in memory across arbitrary user color-wheel selections.
const MAX_CACHE_ENTRIES: usize = 512;

/// Data URI prefix for base64-encoded inline SVGs.
const SVG_DATA_URI_PREFIX: &str = "data:image/svg+xml;base64,";

/// Switchable visual styles for drawing instruments on the Write mode toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum PenIconStyle {
    /// Plate 3: wide `72x116` 3D Atelier instruments with crisp `#0F172A` contours and collar seams.
    #[default]
    AtelierDarkEdge,
    /// Plate 1: wide `72x116` 3D Atelier instruments with a soft, subtle outer rim.
    AtelierSoftEdge,
    /// Classic flat OneNote-style `36x56` instruments with clean bold `#18181B` outlines.
    OneNoteClassic,
}

impl PenIconStyle {
    /// All three selectable pen icon styles in Settings display order.
    pub(crate) const ALL: [Self; 3] = [
        Self::AtelierDarkEdge,
        Self::AtelierSoftEdge,
        Self::OneNoteClassic,
    ];

    /// Parses a persisted `pen_icon_style` setting value, defaulting to [`Self::AtelierDarkEdge`].
    #[must_use]
    pub(crate) fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("atelier_soft" | "atelier-soft" | "soft" | "plate1") => Self::AtelierSoftEdge,
            Some("classic" | "onenote" | "flat" | "v1") => Self::OneNoteClassic,
            _ => Self::AtelierDarkEdge,
        }
    }

    /// Reads the configured pen icon style from [`Settings`].
    #[must_use]
    pub(crate) fn from_settings(settings: &Settings) -> Self {
        Self::parse(settings.text(PEN_ICON_STYLE_KEY))
    }

    /// Reads the configured pen icon style reactively from [`Live`] settings.
    #[must_use]
    pub(crate) fn from_live(live: Live) -> Self {
        live.read(Self::from_settings)
    }

    /// Persisted `settings.toml` string value (`None` clears the key back to the default style).
    #[must_use]
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::AtelierDarkEdge => None,
            Self::AtelierSoftEdge => Some("atelier_soft"),
            Self::OneNoteClassic => Some("classic"),
        }
    }

    /// Localization key for the Settings pen icon style selector.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::AtelierDarkEdge => "settings.pen_icon_style.atelier_dark",
            Self::AtelierSoftEdge => "settings.pen_icon_style.atelier_soft",
            Self::OneNoteClassic => "settings.pen_icon_style.classic",
        }
    }

    /// Persists `style` into `settings.toml` and notifies reactive UI subscribers.
    pub(crate) fn set(live: Live, style: Self) {
        live.change(|settings| {
            settings.set_text(PEN_ICON_STYLE_KEY, style.setting_value());
        });
    }
}

/// Duo-tone horizontal nib icons shown inside the `+ Add` instrument dropdown menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum AddMenuIcon {
    /// Precision gel / ballpoint pen nib.
    Ballpoint,
    /// Beveled chisel highlighter nib.
    Highlighter,
    /// Split gold fountain pen nib.
    Fountain,
    /// Flat oblique calligraphy nib.
    Calligraphy,
    /// Tapered synthetic watercolor brush nib.
    Brush,
    /// Technical felt bullet marker nib.
    Marker,
    /// Sharpened cedar graphite pencil tip.
    Pencil,
    /// Optical presentation laser emitter.
    Laser,
}

/// Monochrome tintable icons for the Shapes gallery, coordinate graphs, and Write ribbon tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ShapeMenuIcon {
    /// Straight diagonal line segment.
    Line,
    /// Single-headed diagonal arrow.
    Arrow,
    /// Double-headed diagonal arrow.
    DoubleArrow,
    /// Right-angle elbow connector line.
    ElbowLine,
    /// Right-angle elbow connector with an arrowhead.
    ElbowArrow,
    /// Right-angle elbow connector with arrowheads on both ends.
    ElbowDoubleArrow,
    /// Axis-aligned rectangle shape.
    Rectangle,
    /// Horizontal oval / ellipse shape.
    Ellipse,
    /// Slanted parallelogram shape.
    Parallelogram,
    /// Equilateral triangle shape.
    Triangle,
    /// Four-point diamond / rhombus shape.
    Diamond,
    /// First-quadrant 2D X/Y coordinate axes.
    Graph2DQuad1,
    /// Four-quadrant 2D X/Y coordinate plane.
    Graph2DQuad4,
    /// Three-dimensional X/Y/Z isometric coordinate axes.
    Graph3D,
    /// Lock Drawing Mode cascading squares toggle.
    LockDrawingMode,
    /// Snap to Grid alignment icon.
    SnapToGrid,
    /// Shapes gallery trigger icon (square and circle).
    ShapesTrigger,
    /// Ink to Shape / Auto Shapes recognition icon with sparkles.
    AutoShapes,
    /// Panning hand tool icon.
    PanningHand,
    /// Straightedge ruler overlay icon.
    Ruler,
    /// Ink to Text handwriting recognition icon.
    InkToText,
    /// Ink to Math equation recognition icon.
    InkToMath,
}

/// Vertical framing for pen, eraser, and laser pointer SVG silhouettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum PenIconLength {
    /// Full-length silhouette (`72x116` Atelier / `36x56` Classic), preserved for previews and
    /// the future floating writing toolbar.
    #[default]
    Full,
    /// Upper-barrel-cropped silhouette (`72x78` Atelier / `36x39` Classic) so docked toolbar
    /// pens preserve the full tip, collar, and laser button without expanding toolbar height.
    Compact,
}

/// Root `<svg>` framing header for full-length Atelier instruments (`72x116`).
const ATELIER_FULL_HEADER: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none">"#;

/// Root `<svg>` framing header for upper-cropped docked Atelier instruments (`72x78`, `y=36..114`).
const ATELIER_COMPACT_HEADER: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="78" viewBox="0 36 72 78" fill="none">"#;

/// Root `<svg>` framing header for full-length Classic instruments (`36x56`).
const CLASSIC_FULL_HEADER: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="36" height="56" viewBox="0 0 36 56" fill="none">"#;

/// Root `<svg>` framing header for upper-cropped docked Classic instruments (`36x39`, `y=17..56`).
const CLASSIC_COMPACT_HEADER: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="36" height="39" viewBox="0 17 36 39" fill="none">"#;

/// Aspect ratio (`width / height`) of [`PenIconLength::Compact`] pen silhouettes (`72 / 78`).
pub(crate) const COMPACT_PEN_ASPECT: f32 = 72.0 / 78.0;

/// Internal key for the bounded base64 SVG data-URI cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CacheKey {
    Pen(PenIconStyle, PenKind, u32, InkEffect, PenIconLength),
    Eraser(PenIconStyle, PenIconLength),
    Laser(PenIconStyle, u32, PenIconLength),
    EffectSwatch(InkEffect),
    AddMenu(AddMenuIcon),
    Shape(ShapeMenuIcon),
}

/// Applies [`PenIconLength`] framing to a full-length instrument SVG by cropping only the upper
/// barrel shaft when `length == PenIconLength::Compact`, leaving the writing tip intact.
fn apply_pen_length(svg: String, style: PenIconStyle, length: PenIconLength) -> String {
    if length == PenIconLength::Full {
        return svg;
    }
    let (from, to) = match style {
        PenIconStyle::AtelierDarkEdge | PenIconStyle::AtelierSoftEdge => {
            (ATELIER_FULL_HEADER, ATELIER_COMPACT_HEADER)
        }
        PenIconStyle::OneNoteClassic => (CLASSIC_FULL_HEADER, CLASSIC_COMPACT_HEADER),
    };
    if let Some(rest) = svg.strip_prefix(from) {
        let mut cropped = String::with_capacity(to.len() + rest.len());
        cropped.push_str(to);
        cropped.push_str(rest);
        cropped
    } else {
        svg
    }
}

/// Process-wide bounded cache mapping [`CacheKey`] to `data:image/svg+xml;base64,...` URIs.
static URI_CACHE: OnceLock<Mutex<HashMap<CacheKey, String>>> = OnceLock::new();

/// Looks up `key` in the bounded URI cache or computes, encodes, and inserts it.
fn cached_uri(key: CacheKey, build_svg: impl FnOnce() -> String) -> String {
    let cache = URI_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(uri) = guard.get(&key)
    {
        return uri.clone();
    }
    let svg = build_svg();
    let uri = encode_svg_data_uri(&svg);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, uri.clone());
    }
    uri
}

/// Encodes raw UTF-8 SVG markup as a `data:image/svg+xml;base64,...` URI.
fn encode_svg_data_uri(svg: &str) -> String {
    format!(
        "{SVG_DATA_URI_PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(svg.as_bytes())
    )
}

/// Contour profile distinguishing Plate 3 dark-edge from Plate 1 soft-edge Atelier instruments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtelierEdge {
    Dark,
    Soft,
}

/// Bounding box for a pen barrel's gradient and decorative effect overlays.
#[derive(Debug, Clone, Copy)]
struct BarrelRect {
    x: f32,
    w: f32,
    h: f32,
}

/// Dynamically shaded cylindrical lacquer palette derived from any `0xRRGGBB` user color.
struct BarrelPalette {
    deep: String,
    dark: String,
    base: String,
    bright: String,
    spec: String,
    tip: String,
    tip_glow: String,
    shadow: String,
}

impl BarrelPalette {
    /// Computes an 8-stop cylindrical lacquer shading palette from `color` (`0xRRGGBB`).
    ///
    /// Preserves glossy obsidian slate highlights for black/near-black inks, deepens rim shadows
    /// for white/yellow/pastel inks so they stay visible on light toolbars, and produces
    /// jewel-like cylindrical sheen for saturated colors.
    fn from_rgb(color: u32) -> Self {
        let rgb = color & 0x00ff_ffff;
        let r = f64::from((rgb >> 16) & 0xff) / 255.0;
        let g = f64::from((rgb >> 8) & 0xff) / 255.0;
        let b = f64::from(rgb & 0xff) / 255.0;
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let (h, s, l) = rgb_to_hsl(r, g, b);

        if l < 0.16 {
            let is_neutral = s < 0.12;
            let hue = if is_neutral { 217.0 } else { h };
            let sat_deep = if is_neutral {
                0.44
            } else {
                s.clamp(0.28, 0.85)
            };
            let sat_mid = if is_neutral {
                0.28
            } else {
                s.clamp(0.25, 0.82)
            };
            let sat_hi = if is_neutral {
                0.22
            } else {
                (s * 0.90).clamp(0.22, 0.80)
            };

            return Self {
                deep: hsl_to_hex(hue, sat_deep, (l * 0.55 + 0.07).clamp(0.06, 0.14)),
                dark: hsl_to_hex(hue, sat_mid, (l * 0.65 + 0.16).clamp(0.14, 0.26)),
                base: hsl_to_hex(hue, sat_mid, (l * 0.75 + 0.24).clamp(0.22, 0.36)),
                bright: hsl_to_hex(hue, sat_hi, (l * 0.75 + 0.36).clamp(0.34, 0.48)),
                spec: hsl_to_hex(hue, sat_hi, (l * 0.65 + 0.58).clamp(0.56, 0.72)),
                tip: if l < 0.03 {
                    hsl_to_hex(hue, sat_deep, 0.06)
                } else {
                    rgb_to_hex(rgb)
                },
                tip_glow: hsl_to_hex(hue, sat_hi, (l * 0.60 + 0.62).clamp(0.58, 0.76)),
                shadow: hsl_to_hex(hue, sat_deep, (l * 0.50 + 0.10).clamp(0.09, 0.18)),
            };
        }

        if l > 0.82 {
            let is_neutral = s < 0.10;
            let hue = if is_neutral { 215.0 } else { h };
            let warm_yellow = !is_neutral && (35.0..=75.0).contains(&hue);
            let shadow_hue = if warm_yellow { hue - 6.0 } else { hue };
            let rim_sat = if is_neutral {
                0.18
            } else {
                (s * 0.90).clamp(0.20, 0.85)
            };

            return Self {
                deep: hsl_to_hex(shadow_hue, rim_sat, (l - 0.38).clamp(0.42, 0.60)),
                dark: hsl_to_hex(shadow_hue, rim_sat * 0.92, (l - 0.22).clamp(0.56, 0.74)),
                base: hsl_to_hex(hue, if is_neutral { 0.10 } else { s }, l.clamp(0.83, 0.96)),
                bright: hsl_to_hex(
                    hue,
                    if is_neutral { 0.06 } else { s * 0.72 },
                    (l + 0.04).min(0.99),
                ),
                spec: "#FFFFFF".to_owned(),
                tip: hsl_to_hex(
                    shadow_hue,
                    if is_neutral {
                        0.20
                    } else {
                        s.clamp(0.30, 0.92)
                    },
                    (l - 0.26).clamp(0.52, 0.72),
                ),
                tip_glow: "#FFFFFF".to_owned(),
                shadow: hsl_to_hex(shadow_hue, rim_sat, (l - 0.44).clamp(0.36, 0.52)),
            };
        }

        let is_high_lum_yellow = s >= 0.30 && lum > 0.68 && (35.0..=80.0).contains(&h);
        let shadow_hue = if is_high_lum_yellow { h - 6.0 } else { h };
        let extra_shadow = if lum > 0.70 { 0.06 } else { 0.0 };

        let deep_l = (l - 0.22 - extra_shadow).clamp(0.11, 0.44);
        let dark_l = (l - 0.11 - extra_shadow * 0.5).clamp(0.18, 0.58);
        let bright_l = (l + 0.14).clamp(0.34, 0.86);
        let spec_l = (l + 0.27).clamp(0.54, 0.92);

        Self {
            deep: hsl_to_hex(shadow_hue, (s * 0.96).min(0.95), deep_l),
            dark: hsl_to_hex(shadow_hue, (s * 0.98).min(0.96), dark_l),
            base: rgb_to_hex(rgb),
            bright: hsl_to_hex(h, (s * 1.02).min(0.96), bright_l),
            spec: hsl_to_hex(h, (s * 0.96).min(0.96), spec_l),
            tip: rgb_to_hex(rgb),
            tip_glow: hsl_to_hex(h, (s * 0.95).min(0.96), (spec_l + 0.02).min(0.94)),
            shadow: hsl_to_hex(shadow_hue, (s * 0.92).min(0.94), (deep_l + 0.02).min(0.46)),
        }
    }
}

/// Converts linear sRGB `[0, 1]` channels to `(hue_deg, saturation, lightness)`.
fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let delta = max - min;
    if delta < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let mut h = if (max - r).abs() < 1e-6 {
        (g - b) / delta + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < 1e-6 {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    h *= 60.0;
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

/// Converts `(hue_deg, saturation, lightness)` into an uppercase `#RRGGBB` hex string.
fn hsl_to_hex(h: f64, s: f64, l: f64) -> String {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let to_byte = |v: f64| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", to_byte(r1), to_byte(g1), to_byte(b1))
}

/// Formats a `0xRRGGBB` integer into an uppercase `#RRGGBB` hex string.
fn rgb_to_hex(rgb: u32) -> String {
    format!("#{:06X}", rgb & 0x00ff_ffff)
}

/// Accent colors associated with one of the 6 special [`InkEffect`] finishes.
#[derive(Clone, Copy)]
struct EffectColors {
    tip: &'static str,
    tip_glow: &'static str,
    shadow: &'static str,
    deep: &'static str,
}

/// Returns the fixed accent palette for a special [`InkEffect`], or `None` for [`InkEffect::Solid`].
const fn effect_colors(effect: InkEffect) -> Option<EffectColors> {
    match effect {
        InkEffect::Solid => None,
        InkEffect::CosmicNebula => Some(EffectColors {
            tip: "#14B8A6",
            tip_glow: "#99F6E4",
            shadow: "#7C3AED",
            deep: "#0F0B3B",
        }),
        InkEffect::PrismaticAurora => Some(EffectColors {
            tip: "#8B5CF6",
            tip_glow: "#DDD6FE",
            shadow: "#8B5CF6",
            deep: "#6D28D9",
        }),
        InkEffect::MoltenLava => Some(EffectColors {
            tip: "#EA580C",
            tip_glow: "#FDE047",
            shadow: "#EA580C",
            deep: "#450A0A",
        }),
        InkEffect::DeepOcean => Some(EffectColors {
            tip: "#06B6D4",
            tip_glow: "#A5F3FC",
            shadow: "#0284C7",
            deep: "#082F49",
        }),
        InkEffect::BrushedGold => Some(EffectColors {
            tip: "#D97706",
            tip_glow: "#FEF08A",
            shadow: "#D97706",
            deep: "#78350F",
        }),
        InkEffect::SatinRoseGold => Some(EffectColors {
            tip: "#E11D48",
            tip_glow: "#FECDD3",
            shadow: "#E11D48",
            deep: "#881337",
        }),
    }
}

/// Appends the barrel fill `<linearGradient>` (and optional `<radialGradient id="neb">`) into `<defs>`.
fn append_barrel_gradient_defs(
    out: &mut String,
    id: &str,
    rect: BarrelRect,
    palette: &BarrelPalette,
    effect: InkEffect,
) {
    let x1 = rect.x;
    let x2 = rect.x + rect.w;
    let y2 = rect.h;
    match effect {
        InkEffect::Solid => {
            let _ = write!(
                out,
                r#"<linearGradient id="{id}" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="0" gradientUnits="userSpaceOnUse">"#,
            );
            let _ = write!(out, r#"<stop offset="0%" stop-color="{}"/>"#, palette.deep);
            let _ = write!(out, r#"<stop offset="22%" stop-color="{}"/>"#, palette.base);
            let _ = write!(out, r#"<stop offset="40%" stop-color="{}"/>"#, palette.spec);
            let _ = write!(
                out,
                r#"<stop offset="56%" stop-color="{}"/>"#,
                palette.bright
            );
            let _ = write!(out, r#"<stop offset="84%" stop-color="{}"/>"#, palette.base);
            let _ = write!(
                out,
                r#"<stop offset="100%" stop-color="{}"/></linearGradient>"#,
                palette.deep
            );
        }
        InkEffect::CosmicNebula => {
            let _ = write!(
                out,
                concat!(
                    r#"<linearGradient id="{id}" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="{y2:.1}" gradientUnits="userSpaceOnUse">"#,
                    r##"<stop offset="0%" stop-color="#0F0B3B"/>"##,
                    r##"<stop offset="28%" stop-color="#312E81"/>"##,
                    r##"<stop offset="52%" stop-color="#0284C7"/>"##,
                    r##"<stop offset="76%" stop-color="#9333EA"/>"##,
                    r##"<stop offset="100%" stop-color="#0D9488"/>"##,
                    r#"</linearGradient>"#,
                    r#"<radialGradient id="neb" cx="0.62" cy="0.36" r="0.65">"#,
                    r##"<stop offset="0%" stop-color="#E0F2FE" stop-opacity="0.85"/>"##,
                    r##"<stop offset="45%" stop-color="#C084FC" stop-opacity="0.45"/>"##,
                    r##"<stop offset="100%" stop-color="#0F0B3B" stop-opacity="0"/>"##,
                    r#"</radialGradient>"#,
                ),
                id = id,
                x1 = x1,
                x2 = x2,
                y2 = y2,
            );
        }
        InkEffect::PrismaticAurora => {
            let _ = write!(
                out,
                concat!(
                    r#"<linearGradient id="{id}" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="{y2:.1}" gradientUnits="userSpaceOnUse">"#,
                    r##"<stop offset="0%" stop-color="#F43F5E"/>"##,
                    r##"<stop offset="22%" stop-color="#F59E0B"/>"##,
                    r##"<stop offset="44%" stop-color="#10B981"/>"##,
                    r##"<stop offset="68%" stop-color="#0EA5E9"/>"##,
                    r##"<stop offset="88%" stop-color="#8B5CF6"/>"##,
                    r##"<stop offset="100%" stop-color="#EC4899"/>"##,
                    r#"</linearGradient>"#,
                ),
                id = id,
                x1 = x1,
                x2 = x2,
                y2 = y2,
            );
        }
        InkEffect::MoltenLava => {
            let _ = write!(
                out,
                concat!(
                    r#"<linearGradient id="{id}" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="{y2:.1}" gradientUnits="userSpaceOnUse">"#,
                    r##"<stop offset="0%" stop-color="#1C1917"/>"##,
                    r##"<stop offset="30%" stop-color="#991B1B"/>"##,
                    r##"<stop offset="58%" stop-color="#EA580C"/>"##,
                    r##"<stop offset="82%" stop-color="#F59E0B"/>"##,
                    r##"<stop offset="100%" stop-color="#FEF08A"/>"##,
                    r#"</linearGradient>"#,
                ),
                id = id,
                x1 = x1,
                x2 = x2,
                y2 = y2,
            );
        }
        InkEffect::DeepOcean => {
            let _ = write!(
                out,
                concat!(
                    r#"<linearGradient id="{id}" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="{y2:.1}" gradientUnits="userSpaceOnUse">"#,
                    r##"<stop offset="0%" stop-color="#082F49"/>"##,
                    r##"<stop offset="30%" stop-color="#0369A1"/>"##,
                    r##"<stop offset="56%" stop-color="#06B6D4"/>"##,
                    r##"<stop offset="82%" stop-color="#2DD4BF"/>"##,
                    r##"<stop offset="100%" stop-color="#CCFBF1"/>"##,
                    r#"</linearGradient>"#,
                ),
                id = id,
                x1 = x1,
                x2 = x2,
                y2 = y2,
            );
        }
        InkEffect::BrushedGold => {
            let _ = write!(
                out,
                concat!(
                    r#"<linearGradient id="{id}" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="0" gradientUnits="userSpaceOnUse">"#,
                    r##"<stop offset="0%" stop-color="#78350F"/>"##,
                    r##"<stop offset="22%" stop-color="#D97706"/>"##,
                    r##"<stop offset="38%" stop-color="#FEF08A"/>"##,
                    r##"<stop offset="52%" stop-color="#F59E0B"/>"##,
                    r##"<stop offset="76%" stop-color="#FDE047"/>"##,
                    r##"<stop offset="100%" stop-color="#713F12"/>"##,
                    r#"</linearGradient>"#,
                ),
                id = id,
                x1 = x1,
                x2 = x2,
            );
        }
        InkEffect::SatinRoseGold => {
            let _ = write!(
                out,
                concat!(
                    r#"<linearGradient id="{id}" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="0" gradientUnits="userSpaceOnUse">"#,
                    r##"<stop offset="0%" stop-color="#881337"/>"##,
                    r##"<stop offset="22%" stop-color="#E11D48"/>"##,
                    r##"<stop offset="38%" stop-color="#FFE4E6"/>"##,
                    r##"<stop offset="54%" stop-color="#FB7185"/>"##,
                    r##"<stop offset="78%" stop-color="#FDA4AF"/>"##,
                    r##"<stop offset="100%" stop-color="#6B2138"/>"##,
                    r#"</linearGradient>"#,
                ),
                id = id,
                x1 = x1,
                x2 = x2,
            );
        }
    }
}

/// Appends effect-specific decorative vector accents scaled inside `rect`.
fn append_barrel_effect_accents(out: &mut String, rect: BarrelRect, effect: InkEffect) {
    let x = rect.x;
    let w = rect.w;
    let h = rect.h;
    let x_end = x + w;
    let x_mid = x + w * 0.5;
    let sw = (w / 35.0).clamp(0.45, 1.25);

    match effect {
        InkEffect::Solid => {}
        InkEffect::CosmicNebula => {
            let sx = x + w * 0.61;
            let sy = h * 0.29;
            let r = (w * 0.13).clamp(2.0, 4.8);
            let ir = r * 0.26;
            let _ = write!(
                out,
                r#"<rect x="{x:.1}" y="0" width="{w:.1}" height="{h:.1}" fill="url(#neb)"/>"#,
            );
            let _ = write!(
                out,
                r##"<path d="M{sx:.1} {y_top:.1} L{x_ir:.1} {y_it:.1} L{x_r:.1} {sy:.1} L{x_ir:.1} {y_ib:.1} L{sx:.1} {y_bot:.1} L{x_il:.1} {y_ib:.1} L{x_l:.1} {sy:.1} L{x_il:.1} {y_it:.1} Z" fill="#FFFFFF"/>"##,
                y_top = sy - r,
                y_it = sy - ir,
                x_ir = sx + ir,
                x_r = sx + r,
                y_ib = sy + ir,
                y_bot = sy + r,
                x_il = sx - ir,
                x_l = sx - r,
            );
            let _ = write!(
                out,
                concat!(
                    r##"<circle cx="{c1x:.1}" cy="{c1y:.1}" r="{r1:.2}" fill="#FDE68A"/>"##,
                    r##"<circle cx="{c2x:.1}" cy="{c2y:.1}" r="{r2:.2}" fill="#E0F2FE"/>"##,
                    r##"<circle cx="{c3x:.1}" cy="{c3y:.1}" r="{r3:.2}" fill="#FFFFFF"/>"##,
                    r##"<circle cx="{c4x:.1}" cy="{c4y:.1}" r="{r4:.2}" fill="#F0ABFC"/>"##,
                    r##"<circle cx="{c5x:.1}" cy="{c5y:.1}" r="{r5:.2}" fill="#99F6E4"/>"##,
                ),
                c1x = x + w * 0.23,
                c1y = h * 0.18,
                r1 = 1.5 * sw,
                c2x = x + w * 0.79,
                c2y = h * 0.50,
                r2 = 1.7 * sw,
                c3x = x + w * 0.29,
                c3y = h * 0.65,
                r3 = 1.3 * sw,
                c4x = x + w * 0.71,
                c4y = h * 0.76,
                r4 = 1.2 * sw,
                c5x = x + w * 0.39,
                c5y = h * 0.41,
                r5 = 1.0 * sw,
            );
        }
        InkEffect::PrismaticAurora => {
            let _ = write!(
                out,
                r##"<path d="M{x:.1} {y1:.1} Q{x_mid:.1} {y1q:.1} {x_end:.1} {y1e:.1} M{x:.1} {y2:.1} Q{x_mid:.1} {y2q:.1} {x_end:.1} {y2e:.1}" stroke="#FFFFFF" stroke-opacity="0.30" stroke-width="{stroke:.2}" fill="none"/>"##,
                y1 = h * 0.22,
                y1q = h * 0.36,
                y1e = h * 0.25,
                y2 = h * 0.62,
                y2q = h * 0.76,
                y2e = h * 0.65,
                stroke = 2.2 * sw,
            );
        }
        InkEffect::MoltenLava => {
            let _ = write!(
                out,
                r##"<path d="M{xl:.1} {y1:.1} C{x1:.1} {y1a:.1} {x2:.1} {y1b:.1} {xr:.1} {y1c:.1} M{xl:.1} {y2:.1} C{x3:.1} {y2a:.1} {x4:.1} {y2b:.1} {xr:.1} {y2c:.1}" stroke="#FEF08A" stroke-opacity="0.50" stroke-width="{stroke:.2}" stroke-linecap="round" fill="none"/>"##,
                xl = x + w * 0.06,
                xr = x + w * 0.94,
                x1 = x + w * 0.32,
                x2 = x + w * 0.66,
                x3 = x + w * 0.38,
                x4 = x + w * 0.62,
                y1 = h * 0.26,
                y1a = h * 0.37,
                y1b = h * 0.23,
                y1c = h * 0.41,
                y2 = h * 0.65,
                y2a = h * 0.56,
                y2b = h * 0.74,
                y2c = h * 0.62,
                stroke = 2.0 * sw,
            );
        }
        InkEffect::DeepOcean => {
            let _ = write!(
                out,
                r##"<path d="M{xl:.1} {y1:.1} Q{xq1:.1} {y1u:.1} {x_mid:.1} {y1:.1} Q{xq2:.1} {y1d:.1} {xr:.1} {y1:.1} M{xl:.1} {y2:.1} Q{xq1:.1} {y2u:.1} {x_mid:.1} {y2:.1} Q{xq2:.1} {y2d:.1} {xr:.1} {y2:.1} M{xl:.1} {y3:.1} Q{xq1:.1} {y3u:.1} {x_mid:.1} {y3:.1} Q{xq2:.1} {y3d:.1} {xr:.1} {y3:.1}" stroke="#FFFFFF" stroke-opacity="0.36" stroke-width="{stroke:.2}" fill="none"/>"##,
                xl = x + w * 0.04,
                xr = x + w * 0.96,
                xq1 = x + w * 0.27,
                xq2 = x + w * 0.73,
                y1 = h * 0.30,
                y1u = h * 0.23,
                y1d = h * 0.37,
                y2 = h * 0.54,
                y2u = h * 0.47,
                y2d = h * 0.61,
                y3 = h * 0.76,
                y3u = h * 0.69,
                y3d = h * 0.83,
                stroke = 1.6 * sw,
            );
        }
        InkEffect::BrushedGold => {
            let _ = write!(
                out,
                r##"<line x1="{x:.1}" y1="{y1:.1}" x2="{x_end:.1}" y2="{y1:.1}" stroke="#FEF9C3" stroke-opacity="0.38" stroke-width="{stroke:.2}"/><line x1="{x:.1}" y1="{y2:.1}" x2="{x_end:.1}" y2="{y2:.1}" stroke="#78350F" stroke-opacity="0.25" stroke-width="{stroke:.2}"/>"##,
                y1 = h * 0.18,
                y2 = h * 0.78,
                stroke = 0.95 * sw,
            );
        }
        InkEffect::SatinRoseGold => {
            let _ = write!(
                out,
                r##"<line x1="{x:.1}" y1="{y1:.1}" x2="{x_end:.1}" y2="{y1:.1}" stroke="#FFF1F2" stroke-opacity="0.42" stroke-width="{stroke:.2}"/><line x1="{x:.1}" y1="{y2:.1}" x2="{x_end:.1}" y2="{y2:.1}" stroke="#881337" stroke-opacity="0.22" stroke-width="{stroke:.2}"/>"##,
                y1 = h * 0.18,
                y2 = h * 0.78,
                stroke = 0.95 * sw,
            );
        }
    }
}

/// Appends the shared Atelier brushed-chrome and tapered nose-cone gradients.
fn append_atelier_chrome_defs(out: &mut String, x1: f32, x2: f32, cone_x1: f32, cone_x2: f32) {
    let _ = write!(
        out,
        concat!(
            r#"<linearGradient id="ch" x1="{x1:.1}" y1="0" x2="{x2:.1}" y2="0" gradientUnits="userSpaceOnUse">"#,
            r##"<stop offset="0%" stop-color="#64748B"/>"##,
            r##"<stop offset="22%" stop-color="#CBD5E1"/>"##,
            r##"<stop offset="40%" stop-color="#FFFFFF"/>"##,
            r##"<stop offset="58%" stop-color="#E2E8F0"/>"##,
            r##"<stop offset="82%" stop-color="#94A3B8"/>"##,
            r##"<stop offset="100%" stop-color="#475569"/>"##,
            r#"</linearGradient>"#,
            r#"<linearGradient id="cn" x1="{cone_x1:.1}" y1="70" x2="{cone_x2:.1}" y2="96" gradientUnits="userSpaceOnUse">"#,
            r##"<stop offset="0%" stop-color="#94A3B8"/>"##,
            r##"<stop offset="32%" stop-color="#FFFFFF"/>"##,
            r##"<stop offset="58%" stop-color="#E2E8F0"/>"##,
            r##"<stop offset="88%" stop-color="#94A3B8"/>"##,
            r##"<stop offset="100%" stop-color="#475569"/>"##,
            r#"</linearGradient>"#,
        ),
        x1 = x1,
        x2 = x2,
        cone_x1 = cone_x1,
        cone_x2 = cone_x2,
    );
}

/// Appends a radial contact shadow definition in `color` at `opacity`.
fn append_shadow_def(out: &mut String, color: &str, opacity: f32) {
    let _ = write!(
        out,
        r#"<radialGradient id="sh" cx="0.5" cy="0.5" r="0.5"><stop offset="0%" stop-color="{color}" stop-opacity="{opacity:.2}"/><stop offset="100%" stop-color="{color}" stop-opacity="0"/></radialGradient>"#,
    );
}

/// Appends Atelier Plate 3 dark-edge collar seam lines or Plate 1 soft-edge seams.
fn append_seam_lines(
    out: &mut String,
    edge: AtelierEdge,
    lines: &[(f32, f32, f32)],
    soft_also: bool,
) {
    let (opacity, width) = match edge {
        AtelierEdge::Dark => (0.88_f32, 1.55_f32),
        AtelierEdge::Soft if soft_also => (0.24_f32, 0.85_f32),
        AtelierEdge::Soft => return,
    };
    for &(x1, y, x2) in lines {
        let _ = write!(
            out,
            r##"<line x1="{x1:.1}" y1="{y:.1}" x2="{x2:.1}" y2="{y:.1}" stroke="#0F172A" stroke-opacity="{opacity:.2}" stroke-width="{width:.2}" stroke-linejoin="round"/>"##,
        );
    }
}

/// Appends the final outer silhouette contour matching `edge` (Plate 3 dark vs Plate 1 soft).
fn append_atelier_contour(out: &mut String, edge: AtelierEdge, path_d: &str) {
    match edge {
        AtelierEdge::Dark => {
            let _ = write!(
                out,
                r##"<path d="{path_d}" stroke="#0F172A" stroke-opacity="0.96" stroke-width="2.15" stroke-linejoin="round" stroke-linecap="round"/>"##,
            );
        }
        AtelierEdge::Soft => {
            let _ = write!(
                out,
                r##"<path d="{path_d}" stroke="#0F172A" stroke-opacity="0.28" stroke-width="1.05" stroke-linejoin="round"/>"##,
            );
        }
    }
}

/// Generates a standalone vector SVG for a pen instrument in `style`, `kind`, `color`, `effect`,
/// and `length`.
#[must_use]
pub(crate) fn pen_svg(
    style: PenIconStyle,
    kind: PenKind,
    color: u32,
    effect: InkEffect,
    length: PenIconLength,
) -> String {
    let palette = BarrelPalette::from_rgb(color);
    let full = match style {
        PenIconStyle::AtelierDarkEdge => atelier_pen_svg(AtelierEdge::Dark, kind, &palette, effect),
        PenIconStyle::AtelierSoftEdge => atelier_pen_svg(AtelierEdge::Soft, kind, &palette, effect),
        PenIconStyle::OneNoteClassic => classic_pen_svg(kind, &palette, effect),
    };
    apply_pen_length(full, style, length)
}

/// Returns the cached `data:image/svg+xml;base64,...` URI for a pen instrument.
#[must_use]
pub(crate) fn pen_data_uri(
    style: PenIconStyle,
    kind: PenKind,
    color: u32,
    effect: InkEffect,
    length: PenIconLength,
) -> String {
    let cache_color = if effect.is_effect() {
        0
    } else {
        color & 0x00ff_ffff
    };
    cached_uri(
        CacheKey::Pen(style, kind, cache_color, effect, length),
        || pen_svg(style, kind, color, effect, length),
    )
}

/// Generates a `72x116` Atelier pen SVG (Plate 3 dark-edge or Plate 1 soft-edge).
fn atelier_pen_svg(
    edge: AtelierEdge,
    kind: PenKind,
    palette: &BarrelPalette,
    effect: InkEffect,
) -> String {
    match kind {
        PenKind::Ballpoint if effect.is_effect() => {
            atelier_effect_ballpoint_svg(edge, palette, effect)
        }
        PenKind::Ballpoint => atelier_ballpoint_svg(edge, palette),
        PenKind::Fountain => atelier_fountain_svg(edge, palette, effect),
        PenKind::Highlighter => atelier_highlighter_svg(edge, palette, effect),
        PenKind::Brush => atelier_brush_svg(edge, palette, effect),
        PenKind::Calligraphy => atelier_calligraphy_svg(edge, palette, effect),
        PenKind::Marker => atelier_marker_svg(edge, palette, effect),
        PenKind::Pencil => atelier_pencil_svg(edge, palette, effect),
    }
}

/// Generates the Plate 3 / Plate 1 Atelier solid ballpoint/gel pen (`72x116`).
fn atelier_ballpoint_svg(edge: AtelierEdge, palette: &BarrelPalette) -> String {
    let mut svg = String::with_capacity(2400);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    append_barrel_gradient_defs(
        &mut svg,
        "bar",
        BarrelRect {
            x: 18.5,
            w: 35.0,
            h: 56.0,
        },
        palette,
        InkEffect::Solid,
    );
    append_atelier_chrome_defs(&mut svg, 18.5, 53.5, 21.0, 51.0);
    append_shadow_def(&mut svg, &palette.shadow, 0.32);
    svg.push_str(r#"</defs><ellipse cx="36" cy="111.5" rx="11" ry="2.5" fill="url(#sh)"/>"#);
    svg.push_str(
        r#"<path d="M18.5 2 C18.5 0.9 19.4 0 20.5 0 H51.5 C52.6 0 53.5 0.9 53.5 2 V56 H18.5 V2 Z" fill="url(#bar)"/>"#,
    );
    match edge {
        AtelierEdge::Dark => {
            svg.push_str(
                r##"<path d="M46.5 1 H50.3 V32 C50.3 34.4 48.9 36 47.4 36 C46.8 36 46.5 35.3 46.5 34.2 V1 Z" fill="url(#ch)" stroke="#0F172A" stroke-opacity="0.85" stroke-width="1.35"/>"##,
            );
        }
        AtelierEdge::Soft => {
            svg.push_str(
                r##"<path d="M46.5 0 H50.3 V32 C50.3 34.4 48.9 36 47.4 36 C46.8 36 46.5 35.3 46.5 34.2 V0 Z" fill="url(#ch)" opacity="0.92"/><path d="M46.5 0 V34.2" stroke="#0F172A" stroke-opacity="0.28" stroke-width="0.9"/>"##,
            );
        }
    }
    svg.push_str(concat!(
        r##"<rect x="26" y="4" width="3.8" height="48" rx="1.9" fill="#FFFFFF" fill-opacity="0.30"/>"##,
        r#"<rect x="18.5" y="55" width="35" height="5" fill="url(#ch)"/>"#,
        r#"<path d="M18.8 60 H53.2 L52 73 H20 L18.8 60 Z" fill="url(#bar)" opacity="0.93"/>"#,
        r##"<line x1="22" y1="63.8" x2="50" y2="63.8" stroke="#FFFFFF" stroke-opacity="0.20" stroke-width="1"/>"##,
        r##"<line x1="22" y1="66.8" x2="50" y2="66.8" stroke="#0F172A" stroke-opacity="0.18" stroke-width="1"/>"##,
        r##"<line x1="22" y1="69.8" x2="50" y2="69.8" stroke="#FFFFFF" stroke-opacity="0.18" stroke-width="1"/>"##,
        r#"<path d="M20 73 H52 L41.4 97.5 H30.6 L20 73 Z" fill="url(#cn)"/>"#,
        r##"<path d="M26.5 74.5 L32.6 95.5" stroke="#FFFFFF" stroke-opacity="0.68" stroke-width="1.8" stroke-linecap="round"/>"##,
        r#"<path d="M30.6 97.5 H41.4 L38.8 104.5 H33.2 L30.6 97.5 Z" fill="url(#ch)"/>"#,
    ));
    let _ = write!(
        svg,
        r#"<path d="M33.2 104.5 H38.8 L36 110.8 L33.2 104.5 Z" fill="{}"/><circle cx="36" cy="109.7" r="1.5" fill="{}"/>"#,
        palette.tip, palette.tip_glow,
    );
    match edge {
        AtelierEdge::Dark => {
            append_seam_lines(
                &mut svg,
                edge,
                &[
                    (18.5, 55.0, 53.5),
                    (18.5, 60.0, 53.5),
                    (20.0, 73.0, 52.0),
                    (30.6, 97.5, 41.4),
                    (33.2, 104.5, 38.8),
                ],
                false,
            );
        }
        AtelierEdge::Soft => {
            append_seam_lines(
                &mut svg,
                edge,
                &[(18.5, 55.0, 53.5), (18.5, 60.0, 53.5)],
                true,
            );
        }
    }
    append_atelier_contour(
        &mut svg,
        edge,
        "M18.5 1.2 V60 L20 73 L30.6 97.5 L33.2 104.5 L36 110.8 L38.8 104.5 L41.4 97.5 L52 73 L53.5 60 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the full-height Atelier effect ballpoint pen (`72x116`, matching `effect-cosmic-nebula.svg`).
fn atelier_effect_ballpoint_svg(
    edge: AtelierEdge,
    palette: &BarrelPalette,
    effect: InkEffect,
) -> String {
    let fx = effect_colors(effect);
    let tip = fx.map_or(palette.tip.as_str(), |c| c.tip);
    let tip_glow = fx.map_or(palette.tip_glow.as_str(), |c| c.tip_glow);
    let shadow = fx.map_or(palette.shadow.as_str(), |c| c.shadow);
    let rect = BarrelRect {
        x: 18.5,
        w: 35.0,
        h: 68.0,
    };

    let mut svg = String::with_capacity(2600);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    append_atelier_chrome_defs(&mut svg, 18.5, 53.5, 20.0, 52.0);
    append_shadow_def(&mut svg, shadow, 0.45);
    svg.push_str(r#"</defs><ellipse cx="36" cy="111.5" rx="11" ry="2.5" fill="url(#sh)"/>"#);
    svg.push_str(
        r#"<path d="M18.5 2 C18.5 0.9 19.4 0 20.5 0 H51.5 C52.6 0 53.5 0.9 53.5 2 V68 H18.5 V2 Z" fill="url(#bar)"/>"#,
    );
    append_barrel_effect_accents(&mut svg, rect, effect);
    svg.push_str(concat!(
        r##"<rect x="24.5" y="3" width="4.8" height="61" rx="2.4" fill="#FFFFFF" fill-opacity="0.28"/>"##,
        r##"<rect x="47.5" y="3" width="2.2" height="61" rx="1.1" fill="#000000" fill-opacity="0.16"/>"##,
        r#"<rect x="18.5" y="64.5" width="35" height="5.5" fill="url(#ch)"/>"#,
        r#"<path d="M19.5 70 H52.5 L41.4 97.5 H30.6 L19.5 70 Z" fill="url(#cn)"/>"#,
        r##"<path d="M26 72.5 L32 95.5" stroke="#FFFFFF" stroke-opacity="0.7" stroke-width="1.8" stroke-linecap="round"/>"##,
        r#"<path d="M30.6 97.5 H41.4 L38.8 104.5 H33.2 L30.6 97.5 Z" fill="url(#ch)"/>"#,
    ));
    let _ = write!(
        svg,
        r#"<path d="M33.2 104.5 H38.8 L36 110.8 L33.2 104.5 Z" fill="{tip}"/><circle cx="36" cy="109.7" r="1.6" fill="{tip_glow}"/>"#,
    );
    match edge {
        AtelierEdge::Dark => {
            append_seam_lines(
                &mut svg,
                edge,
                &[
                    (18.5, 64.5, 53.5),
                    (18.5, 70.0, 53.5),
                    (30.6, 97.5, 41.4),
                    (33.2, 104.5, 38.8),
                ],
                false,
            );
        }
        AtelierEdge::Soft => {
            append_seam_lines(
                &mut svg,
                edge,
                &[(18.5, 64.5, 53.5), (18.5, 70.0, 53.5)],
                true,
            );
        }
    }
    append_atelier_contour(
        &mut svg,
        edge,
        "M18.5 1.2 V70 L30.6 97.5 L33.2 104.5 L36 110.8 L38.8 104.5 L41.4 97.5 L53.5 70 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the Atelier fountain pen (`72x116`, gold bands, rhodium-inlaid split nib, dynamic color/effect).
fn atelier_fountain_svg(edge: AtelierEdge, palette: &BarrelPalette, effect: InkEffect) -> String {
    let fx = effect_colors(effect);
    let tip = fx.map_or(palette.tip.as_str(), |c| c.tip);
    let deep = fx.map_or(palette.deep.as_str(), |c| c.deep);
    let shadow = fx.map_or(palette.shadow.as_str(), |c| c.shadow);
    let rect = BarrelRect {
        x: 17.4,
        w: 37.2,
        h: 48.0,
    };

    let mut svg = String::with_capacity(2900);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    svg.push_str(concat!(
        r#"<linearGradient id="gd" x1="17.4" y1="0" x2="54.6" y2="0" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#854D0E"/>"##,
        r##"<stop offset="24%" stop-color="#FACC15"/>"##,
        r##"<stop offset="42%" stop-color="#FEF9C3"/>"##,
        r##"<stop offset="60%" stop-color="#EAB308"/>"##,
        r##"<stop offset="84%" stop-color="#A16207"/>"##,
        r##"<stop offset="100%" stop-color="#713F12"/>"##,
        r#"</linearGradient>"#,
        r#"<linearGradient id="ng" x1="18" y1="70" x2="54" y2="106" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#CA8A04"/>"##,
        r##"<stop offset="28%" stop-color="#FDE047"/>"##,
        r##"<stop offset="46%" stop-color="#FEFCE8"/>"##,
        r##"<stop offset="68%" stop-color="#EAB308"/>"##,
        r##"<stop offset="100%" stop-color="#854D0E"/>"##,
        r#"</linearGradient>"#,
        r#"<linearGradient id="rh" x1="24" y1="74" x2="48" y2="100" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#CBD5E1"/>"##,
        r##"<stop offset="45%" stop-color="#FFFFFF"/>"##,
        r##"<stop offset="100%" stop-color="#94A3B8"/>"##,
        r#"</linearGradient>"#,
    ));
    append_shadow_def(&mut svg, shadow, 0.34);
    svg.push_str(r#"</defs><ellipse cx="36" cy="112" rx="11.5" ry="2.5" fill="url(#sh)"/>"#);
    svg.push_str(
        r#"<path d="M17.4 1.5 C17.4 0.6 18.2 0 19.2 0 H52.8 C53.8 0 54.6 0.6 54.6 1.5 V48 H17.4 V1.5 Z" fill="url(#bar)"/>"#,
    );
    append_barrel_effect_accents(&mut svg, rect, effect);
    let _ = write!(
        svg,
        concat!(
            r##"<rect x="25.5" y="3" width="4" height="42" rx="2" fill="#FFFFFF" fill-opacity="0.28"/>"##,
            r#"<rect x="17.4" y="47" width="37.2" height="4.6" fill="url(#gd)"/>"#,
            r#"<rect x="18.6" y="51.6" width="34.8" height="2.4" fill="{deep}"/>"#,
            r#"<rect x="18.6" y="54" width="34.8" height="2.6" fill="url(#gd)"/>"#,
            r#"<path d="M19.2 56.6 H52.8 C51.1 62 50.6 66.5 51.1 70.5 H20.9 C21.4 66.5 20.9 62 19.2 56.6 Z" fill="url(#bar)"/>"#,
            r#"<rect x="20.9" y="68.8" width="30.2" height="2.4" fill="url(#gd)"/>"#,
            r#"<path d="M23 71.2 H49 L53 84.5 C49.8 92.8 43.4 102.2 36 110.8 C28.6 102.2 22.2 92.8 19 84.5 L23 71.2 Z" fill="url(#ng)"/>"#,
            r#"<path d="M27.6 74.5 H44.4 L47 84 C44.4 90.5 40.3 97.5 36 104 C31.7 97.5 27.6 90.5 25 84 L27.6 74.5 Z" fill="url(#rh)" fill-opacity="0.88"/>"#,
            r##"<path d="M25.8 84.5 C28.8 82.5 31.2 84.5 33 87 M46.2 84.5 C43.2 82.5 40.8 84.5 39 87" stroke="#A16207" stroke-width="1.1" stroke-linecap="round" opacity="0.65"/>"##,
            r##"<line x1="36" y1="88" x2="36" y2="109.8" stroke="#0F172A" stroke-width="1.5" stroke-linecap="round"/>"##,
            r##"<path d="M36 89.2 C34.3 87.2 32.6 86.2 32.6 84.7 C32.6 83.4 33.7 82.6 34.8 82.6 C35.4 82.6 35.8 83 36 83.5 C36.2 83 36.6 82.6 37.2 82.6 C38.3 82.6 39.4 83.4 39.4 84.7 C39.4 86.2 37.7 87.2 36 89.2 Z" fill="#0F172A"/>"##,
            r#"<circle cx="36" cy="109.5" r="1.7" fill="{tip}"/>"#,
        ),
        deep = deep,
        tip = tip,
    );
    append_seam_lines(
        &mut svg,
        edge,
        &[
            (17.4, 47.0, 54.6),
            (17.4, 51.6, 54.6),
            (18.6, 56.6, 53.4),
            (20.8, 71.2, 51.2),
        ],
        false,
    );
    append_atelier_contour(
        &mut svg,
        edge,
        "M17.4 1.2 V51.6 L18.6 54 L19.2 56.6 C20.9 62 21.4 66.5 20.9 70.5 L23 71.2 L19 84.5 C22.2 92.8 28.6 102.2 36 110.8 C43.4 102.2 49.8 92.8 53 84.5 L49 71.2 L51.1 70.5 C50.6 66.5 51.1 62 52.8 56.6 L53.4 54 L54.6 51.6 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the Atelier chisel highlighter (`72x116`, wide barrel, ink window, beveled felt tip).
fn atelier_highlighter_svg(
    edge: AtelierEdge,
    palette: &BarrelPalette,
    effect: InkEffect,
) -> String {
    let fx = effect_colors(effect);
    let deep = fx.map_or(palette.deep.as_str(), |c| c.deep);
    let glow = fx.map_or(palette.spec.as_str(), |c| c.tip_glow);
    let tip = fx.map_or(palette.bright.as_str(), |c| c.tip);
    let shadow = fx.map_or(palette.shadow.as_str(), |c| c.shadow);
    let rect = BarrelRect {
        x: 12.6,
        w: 46.8,
        h: 58.0,
    };

    let mut svg = String::with_capacity(2600);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    svg.push_str(concat!(
        r#"<linearGradient id="col" x1="12.6" y1="58" x2="59.4" y2="58" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#CBD5E1"/>"##,
        r##"<stop offset="32%" stop-color="#FFFFFF"/>"##,
        r##"<stop offset="72%" stop-color="#E2E8F0"/>"##,
        r##"<stop offset="100%" stop-color="#94A3B8"/>"##,
        r#"</linearGradient>"#,
    ));
    let _ = write!(
        svg,
        r#"<linearGradient id="nib" x1="24.6" y1="84" x2="47.4" y2="108" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="{glow}"/><stop offset="55%" stop-color="{tip}"/><stop offset="100%" stop-color="{deep}"/></linearGradient>"#,
    );
    append_shadow_def(&mut svg, shadow, 0.42);
    svg.push_str(r#"</defs><ellipse cx="36" cy="111.5" rx="15.5" ry="2.8" fill="url(#sh)"/>"#);
    svg.push_str(
        r#"<path d="M12.6 2 C12.6 0.9 13.5 0 14.8 0 H57.2 C58.5 0 59.4 0.9 59.4 2 V58 H12.6 V2 Z" fill="url(#bar)"/>"#,
    );
    append_barrel_effect_accents(&mut svg, rect, effect);
    let _ = write!(
        svg,
        concat!(
            r##"<rect x="28.8" y="8" width="14.4" height="42" rx="7.2" fill="#FFFFFF" fill-opacity="0.34" stroke="{deep}" stroke-opacity="0.22" stroke-width="0.95"/>"##,
            r#"<rect x="31.8" y="18" width="8.4" height="29" rx="4.2" fill="{glow}" fill-opacity="0.86"/>"#,
            r##"<rect x="18" y="4" width="4.4" height="50" rx="2.2" fill="#FFFFFF" fill-opacity="0.42"/>"##,
            r#"<path d="M12.6 58 H59.4 L51 76 H21 L12.6 58 Z" fill="url(#col)"/>"#,
            r#"<rect x="22.2" y="76" width="27.6" height="6.5" rx="1.5" fill="url(#col)"/>"#,
            r#"<path d="M24.6 82.5 H47.4 V102.5 L24.6 109.5 V82.5 Z" fill="url(#nib)"/>"#,
            r#"<path d="M40.2 82.5 H47.4 V102.5 L40.2 104.8 V82.5 Z" fill="{deep}" fill-opacity="0.28"/>"#,
            r#"<path d="M24.6 109.5 L47.4 102.5" stroke="{glow}" stroke-width="1.8" stroke-linecap="round"/>"#,
            r##"<path d="M28.2 85.5 V104" stroke="#FFFFFF" stroke-opacity="0.45" stroke-width="1.6" stroke-linecap="round"/>"##,
        ),
        deep = deep,
        glow = glow,
    );
    append_seam_lines(
        &mut svg,
        edge,
        &[(12.6, 58.0, 59.4), (21.0, 76.0, 51.0), (24.6, 82.5, 47.4)],
        false,
    );
    append_atelier_contour(
        &mut svg,
        edge,
        "M12.6 1.2 V58 L21 76 H22.2 V82.5 H24.6 V109.5 L47.4 102.5 V82.5 H49.8 V76 H51 L59.4 58 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the Atelier watercolor brush pen (`72x116`, tapered barrel, chrome ferrule, wet bristles).
fn atelier_brush_svg(edge: AtelierEdge, palette: &BarrelPalette, effect: InkEffect) -> String {
    let fx = effect_colors(effect);
    let tip = fx.map_or(palette.base.as_str(), |c| c.tip);
    let tip_glow = fx.map_or(palette.tip_glow.as_str(), |c| c.tip_glow);
    let dark = fx.map_or(palette.dark.as_str(), |c| c.shadow);
    let deep = fx.map_or(palette.deep.as_str(), |c| c.deep);
    let shadow = fx.map_or(palette.shadow.as_str(), |c| c.shadow);
    let rect = BarrelRect {
        x: 18.5,
        w: 35.0,
        h: 54.0,
    };

    let mut svg = String::with_capacity(2400);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    svg.push_str(concat!(
        r#"<linearGradient id="fer" x1="19" y1="54" x2="53" y2="54" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#475569"/>"##,
        r##"<stop offset="25%" stop-color="#CBD5E1"/>"##,
        r##"<stop offset="42%" stop-color="#FFFFFF"/>"##,
        r##"<stop offset="68%" stop-color="#94A3B8"/>"##,
        r##"<stop offset="100%" stop-color="#334155"/>"##,
        r#"</linearGradient>"#,
    ));
    let _ = write!(
        svg,
        concat!(
            r#"<linearGradient id="tip" x1="24" y1="70" x2="48" y2="111" gradientUnits="userSpaceOnUse">"#,
            r##"<stop offset="0%" stop-color="#F8FAFC"/>"##,
            r#"<stop offset="35%" stop-color="{tip_glow}"/>"#,
            r#"<stop offset="64%" stop-color="{tip}"/>"#,
            r#"<stop offset="88%" stop-color="{dark}"/>"#,
            r#"<stop offset="100%" stop-color="{deep}"/>"#,
            r#"</linearGradient>"#,
        ),
        tip_glow = tip_glow,
        tip = tip,
        dark = dark,
        deep = deep,
    );
    append_shadow_def(&mut svg, shadow, 0.34);
    svg.push_str(r#"</defs><ellipse cx="36" cy="112" rx="11" ry="2.5" fill="url(#sh)"/>"#);
    svg.push_str(
        r#"<path d="M18.5 1.5 C18.5 0.6 19.3 0 20.3 0 H51.7 C52.7 0 53.5 0.6 53.5 1.5 V54 H18.5 V1.5 Z" fill="url(#bar)"/>"#,
    );
    append_barrel_effect_accents(&mut svg, rect, effect);
    let _ = write!(
        svg,
        concat!(
            r##"<rect x="26" y="4" width="3.8" height="46" rx="1.9" fill="#FFFFFF" fill-opacity="0.28"/>"##,
            r#"<path d="M18.5 54 H53.5 L51 70.5 H21 L18.5 54 Z" fill="url(#fer)"/>"#,
            r##"<line x1="19.5" y1="60.5" x2="52.5" y2="60.5" stroke="#0F172A" stroke-opacity="0.22" stroke-width="0.9"/>"##,
            r##"<line x1="20.2" y1="64" x2="51.8" y2="64" stroke="#FFFFFF" stroke-opacity="0.45" stroke-width="0.9"/>"##,
            r#"<path d="M23.4 70.5 C20.2 83 24 98.5 36 110.8 C48 98.5 51.8 83 48.6 70.5 Z" fill="url(#tip)"/>"#,
            r##"<path d="M28.8 73 C27 84 29.8 95 35 106" stroke="#FFFFFF" stroke-opacity="0.58" stroke-width="1.6" stroke-linecap="round"/>"##,
            r#"<path d="M41.4 74 C43.2 84 41 95 37 105" stroke="{deep}" stroke-opacity="0.24" stroke-width="1.2" stroke-linecap="round"/>"#,
            r#"<path d="M35.5 73 C35 84 35.4 95 36 107" stroke="{dark}" stroke-opacity="0.24" stroke-width="1.05" stroke-linecap="round"/>"#,
        ),
        deep = deep,
        dark = dark,
    );
    append_seam_lines(
        &mut svg,
        edge,
        &[(18.5, 54.0, 53.5), (21.0, 70.5, 51.0)],
        false,
    );
    append_atelier_contour(
        &mut svg,
        edge,
        "M18.5 1.2 V54 L21 70.5 H23.4 C20.2 83 24 98.5 36 110.8 C48 98.5 51.8 83 48.6 70.5 H51 L53.5 54 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the Atelier oblique calligraphy pen (`72x116`, rose-gold metallic chisel nib).
fn atelier_calligraphy_svg(
    edge: AtelierEdge,
    palette: &BarrelPalette,
    effect: InkEffect,
) -> String {
    let fx = effect_colors(effect);
    let tip = fx.map_or(palette.tip.as_str(), |c| c.tip);
    let shadow = fx.map_or(palette.shadow.as_str(), |c| c.shadow);
    let rect = BarrelRect {
        x: 18.5,
        w: 35.0,
        h: 54.0,
    };

    let mut svg = String::with_capacity(2300);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    svg.push_str(concat!(
        r#"<linearGradient id="rg" x1="19" y1="54" x2="53" y2="108" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#9F4A3C"/>"##,
        r##"<stop offset="28%" stop-color="#F6B8A6"/>"##,
        r##"<stop offset="46%" stop-color="#FFF1ED"/>"##,
        r##"<stop offset="72%" stop-color="#D97B66"/>"##,
        r##"<stop offset="100%" stop-color="#7C3428"/>"##,
        r#"</linearGradient>"#,
    ));
    append_shadow_def(&mut svg, shadow, 0.30);
    svg.push_str(r#"</defs><ellipse cx="36" cy="111.5" rx="12" ry="2.5" fill="url(#sh)"/>"#);
    svg.push_str(
        r#"<path d="M18.5 1.5 C18.5 0.6 19.3 0 20.3 0 H51.7 C52.7 0 53.5 0.6 53.5 1.5 V54 H18.5 V1.5 Z" fill="url(#bar)"/>"#,
    );
    append_barrel_effect_accents(&mut svg, rect, effect);
    let _ = write!(
        svg,
        concat!(
            r##"<rect x="26" y="4" width="3.6" height="46" rx="1.8" fill="#FEF3C7" fill-opacity="0.22"/>"##,
            r#"<rect x="18.5" y="54" width="35" height="6" fill="url(#rg)"/>"#,
            r#"<path d="M20.3 60 H51.7 L49.2 72 H22.8 L20.3 60 Z" fill="url(#bar)"/>"#,
            r#"<path d="M24 72 H48 L50.4 86 L45 104 L27 109.5 L21.6 86 L24 72 Z" fill="url(#rg)"/>"#,
            r##"<path d="M28.2 75 L25.8 85.5 L30 104.5" stroke="#FFFFFF" stroke-opacity="0.55" stroke-width="1.6" stroke-linecap="round"/>"##,
            r##"<line x1="36" y1="88" x2="36" y2="106.5" stroke="#451A03" stroke-width="1.45" stroke-linecap="round"/>"##,
            r##"<circle cx="36" cy="86" r="2.3" fill="#451A03"/>"##,
            r#"<path d="M27 109.5 L45 104" stroke="{tip}" stroke-width="2.6" stroke-linecap="round"/>"#,
        ),
        tip = tip,
    );
    append_seam_lines(
        &mut svg,
        edge,
        &[(18.5, 54.0, 53.5), (18.5, 60.0, 53.5), (22.8, 72.0, 49.2)],
        false,
    );
    append_atelier_contour(
        &mut svg,
        edge,
        "M18.5 1.2 V60 L22.8 72 L21.6 86 L27 109.5 L45 104 L50.4 86 L49.2 72 L53.5 60 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the Atelier technical fineliner marker (`72x116`, stepped steel collar, bullet tip).
fn atelier_marker_svg(edge: AtelierEdge, palette: &BarrelPalette, effect: InkEffect) -> String {
    let fx = effect_colors(effect);
    let tip = fx.map_or(palette.tip.as_str(), |c| c.tip);
    let shadow = fx.map_or(palette.shadow.as_str(), |c| c.shadow);
    let rect = BarrelRect {
        x: 19.2,
        w: 33.6,
        h: 56.0,
    };

    let mut svg = String::with_capacity(2200);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    svg.push_str(concat!(
        r#"<linearGradient id="st" x1="22" y1="62" x2="50" y2="62" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#475569"/>"##,
        r##"<stop offset="30%" stop-color="#E2E8F0"/>"##,
        r##"<stop offset="48%" stop-color="#FFFFFF"/>"##,
        r##"<stop offset="76%" stop-color="#94A3B8"/>"##,
        r##"<stop offset="100%" stop-color="#334155"/>"##,
        r#"</linearGradient>"#,
    ));
    append_shadow_def(&mut svg, shadow, 0.32);
    svg.push_str(r#"</defs><ellipse cx="36" cy="111.5" rx="10" ry="2.3" fill="url(#sh)"/>"#);
    svg.push_str(
        r#"<path d="M19.2 1.5 C19.2 0.6 20 0 21 0 H51 C52 0 52.8 0.6 52.8 1.5 V56 H19.2 V1.5 Z" fill="url(#bar)"/>"#,
    );
    append_barrel_effect_accents(&mut svg, rect, effect);
    let _ = write!(
        svg,
        concat!(
            r##"<rect x="19.2" y="42" width="33.6" height="4.5" fill="#F8FAFC" fill-opacity="0.88"/>"##,
            r##"<rect x="26.4" y="4" width="3.6" height="35" rx="1.8" fill="#FFFFFF" fill-opacity="0.30"/>"##,
            r#"<path d="M19.2 56 H52.8 L48.6 72 H23.4 L19.2 56 Z" fill="url(#st)"/>"#,
            r#"<rect x="26.4" y="72" width="19.2" height="9" fill="url(#st)"/>"#,
            r#"<rect x="30.6" y="81" width="10.8" height="12" fill="url(#st)"/>"#,
            r#"<rect x="33" y="93" width="6" height="9" fill="url(#st)"/>"#,
            r#"<path d="M33.3 102 H38.7 V107.2 C38.7 108.9 37.5 110.2 36 110.2 C34.5 110.2 33.3 108.9 33.3 107.2 V102 Z" fill="{tip}"/>"#,
        ),
        tip = tip,
    );
    append_seam_lines(
        &mut svg,
        edge,
        &[
            (19.2, 56.0, 52.8),
            (23.4, 72.0, 48.6),
            (26.4, 81.0, 45.6),
            (30.6, 93.0, 41.4),
        ],
        false,
    );
    append_atelier_contour(
        &mut svg,
        edge,
        "M19.2 1.2 V56 L23.4 72 H26.4 V81 H30.6 V93 H33 V107.2 C33 109.1 34.3 110.4 36 110.4 C37.7 110.4 39 109.1 39 107.2 V93 H41.4 V81 H45.6 V72 H48.6 L52.8 56 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the Atelier hexagonal cedar pencil (`72x116`, dynamic faceted body & lead, cedar wood).
fn atelier_pencil_svg(edge: AtelierEdge, palette: &BarrelPalette, effect: InkEffect) -> String {
    let fx = effect_colors(effect);
    let lead_dark = fx.map_or(palette.deep.as_str(), |c| c.deep);
    let lead_mid = fx.map_or(palette.tip.as_str(), |c| c.tip);
    let lead_hi = fx.map_or(palette.tip_glow.as_str(), |c| c.tip_glow);
    let shadow = fx.map_or(palette.shadow.as_str(), |c| c.shadow);
    let rect = BarrelRect {
        x: 18.6,
        w: 34.8,
        h: 62.0,
    };

    let mut svg = String::with_capacity(2400);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
    );
    if effect.is_effect() {
        append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    }
    svg.push_str(concat!(
        r#"<linearGradient id="wd" x1="19" y1="62" x2="53" y2="96" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#D4956A"/>"##,
        r##"<stop offset="28%" stop-color="#F6D5B0"/>"##,
        r##"<stop offset="46%" stop-color="#FFF0DB"/>"##,
        r##"<stop offset="72%" stop-color="#DFAA7B"/>"##,
        r##"<stop offset="100%" stop-color="#9A5B32"/>"##,
        r#"</linearGradient>"#,
    ));
    let _ = write!(
        svg,
        concat!(
            r#"<linearGradient id="ld" x1="30" y1="95" x2="42" y2="110" gradientUnits="userSpaceOnUse">"#,
            r#"<stop offset="0%" stop-color="{lead_dark}"/>"#,
            r#"<stop offset="35%" stop-color="{lead_mid}"/>"#,
            r#"<stop offset="55%" stop-color="{lead_hi}"/>"#,
            r#"<stop offset="100%" stop-color="{lead_dark}"/>"#,
            r#"</linearGradient>"#,
        ),
        lead_dark = lead_dark,
        lead_mid = lead_mid,
        lead_hi = lead_hi,
    );
    append_shadow_def(&mut svg, shadow, 0.32);
    svg.push_str(r#"</defs><ellipse cx="36" cy="112" rx="10" ry="2.3" fill="url(#sh)"/>"#);
    if effect.is_effect() {
        svg.push_str(r#"<rect x="18.6" y="0" width="34.8" height="62" fill="url(#bar)"/>"#);
        append_barrel_effect_accents(&mut svg, rect, effect);
        svg.push_str(concat!(
            r##"<rect x="18.6" y="0" width="11.6" height="62" fill="#000000" fill-opacity="0.14"/>"##,
            r##"<rect x="30.2" y="0" width="11.6" height="62" fill="#FFFFFF" fill-opacity="0.16"/>"##,
            r##"<rect x="41.8" y="0" width="11.6" height="62" fill="#000000" fill-opacity="0.28"/>"##,
        ));
    } else {
        let _ = write!(
            svg,
            concat!(
                r#"<rect x="18.6" y="0" width="11.6" height="62" fill="{}"/>"#,
                r#"<rect x="30.2" y="0" width="11.6" height="62" fill="{}"/>"#,
                r#"<rect x="41.8" y="0" width="11.6" height="62" fill="{}"/>"#,
            ),
            palette.base, palette.bright, palette.deep,
        );
    }
    svg.push_str(concat!(
        r##"<rect x="18.6" y="0" width="34.8" height="4.2" fill="#EAB308" fill-opacity="0.9"/>"##,
        r##"<rect x="32.4" y="7" width="2.8" height="50" rx="1.4" fill="#FFFFFF" fill-opacity="0.22"/>"##,
        r#"<path d="M18.6 60 Q24.4 65.5 30.2 60 Q36 65.5 41.8 60 Q47.6 65.5 53.4 60 L36 110.5 Z" fill="url(#wd)"/>"#,
        r##"<path d="M25.2 66 L33 96 M35.5 66 L36 95 M45 66 L39 96" stroke="#B45309" stroke-opacity="0.16" stroke-width="1.1"/>"##,
        r#"<path d="M30.4 94 C32.4 95.8 39.6 95.8 41.6 94 L36 110.5 Z" fill="url(#ld)"/>"#,
    ));
    if edge == AtelierEdge::Dark {
        svg.push_str(concat!(
            r##"<path d="M18.6 60 Q24.4 65.5 30.2 60 Q36 65.5 41.8 60 Q47.6 65.5 53.4 60" stroke="#0F172A" stroke-opacity="0.88" stroke-width="1.55" stroke-linejoin="round" fill="none"/>"##,
            r##"<path d="M30.4 94 C32.4 95.8 39.6 95.8 41.6 94" stroke="#0F172A" stroke-opacity="0.88" stroke-width="1.55" stroke-linejoin="round" fill="none"/>"##,
        ));
    }
    append_atelier_contour(&mut svg, edge, "M18.6 0.8 V60 L36 110.5 L53.4 60 V0.8");
    svg.push_str("</svg>");
    svg
}

/// Generates a classic flat OneNote-style pen SVG (`36x56`) with crisp `#18181B` outlines.
fn classic_pen_svg(kind: PenKind, palette: &BarrelPalette, effect: InkEffect) -> String {
    let fx = effect_colors(effect);
    let tip = fx.map_or(palette.tip.as_str(), |c| c.tip);
    let dark = fx.map_or(palette.dark.as_str(), |c| c.deep);

    let mut svg = String::with_capacity(1400);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="36" height="56" viewBox="0 0 36 56" fill="none"><defs>"#,
    );
    let rect = match kind {
        PenKind::Highlighter => BarrelRect {
            x: 6.0,
            w: 24.0,
            h: 27.0,
        },
        PenKind::Fountain | PenKind::Brush | PenKind::Calligraphy => BarrelRect {
            x: 9.0,
            w: 18.0,
            h: 24.0,
        },
        PenKind::Marker => BarrelRect {
            x: 9.0,
            w: 18.0,
            h: 25.0,
        },
        PenKind::Pencil => BarrelRect {
            x: 9.0,
            w: 18.0,
            h: 28.0,
        },
        PenKind::Ballpoint => BarrelRect {
            x: 9.0,
            w: 18.0,
            h: 27.0,
        },
    };
    if kind != PenKind::Pencil || effect.is_effect() {
        append_barrel_gradient_defs(&mut svg, "bar", rect, palette, effect);
    }
    match kind {
        PenKind::Fountain => {
            svg.push_str(concat!(
                r#"<linearGradient id="nib" x1="10" y1="30" x2="26" y2="52" gradientUnits="userSpaceOnUse">"#,
                r##"<stop offset="0%" stop-color="#F8FAFC"/>"##,
                r##"<stop offset="60%" stop-color="#E2E8F0"/>"##,
                r##"<stop offset="100%" stop-color="#CBD5E1"/>"##,
                r#"</linearGradient>"#,
            ));
        }
        PenKind::Calligraphy => {
            svg.push_str(concat!(
                r#"<linearGradient id="nib" x1="10" y1="30" x2="26" y2="52" gradientUnits="userSpaceOnUse">"#,
                r##"<stop offset="0%" stop-color="#F6B8A6"/>"##,
                r##"<stop offset="55%" stop-color="#FFF1ED"/>"##,
                r##"<stop offset="100%" stop-color="#D97B66"/>"##,
                r#"</linearGradient>"#,
            ));
        }
        PenKind::Pencil => {
            svg.push_str(concat!(
                r#"<linearGradient id="wd" x1="10" y1="30" x2="26" y2="48" gradientUnits="userSpaceOnUse">"#,
                r##"<stop offset="0%" stop-color="#FDE68A"/>"##,
                r##"<stop offset="55%" stop-color="#F5D0A9"/>"##,
                r##"<stop offset="100%" stop-color="#D99B66"/>"##,
                r#"</linearGradient>"#,
            ));
        }
        _ => {}
    }
    svg.push_str("</defs>");

    match kind {
        PenKind::Ballpoint => {
            svg.push_str(r#"<rect x="9" y="0" width="18" height="27" fill="url(#bar)"/>"#);
            append_barrel_effect_accents(&mut svg, rect, effect);
            let _ = write!(
                svg,
                concat!(
                    r##"<path d="M9 0 V27 H27 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M9 27 L14.8 44 H21.2 L27 27 Z" fill="#F8FAFC" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M14.8 44 L18 52.5 L21.2 44 Z" fill="{tip}" stroke="#18181B" stroke-width="1.5" stroke-linejoin="round"/>"##,
                    r##"<path d="M13 4 V24" stroke="#FFFFFF" stroke-opacity="0.38" stroke-width="1.6" stroke-linecap="round"/>"##,
                ),
                tip = tip,
            );
        }
        PenKind::Fountain => {
            svg.push_str(r#"<rect x="9" y="0" width="18" height="24" fill="url(#bar)"/>"#);
            append_barrel_effect_accents(&mut svg, rect, effect);
            let _ = write!(
                svg,
                concat!(
                    r##"<path d="M9 0 V24 H27 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<rect x="10.5" y="24" width="15" height="5" fill="{dark}" stroke="#18181B" stroke-width="1.5"/>"##,
                    r##"<path d="M11 29 L9.5 36.5 L18 53 L26.5 36.5 L25 29 Z" fill="url(#nib)" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<line x1="18" y1="39.5" x2="18" y2="52" stroke="#18181B" stroke-width="1.5" stroke-linecap="round"/>"##,
                    r##"<circle cx="18" cy="37.5" r="2.1" fill="{tip}" stroke="#18181B" stroke-width="1.2"/>"##,
                    r#"<path d="M15.4 47.8 L18 53 L20.6 47.8 Z" fill="{tip}"/>"#,
                    r##"<path d="M13 4 V21" stroke="#FFFFFF" stroke-opacity="0.35" stroke-width="1.5" stroke-linecap="round"/>"##,
                ),
                dark = dark,
                tip = tip,
            );
        }
        PenKind::Highlighter => {
            let nib_fill = fx.map_or(palette.bright.as_str(), |c| c.tip);
            svg.push_str(r#"<rect x="6" y="0" width="24" height="27" fill="url(#bar)"/>"#);
            append_barrel_effect_accents(&mut svg, rect, effect);
            let _ = write!(
                svg,
                concat!(
                    r##"<path d="M6 0 V27 H30 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M6 27 L11 38 H25 L30 27 Z" fill="#F8FAFC" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M13 38 H23 V48.5 L13 51.5 V38 Z" fill="{nib_fill}" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M10.5 4 V23" stroke="#FFFFFF" stroke-opacity="0.55" stroke-width="2" stroke-linecap="round"/>"##,
                ),
                nib_fill = nib_fill,
            );
        }
        PenKind::Brush => {
            svg.push_str(r#"<rect x="9" y="0" width="18" height="24" fill="url(#bar)"/>"#);
            append_barrel_effect_accents(&mut svg, rect, effect);
            let _ = write!(
                svg,
                concat!(
                    r##"<path d="M9 0 V24 H27 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<rect x="10.5" y="24" width="15" height="6" fill="{dark}" stroke="#18181B" stroke-width="1.5"/>"##,
                    r##"<path d="M12.5 30 C11 37.5 13 45.5 18 53 C23 45.5 25 37.5 23.5 30 Z" fill="#F8FAFC" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M14.3 43.2 C15.4 47.2 16.6 50.2 18 53 C19.4 50.2 20.6 47.2 21.7 43.2 C19.5 44.5 16.5 44.5 14.3 43.2 Z" fill="{tip}" stroke="#18181B" stroke-width="1.2" stroke-linejoin="round"/>"##,
                    r##"<path d="M13 4 V21" stroke="#FFFFFF" stroke-opacity="0.35" stroke-width="1.5" stroke-linecap="round"/>"##,
                ),
                dark = dark,
                tip = tip,
            );
        }
        PenKind::Calligraphy => {
            svg.push_str(r#"<rect x="9" y="0" width="18" height="24" fill="url(#bar)"/>"#);
            append_barrel_effect_accents(&mut svg, rect, effect);
            let _ = write!(
                svg,
                concat!(
                    r##"<path d="M9 0 V24 H27 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<rect x="10.5" y="24" width="15" height="5" fill="{dark}" stroke="#18181B" stroke-width="1.5"/>"##,
                    r##"<path d="M11.5 29 H24.5 L25.5 37 L22.5 49 L13.5 52.5 L10.5 37 Z" fill="url(#nib)" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<line x1="18" y1="38.5" x2="18" y2="50.5" stroke="#18181B" stroke-width="1.3" stroke-linecap="round"/>"##,
                    r##"<circle cx="18" cy="36.8" r="1.7" fill="#18181B"/>"##,
                    r#"<path d="M13.5 52.5 L22.5 49" stroke="{tip}" stroke-width="2.4" stroke-linecap="round"/>"#,
                    r##"<path d="M13 4 V21" stroke="#FFFFFF" stroke-opacity="0.35" stroke-width="1.5" stroke-linecap="round"/>"##,
                ),
                dark = dark,
                tip = tip,
            );
        }
        PenKind::Marker => {
            svg.push_str(r#"<rect x="9" y="0" width="18" height="25" fill="url(#bar)"/>"#);
            append_barrel_effect_accents(&mut svg, rect, effect);
            let _ = write!(
                svg,
                concat!(
                    r##"<rect x="9" y="18.5" width="18" height="3.2" fill="#F8FAFC" fill-opacity="0.9"/>"##,
                    r##"<path d="M9 0 V25 H27 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M9 25 H27 L24 35 H12 Z" fill="#E2E8F0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<rect x="14" y="35" width="8" height="8" fill="#CBD5E1" stroke="#18181B" stroke-width="1.5" stroke-linejoin="round"/>"##,
                    r##"<path d="M15.4 43 H20.6 V49.5 C20.6 51.2 19.4 52.5 18 52.5 C16.6 52.5 15.4 51.2 15.4 49.5 Z" fill="{tip}" stroke="#18181B" stroke-width="1.5" stroke-linejoin="round"/>"##,
                    r##"<path d="M13 3.5 V16" stroke="#FFFFFF" stroke-opacity="0.35" stroke-width="1.5" stroke-linecap="round"/>"##,
                ),
                tip = tip,
            );
        }
        PenKind::Pencil => {
            if effect.is_effect() {
                svg.push_str(r#"<rect x="9" y="0" width="18" height="28" fill="url(#bar)"/>"#);
                append_barrel_effect_accents(&mut svg, rect, effect);
                svg.push_str(concat!(
                    r##"<rect x="9" y="0" width="6" height="28" fill="#000000" fill-opacity="0.14"/>"##,
                    r##"<rect x="15" y="0" width="6" height="28" fill="#FFFFFF" fill-opacity="0.16"/>"##,
                    r##"<rect x="21" y="0" width="6" height="28" fill="#000000" fill-opacity="0.28"/>"##,
                ));
            } else {
                let _ = write!(
                    svg,
                    concat!(
                        r#"<rect x="9" y="0" width="6" height="28" fill="{}"/>"#,
                        r#"<rect x="15" y="0" width="6" height="28" fill="{}"/>"#,
                        r#"<rect x="21" y="0" width="6" height="28" fill="{}"/>"#,
                    ),
                    palette.base, palette.bright, palette.deep,
                );
            }
            let _ = write!(
                svg,
                concat!(
                    r##"<path d="M9 0 V28 H27 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r##"<path d="M9 28 Q12 31 15 28 Q18 31 21 28 Q24 31 27 28 L18 53 Z" fill="url(#wd)" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
                    r#"<path d="M15.1 45 L18 53 L20.9 45 Z" fill="{tip}"/>"#,
                ),
                tip = tip,
            );
        }
    }
    svg.push_str("</svg>");
    svg
}

/// Generates a standalone vector SVG for the eraser instrument in `style` and `length`.
#[must_use]
pub(crate) fn eraser_svg(style: PenIconStyle, length: PenIconLength) -> String {
    let full = match style {
        PenIconStyle::AtelierDarkEdge => atelier_eraser_svg(AtelierEdge::Dark),
        PenIconStyle::AtelierSoftEdge => atelier_eraser_svg(AtelierEdge::Soft),
        PenIconStyle::OneNoteClassic => classic_eraser_svg(),
    };
    apply_pen_length(full, style, length)
}

/// Returns the cached `data:image/svg+xml;base64,...` URI for the eraser instrument in `style`
/// and `length`.
#[must_use]
pub(crate) fn eraser_data_uri(style: PenIconStyle, length: PenIconLength) -> String {
    cached_uri(CacheKey::Eraser(style, length), || {
        eraser_svg(style, length)
    })
}

/// Generates the Atelier studio eraser SVG (`72x116`, brushed aluminum sleeve & pink rubber tip).
fn atelier_eraser_svg(edge: AtelierEdge) -> String {
    let mut svg = String::with_capacity(1800);
    svg.push_str(concat!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
        r#"<linearGradient id="alu" x1="15" y1="0" x2="57" y2="0" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#64748B"/>"##,
        r##"<stop offset="22%" stop-color="#CBD5E1"/>"##,
        r##"<stop offset="40%" stop-color="#F8FAFC"/>"##,
        r##"<stop offset="65%" stop-color="#CBD5E1"/>"##,
        r##"<stop offset="100%" stop-color="#475569"/>"##,
        r#"</linearGradient>"#,
        r#"<linearGradient id="band" x1="15" y1="54" x2="57" y2="54" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#CBD5E1"/>"##,
        r##"<stop offset="35%" stop-color="#FFFFFF"/>"##,
        r##"<stop offset="75%" stop-color="#E2E8F0"/>"##,
        r##"<stop offset="100%" stop-color="#94A3B8"/>"##,
        r#"</linearGradient>"#,
        r#"<linearGradient id="rub" x1="18" y1="74" x2="54" y2="108" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#FBCFE8"/>"##,
        r##"<stop offset="32%" stop-color="#F472B6"/>"##,
        r##"<stop offset="74%" stop-color="#EC4899"/>"##,
        r##"<stop offset="100%" stop-color="#BE185D"/>"##,
        r#"</linearGradient>"#,
        r#"<radialGradient id="sh" cx="0.5" cy="0.5" r="0.5">"#,
        r##"<stop offset="0%" stop-color="#9D174D" stop-opacity="0.28"/>"##,
        r##"<stop offset="100%" stop-color="#9D174D" stop-opacity="0"/>"##,
        r#"</radialGradient></defs>"#,
        r#"<ellipse cx="36" cy="111.5" rx="17.5" ry="2.8" fill="url(#sh)"/>"#,
        r#"<path d="M15 2 C15 0.9 16 0 17.2 0 H54.8 C56 0 57 0.9 57 2 V56 H15 V2 Z" fill="url(#alu)"/>"#,
        r##"<line x1="19" y1="42" x2="53" y2="42" stroke="#475569" stroke-opacity="0.32" stroke-width="1.25"/>"##,
        r##"<line x1="19" y1="46" x2="53" y2="46" stroke="#475569" stroke-opacity="0.32" stroke-width="1.25"/>"##,
        r##"<line x1="19" y1="50" x2="53" y2="50" stroke="#475569" stroke-opacity="0.32" stroke-width="1.25"/>"##,
        r#"<rect x="15" y="56" width="42" height="19" fill="url(#band)"/>"#,
        r#"<path d="M18 75 H54 V98.5 C54 104 49.4 108 43.2 108 H28.8 C22.6 108 18 104 18 98.5 V75 Z" fill="url(#rub)"/>"#,
        r##"<path d="M23.5 79 V97.5 C23.5 100.5 25.8 102.5 28.5 103" stroke="#FFFFFF" stroke-opacity="0.48" stroke-width="2.6" stroke-linecap="round"/>"##,
    ));
    append_seam_lines(
        &mut svg,
        edge,
        &[(15.0, 56.0, 57.0), (15.0, 75.0, 57.0)],
        true,
    );
    append_atelier_contour(
        &mut svg,
        edge,
        "M15 1.2 V75 H18 V98.5 C18 104 22.6 108 28.8 108 H43.2 C49.4 108 54 104 54 98.5 V75 H57 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the classic flat OneNote eraser SVG (`36x56`).
fn classic_eraser_svg() -> String {
    concat!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="36" height="56" viewBox="0 0 36 56" fill="none"><defs>"#,
        r#"<linearGradient id="body" x1="8" y1="0" x2="28" y2="0" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#9CA3AF"/>"##,
        r##"<stop offset="35%" stop-color="#D1D5DB"/>"##,
        r##"<stop offset="100%" stop-color="#6B7280"/>"##,
        r#"</linearGradient>"#,
        r#"<linearGradient id="tip" x1="10" y1="40" x2="26" y2="52" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#F9A8D4"/>"##,
        r##"<stop offset="55%" stop-color="#F472B6"/>"##,
        r##"<stop offset="100%" stop-color="#DB2777"/>"##,
        r#"</linearGradient></defs>"#,
        r#"<rect x="8" y="0" width="20" height="28" fill="url(#body)"/>"#,
        r##"<path d="M8 0 V28 H28 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
        r##"<rect x="8" y="28" width="20" height="10" fill="#F8FAFC" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
        r##"<path d="M10 38 H26 V46.5 C26 49.5 23.8 51.5 20.8 51.5 H15.2 C12.2 51.5 10 49.5 10 46.5 V38 Z" fill="url(#tip)" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
        r##"<path d="M13 41 V46.5" stroke="#FFFFFF" stroke-opacity="0.5" stroke-width="1.4" stroke-linecap="round"/>"##,
        r#"</svg>"#,
    )
    .to_owned()
}

/// Generates a standalone vector SVG for the optical laser pointer in `style`, `color`, and
/// `length`.
#[must_use]
pub(crate) fn laser_svg(style: PenIconStyle, color: u32, length: PenIconLength) -> String {
    let palette = BarrelPalette::from_rgb(color);
    let full = match style {
        PenIconStyle::AtelierDarkEdge => atelier_laser_svg(AtelierEdge::Dark, &palette),
        PenIconStyle::AtelierSoftEdge => atelier_laser_svg(AtelierEdge::Soft, &palette),
        PenIconStyle::OneNoteClassic => classic_laser_svg(&palette),
    };
    apply_pen_length(full, style, length)
}

/// Returns the cached `data:image/svg+xml;base64,...` URI for the laser pointer.
#[must_use]
pub(crate) fn laser_data_uri(style: PenIconStyle, color: u32, length: PenIconLength) -> String {
    let rgb = color & 0x00ff_ffff;
    cached_uri(CacheKey::Laser(style, rgb, length), || {
        laser_svg(style, rgb, length)
    })
}

/// Generates the Atelier optical laser pointer SVG (`72x116`, dynamic emitter color & beam).
fn atelier_laser_svg(edge: AtelierEdge, palette: &BarrelPalette) -> String {
    let mut svg = String::with_capacity(2000);
    svg.push_str(concat!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" height="116" viewBox="0 0 72 116" fill="none"><defs>"#,
        r#"<linearGradient id="bar" x1="18.5" y1="0" x2="53.5" y2="0" gradientUnits="userSpaceOnUse">"#,
        r##"<stop offset="0%" stop-color="#94A3B8"/>"##,
        r##"<stop offset="22%" stop-color="#F1F5F9"/>"##,
        r##"<stop offset="40%" stop-color="#FFFFFF"/>"##,
        r##"<stop offset="68%" stop-color="#E2E8F0"/>"##,
        r##"<stop offset="100%" stop-color="#64748B"/>"##,
        r#"</linearGradient>"#,
    ));
    let _ = write!(
        svg,
        concat!(
            r#"<linearGradient id="cap" x1="18.5" y1="68" x2="53.5" y2="80" gradientUnits="userSpaceOnUse">"#,
            r#"<stop offset="0%" stop-color="{dark}"/>"#,
            r#"<stop offset="30%" stop-color="{bright}"/>"#,
            r#"<stop offset="50%" stop-color="{spec}"/>"#,
            r#"<stop offset="78%" stop-color="{tip}"/>"#,
            r#"<stop offset="100%" stop-color="{deep}"/>"#,
            r#"</linearGradient>"#,
            r#"<radialGradient id="halo" cx="0.5" cy="0.5" r="0.5">"#,
            r##"<stop offset="0%" stop-color="#FFFFFF" stop-opacity="1"/>"##,
            r#"<stop offset="22%" stop-color="{bright}" stop-opacity="0.92"/>"#,
            r#"<stop offset="52%" stop-color="{tip}" stop-opacity="0.38"/>"#,
            r#"<stop offset="100%" stop-color="{tip}" stop-opacity="0"/>"#,
            r#"</radialGradient></defs>"#,
            r#"<path d="M18.5 2 C18.5 0.9 19.4 0 20.5 0 H51.5 C52.6 0 53.5 0.9 53.5 2 V68 H18.5 V2 Z" fill="url(#bar)"/>"#,
            r##"<rect x="18.5" y="64.5" width="35" height="4" fill="#94A3B8" fill-opacity="0.55"/>"##,
        ),
        dark = palette.dark,
        bright = palette.bright,
        spec = palette.spec,
        tip = palette.tip,
        deep = palette.deep,
    );
    match edge {
        AtelierEdge::Dark => {
            let _ = write!(
                svg,
                r##"<circle cx="36" cy="44" r="7.2" fill="{}" stroke="#0F172A" stroke-width="1.8"/>"##,
                palette.tip,
            );
        }
        AtelierEdge::Soft => {
            let _ = write!(
                svg,
                r##"<circle cx="36" cy="44" r="8.0" fill="#CBD5E1"/><circle cx="36" cy="44" r="6.8" fill="{}"/>"##,
                palette.tip,
            );
        }
    }
    let _ = write!(
        svg,
        concat!(
            r#"<circle cx="34" cy="41.8" r="2.2" fill="{glow}" fill-opacity="0.85"/>"#,
            r#"<path d="M18.5 68 H53.5 V75 C53.5 78.6 50.4 81.2 46.5 81.2 H25.5 C21.6 81.2 18.5 78.6 18.5 75 V68 Z" fill="url(#cap)"/>"#,
            r#"<circle cx="36" cy="103" r="13" fill="url(#halo)"/>"#,
            r#"<line x1="36" y1="81.2" x2="36" y2="103" stroke="{bright}" stroke-opacity="0.35" stroke-width="6.5" stroke-linecap="round"/>"#,
            r#"<line x1="36" y1="81.2" x2="36" y2="103" stroke="{tip}" stroke-width="2.6" stroke-linecap="round"/>"#,
            r##"<line x1="36" y1="81.2" x2="36" y2="102" stroke="#FFFFFF" stroke-opacity="0.72" stroke-width="0.95" stroke-linecap="round"/>"##,
            r#"<circle cx="36" cy="103" r="3.6" fill="{tip}"/>"#,
            r##"<circle cx="36" cy="103" r="1.5" fill="#FFFFFF"/>"##,
        ),
        glow = palette.tip_glow,
        bright = palette.bright,
        tip = palette.tip,
    );
    append_seam_lines(&mut svg, edge, &[(18.5, 68.0, 53.5)], false);
    append_atelier_contour(
        &mut svg,
        edge,
        "M18.5 1.2 V75 C18.5 78.6 21.6 81.2 25.5 81.2 H46.5 C50.4 81.2 53.5 78.6 53.5 75 V1.2",
    );
    svg.push_str("</svg>");
    svg
}

/// Generates the classic flat OneNote laser pointer SVG (`36x56`, dynamic beam color).
fn classic_laser_svg(palette: &BarrelPalette) -> String {
    let mut svg = String::with_capacity(1100);
    let _ = write!(
        svg,
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="36" height="56" viewBox="0 0 36 56" fill="none"><defs>"#,
            r#"<linearGradient id="bar" x1="9" y1="0" x2="27" y2="0" gradientUnits="userSpaceOnUse">"#,
            r##"<stop offset="0%" stop-color="#E2E8F0"/>"##,
            r##"<stop offset="35%" stop-color="#FFFFFF"/>"##,
            r##"<stop offset="100%" stop-color="#CBD5E1"/>"##,
            r#"</linearGradient>"#,
            r#"<radialGradient id="glow" cx="0.5" cy="0.5" r="0.5">"#,
            r#"<stop offset="0%" stop-color="{bright}" stop-opacity="0.95"/>"#,
            r#"<stop offset="50%" stop-color="{tip}" stop-opacity="0.35"/>"#,
            r#"<stop offset="100%" stop-color="{tip}" stop-opacity="0"/>"#,
            r#"</radialGradient></defs>"#,
            r#"<rect x="9" y="0" width="18" height="34" fill="url(#bar)"/>"#,
            r##"<path d="M9 0 V34 H27 V0" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r##"<circle cx="18" cy="22" r="4.2" fill="{bright}" stroke="#18181B" stroke-width="1.5"/>"##,
            r##"<path d="M9 34 H27 V37.5 C27 39.2 25.6 40.5 23.8 40.5 H12.2 C10.4 40.5 9 39.2 9 37.5 V34 Z" fill="{bright}" stroke="#18181B" stroke-width="1.6" stroke-linejoin="round"/>"##,
            r#"<circle cx="18" cy="50" r="6" fill="url(#glow)"/>"#,
            r#"<line x1="18" y1="40.5" x2="18" y2="49.5" stroke="{tip}" stroke-width="2" stroke-linecap="round"/>"#,
            r#"<circle cx="18" cy="50" r="2.4" fill="{tip}"/></svg>"#,
        ),
        bright = palette.bright,
        tip = palette.tip,
    );
    svg
}

/// Returns the cached `28x28` circular SVG swatch data URI for `effect`.
#[must_use]
pub(crate) fn effect_swatch_data_uri(effect: InkEffect) -> String {
    cached_uri(CacheKey::EffectSwatch(effect), || effect_swatch_svg(effect))
}

/// Generates a `28x28` circular SVG swatch showcasing `effect`'s gradient and sparkle accents.
fn effect_swatch_svg(effect: InkEffect) -> String {
    let mut svg = String::with_capacity(900);
    svg.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="28" height="28" viewBox="0 0 28 28" fill="none"><defs>"#,
    );
    let fallback = BarrelPalette::from_rgb(0x2563eb);
    append_barrel_gradient_defs(
        &mut svg,
        "sw",
        BarrelRect {
            x: 1.5,
            w: 25.0,
            h: 25.0,
        },
        &fallback,
        effect,
    );
    svg.push_str(r#"<clipPath id="c"><circle cx="14" cy="14" r="12.2"/></clipPath></defs>"#);
    svg.push_str(r#"<circle cx="14" cy="14" r="12.2" fill="url(#sw)"/>"#);
    svg.push_str(r#"<g clip-path="url(#c)">"#);
    match effect {
        InkEffect::Solid => {
            svg.push_str(
                r##"<ellipse cx="10.5" cy="9.5" rx="5.5" ry="3.2" fill="#FFFFFF" fill-opacity="0.28"/>"##,
            );
        }
        InkEffect::CosmicNebula => {
            svg.push_str(concat!(
                r#"<circle cx="14" cy="14" r="12.2" fill="url(#neb)"/>"#,
                r##"<path d="M16.5 6.8 L17.4 9.5 L20.1 10.4 L17.4 11.3 L16.5 14 L15.6 11.3 L12.9 10.4 L15.6 9.5 Z" fill="#FFFFFF"/>"##,
                r##"<circle cx="8.5" cy="9.5" r="1.15" fill="#FDE68A"/>"##,
                r##"<circle cx="19.5" cy="17.5" r="1.2" fill="#E0F2FE"/>"##,
                r##"<circle cx="10.2" cy="19.2" r="1.0" fill="#99F6E4"/>"##,
                r##"<circle cx="14.2" cy="16.4" r="0.85" fill="#F0ABFC"/>"##,
            ));
        }
        InkEffect::PrismaticAurora => {
            svg.push_str(concat!(
                r##"<path d="M2 10.5 Q14 16.5 26 10.8 M2 17.5 Q14 23 26 17.8" stroke="#FFFFFF" stroke-opacity="0.38" stroke-width="1.8" fill="none"/>"##,
                r##"<path d="M17.5 6.5 L18.2 8.4 L20.1 9.1 L18.2 9.8 L17.5 11.7 L16.8 9.8 L14.9 9.1 L16.8 8.4 Z" fill="#FFFFFF" fill-opacity="0.92"/>"##,
            ));
        }
        InkEffect::MoltenLava => {
            svg.push_str(concat!(
                r##"<path d="M3 10.5 C9 14.5 17 8.5 25 14 M3 18.5 C10 15 16 21 25 17.5" stroke="#FEF08A" stroke-opacity="0.62" stroke-width="1.65" stroke-linecap="round" fill="none"/>"##,
                r##"<circle cx="18.8" cy="9.2" r="1.1" fill="#FEF08A"/>"##,
            ));
        }
        InkEffect::DeepOcean => {
            svg.push_str(concat!(
                r##"<path d="M2 11.5 Q8 8.5 14 11.5 Q20 14.5 26 11.5 M2 17.5 Q8 14.5 14 17.5 Q20 20.5 26 17.5" stroke="#FFFFFF" stroke-opacity="0.46" stroke-width="1.5" fill="none"/>"##,
                r##"<circle cx="18.2" cy="8.6" r="1.0" fill="#CCFBF1"/>"##,
            ));
        }
        InkEffect::BrushedGold => {
            svg.push_str(concat!(
                r##"<line x1="2" y1="9.5" x2="26" y2="9.5" stroke="#FEF9C3" stroke-opacity="0.48" stroke-width="0.9"/>"##,
                r##"<line x1="2" y1="18.5" x2="26" y2="18.5" stroke="#78350F" stroke-opacity="0.28" stroke-width="0.9"/>"##,
                r##"<path d="M17.2 6.8 L18.0 9.0 L20.2 9.8 L18.0 10.6 L17.2 12.8 L16.4 10.6 L14.2 9.8 L16.4 9.0 Z" fill="#FFFFFF" fill-opacity="0.92"/>"##,
            ));
        }
        InkEffect::SatinRoseGold => {
            svg.push_str(concat!(
                r##"<line x1="2" y1="9.5" x2="26" y2="9.5" stroke="#FFF1F2" stroke-opacity="0.52" stroke-width="0.9"/>"##,
                r##"<line x1="2" y1="18.5" x2="26" y2="18.5" stroke="#881337" stroke-opacity="0.26" stroke-width="0.9"/>"##,
                r##"<path d="M17.2 6.8 L18.0 9.0 L20.2 9.8 L18.0 10.6 L17.2 12.8 L16.4 10.6 L14.2 9.8 L16.4 9.0 Z" fill="#FFFFFF" fill-opacity="0.92"/>"##,
            ));
        }
    }
    svg.push_str(concat!(
        r##"<path d="M6.2 9.4 A9.2 9.2 0 0 1 13.8 4.8" stroke="#FFFFFF" stroke-opacity="0.52" stroke-width="1.4" stroke-linecap="round"/>"##,
        r#"</g>"#,
        r##"<circle cx="14" cy="14" r="12.2" stroke="#0F172A" stroke-opacity="0.24" stroke-width="1"/>"##,
        r#"</svg>"#,
    ));
    svg
}

/// Returns the cached `data:image/svg+xml;base64,...` URI for an `+ Add` menu duo-tone nib icon.
#[must_use]
pub(crate) fn add_menu_icon_uri(icon: AddMenuIcon) -> String {
    cached_uri(CacheKey::AddMenu(icon), || {
        add_menu_icon_svg(icon).to_owned()
    })
}

/// Static duo-tone `24x24` SVG markup for each [`AddMenuIcon`].
const fn add_menu_icon_svg(icon: AddMenuIcon) -> &'static str {
    match icon {
        AddMenuIcon::Ballpoint => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M3 8.5 H11.5 V15.5 H3 Z" fill="#DBEAFE" stroke="#1D4ED8" stroke-width="1.5"/><path d="M11.5 8.5 L19 11.2 V12.8 L11.5 15.5 Z" fill="#F8FAFC" stroke="#334155" stroke-width="1.5" stroke-linejoin="round"/><circle cx="20.2" cy="12" r="1.3" fill="#2563EB"/></svg>"##
        }
        AddMenuIcon::Highlighter => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M3 7.5 H11 V16.5 H3 Z" fill="#FEF08A" stroke="#CA8A04" stroke-width="1.5"/><path d="M11 7.5 L15 9.5 V14.5 L11 16.5 Z" fill="#F8FAFC" stroke="#475569" stroke-width="1.4" stroke-linejoin="round"/><path d="M15 9.8 H20.5 L19 14.5 H15 Z" fill="#FACC15" stroke="#A16207" stroke-width="1.4" stroke-linejoin="round"/></svg>"##
        }
        AddMenuIcon::Fountain => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M3 8.5 H8.5 V15.5 H3 Z" fill="#DBEAFE" stroke="#1E3A8A" stroke-width="1.5"/><path d="M8.5 9.4 L13 7.8 L21.2 12 L13 16.2 L8.5 14.6 Z" fill="#FEF08A" stroke="#A16207" stroke-width="1.4" stroke-linejoin="round"/><line x1="14.5" y1="12" x2="21" y2="12" stroke="#1E293B" stroke-width="1.3"/><circle cx="13.2" cy="12" r="1.2" fill="#1E293B"/></svg>"##
        }
        AddMenuIcon::Calligraphy => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M3 8.5 H9 V15.5 H3 Z" fill="#FFEDD5" stroke="#9A3412" stroke-width="1.5"/><path d="M9 9 L19.5 9.5 L17.5 15 L9 15 Z" fill="#FED7AA" stroke="#9A3412" stroke-width="1.4" stroke-linejoin="round"/><line x1="13" y1="12" x2="18.5" y2="12" stroke="#7C2D12" stroke-width="1.3"/></svg>"##
        }
        AddMenuIcon::Brush => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M3 8.5 H9.5 V15.5 H3 Z" fill="#D1FAE5" stroke="#047857" stroke-width="1.5"/><path d="M9.5 9.5 C14.5 8.2 18.2 10 21.5 12 C18.2 14 14.5 15.8 9.5 14.5 Z" fill="#34D399" stroke="#065F46" stroke-width="1.4" stroke-linejoin="round"/></svg>"##
        }
        AddMenuIcon::Marker => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M3 8.5 H11 V15.5 H3 Z" fill="#E0E7FF" stroke="#4338CA" stroke-width="1.5"/><path d="M11 8.5 L15.5 10 V14 L11 15.5 Z" fill="#E2E8F0" stroke="#475569" stroke-width="1.4"/><rect x="15.5" y="10.8" width="4.8" height="2.4" rx="1.2" fill="#4338CA"/></svg>"##
        }
        AddMenuIcon::Pencil => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><path d="M3 8.5 H13.5 V15.5 H3 Z" fill="#E2E8F0" stroke="#334155" stroke-width="1.5"/><path d="M13.5 8.5 L21 12 L13.5 15.5 Z" fill="#FDE68A" stroke="#92400E" stroke-width="1.4" stroke-linejoin="round"/><path d="M18.2 10.7 L21 12 L18.2 13.3 Z" fill="#1E293B"/></svg>"##
        }
        AddMenuIcon::Laser => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><rect x="2.5" y="8" width="11.5" height="8" rx="1.8" fill="#F1F5F9" stroke="#475569" stroke-width="1.4"/><circle cx="8.2" cy="12" r="1.8" fill="#DC2626"/><line x1="15.5" y1="12" x2="21.5" y2="12" stroke="#EF4444" stroke-width="2" stroke-linecap="round"/><circle cx="21" cy="12" r="1.5" fill="#DC2626"/></svg>"##
        }
    }
}

/// Returns the cached `data:image/svg+xml;base64,...` URI for a monochrome tintable shape/ribbon icon.
#[must_use]
pub(crate) fn shape_icon_uri(icon: ShapeMenuIcon) -> String {
    cached_uri(CacheKey::Shape(icon), || shape_icon_svg(icon).to_owned())
}

/// Pure-vector monochrome `#000000` SVGs designed for runtime theme tinting via `.tint_color(...)`.
const fn shape_icon_svg(icon: ShapeMenuIcon) -> &'static str {
    match icon {
        ShapeMenuIcon::Line => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round"><line x1="4" y1="4" x2="20" y2="20"/></svg>"##
        }
        ShapeMenuIcon::Arrow => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="4" x2="19.5" y2="19.5"/><polyline points="14,19.5 19.5,19.5 19.5,14"/></svg>"##
        }
        ShapeMenuIcon::DoubleArrow => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><line x1="4.5" y1="4.5" x2="19.5" y2="19.5"/><polyline points="10,4.5 4.5,4.5 4.5,10"/><polyline points="14,19.5 19.5,19.5 19.5,14"/></svg>"##
        }
        ShapeMenuIcon::ElbowLine => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="4,5.5 18.5,5.5 18.5,20"/></svg>"##
        }
        ShapeMenuIcon::ElbowArrow => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="4,5.5 17.5,5.5 17.5,19.5"/><polyline points="14,16 17.5,19.5 21,16"/></svg>"##
        }
        ShapeMenuIcon::ElbowDoubleArrow => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="4.5,6.5 17.5,6.5 17.5,19.5"/><polyline points="8,3 4.5,6.5 8,10"/><polyline points="14,16 17.5,19.5 21,16"/></svg>"##
        }
        ShapeMenuIcon::Rectangle => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linejoin="round"><rect x="3" y="6" width="18" height="12" rx="0.8"/></svg>"##
        }
        ShapeMenuIcon::Ellipse => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8"><ellipse cx="12" cy="12" rx="9" ry="6.2"/></svg>"##
        }
        ShapeMenuIcon::Parallelogram => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linejoin="round"><polygon points="7.5,5.5 20.5,5.5 16.5,18.5 3.5,18.5"/></svg>"##
        }
        ShapeMenuIcon::Triangle => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linejoin="round"><polygon points="12,4.5 20.5,19 3.5,19"/></svg>"##
        }
        ShapeMenuIcon::Diamond => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.8" stroke-linejoin="round"><polygon points="12,3.5 20.5,12 12,20.5 3.5,12"/></svg>"##
        }
        ShapeMenuIcon::Graph2DQuad1 => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-linecap="round" stroke-linejoin="round"><path d="M8.5 4.5 V16.5 H20.5" stroke-width="1.8"/><path d="M2.5 4.8 L4.3 7.5 L6.1 4.8 M4.3 7.5 V10.2" stroke-width="1.45"/><path d="M15.4 18.6 L18.8 22.4 M18.8 18.6 L15.4 22.4" stroke-width="1.45"/></svg>"##
        }
        ShapeMenuIcon::Graph2DQuad4 => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3.5 V20.5 M3.5 12 H20.5" stroke-width="1.8"/><path d="M5.0 4.6 L6.8 7.2 L8.6 4.6 M6.8 7.2 V9.7" stroke-width="1.45"/><path d="M15.8 15.4 L19.2 19.2 M19.2 15.4 L15.8 19.2" stroke-width="1.45"/></svg>"##
        }
        ShapeMenuIcon::Graph3D => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4 V14 H20.5 M11 14 L4.5 20.5" stroke-width="1.8"/><path d="M4.8 4.8 L6.5 7.2 L8.2 4.8 M6.5 7.2 V9.5" stroke-width="1.4"/><path d="M10.4 17.5 H13.6 L10.4 21.5 H13.6" stroke-width="1.4"/><path d="M16.8 17.5 L20.0 21.5 M20.0 17.5 L16.8 21.5" stroke-width="1.4"/></svg>"##
        }
        ShapeMenuIcon::LockDrawingMode => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M8.2 11.5 H4.3 C3.86 11.5 3.5 11.14 3.5 10.7 V4.8 C3.5 4.36 3.86 4 4.3 4 H10.2 C10.64 4 11 4.36 11 4.8 V8.5"/><path d="M13 16 H9 C8.56 16 8.2 15.64 8.2 15.2 V9.3 C8.2 8.86 8.56 8.5 9 8.5 H14.9 C15.34 8.5 15.7 8.86 15.7 9.3 V13"/><rect x="13" y="13" width="7.5" height="7.5" rx="0.8"/></svg>"##
        }
        ShapeMenuIcon::SnapToGrid => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="3.5" width="17" height="17" rx="1.5"/><line x1="7.5" y1="3.5" x2="7.5" y2="20.5" stroke-opacity="0.40"/><line x1="16.5" y1="3.5" x2="16.5" y2="20.5" stroke-opacity="0.40"/><line x1="3.5" y1="7.5" x2="20.5" y2="7.5" stroke-opacity="0.40"/><line x1="3.5" y1="16.5" x2="20.5" y2="16.5" stroke-opacity="0.40"/><polyline points="11,9.5 14.5,12 11,14.5" stroke-width="2.1"/></svg>"##
        }
        ShapeMenuIcon::ShapesTrigger => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" fill="none"><rect x="4.5" y="4.5" width="14.5" height="14.5" rx="1.5" fill="#000000" fill-opacity="0.14" stroke="#000000" stroke-width="1.9"/><circle cx="19.5" cy="19.5" r="8" fill="#000000" fill-opacity="0.08" stroke="#000000" stroke-width="1.9"/></svg>"##
        }
        ShapeMenuIcon::AutoShapes => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" fill="none"><path d="M5 7 H21 M7 4.5 V15 M18 4.5 V10" stroke="#000000" stroke-opacity="0.55" stroke-width="1.7" stroke-linecap="round"/><rect x="13" y="11.5" width="14.5" height="14.5" rx="1.5" fill="#000000" fill-opacity="0.14" stroke="#000000" stroke-width="1.8"/><path d="M9 14 L10.3 17.2 L13.5 18.5 L10.3 19.8 L9 23 L7.7 19.8 L4.5 18.5 L7.7 17.2 Z" fill="#000000"/><path d="M15.5 21.5 L16.3 23.4 L18.2 24.2 L16.3 25 L15.5 26.9 L14.7 25 L12.8 24.2 L14.7 23.4 Z" fill="#000000"/></svg>"##
        }
        ShapeMenuIcon::PanningHand => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12.5 15 V7.5 A1.5 1.5 0 0 1 15.5 7.5 V14.5"/><path d="M15.5 14 V6 A1.5 1.5 0 0 1 18.5 6 V14.5"/><path d="M18.5 14.5 V7.5 A1.5 1.5 0 0 1 21.5 7.5 V15.5"/><path d="M21.5 15 V10.5 A1.5 1.5 0 0 1 24.5 10.5 V19.5 C24.5 24 21 27 16.5 27 H15 C11.5 27 9.5 24.5 8 21 L5.8 16.5 A1.6 1.6 0 0 1 8.6 14.8 L12.5 18.5 V15"/></svg>"##
        }
        ShapeMenuIcon::Ruler => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" fill="none" stroke="#000000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M22.8 4.2 L27.8 9.2 L9.2 27.8 L4.2 22.8 Z" fill="#000000" fill-opacity="0.10"/><line x1="19.5" y1="7.5" x2="22" y2="10"/><line x1="16.5" y1="10.5" x2="18.3" y2="12.3"/><line x1="13.5" y1="13.5" x2="16" y2="16"/><line x1="10.5" y1="16.5" x2="12.3" y2="18.3"/><line x1="7.5" y1="19.5" x2="10" y2="22"/></svg>"##
        }
        ShapeMenuIcon::InkToText => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" fill="none" stroke="#000000" stroke-linecap="round" stroke-linejoin="round"><path d="M16.5 8.5 C16.5 6.8 15 6 13.5 6.5 C11.5 7.2 10.5 10 11 12.2 C11.5 14 13.5 14 15.2 12.2 L16.5 8.5 V13.5 C16.5 14.3 17.5 14.3 18 13.5" stroke-opacity="0.65" stroke-width="1.7"/><path d="M8.5 11.5 C5 14.5 5.5 21 11.5 22.5" stroke-width="1.8"/><path d="M9.5 19.8 L12.2 22.7 L8.8 24.6" stroke-width="1.8"/><path d="M17.4 18.4 C18.4 17.2 20.1 16.8 21.6 17.2 C23.1 17.6 23.8 18.7 23.8 20.3 V25.2 M23.8 21.0 H20.2 C18.2 21.0 17.0 21.9 17.0 23.2 C17.0 24.5 18.1 25.3 19.8 25.3 C21.5 25.3 22.9 24.5 23.8 23.3" stroke-width="1.9"/></svg>"##
        }
        ShapeMenuIcon::InkToMath => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" fill="none" stroke="#000000" stroke-linecap="round" stroke-linejoin="round"><path d="M12 7.5 H22 M15 7.5 C14.5 11 13.8 13.5 13 15 M19.5 7.5 C19.2 11 19.5 13.8 20.5 14.5" stroke-opacity="0.65" stroke-width="1.7"/><path d="M8.5 12 C5 15 5.5 21.5 11.5 23" stroke-width="1.8"/><path d="M9.5 20.3 L12.2 23.2 L8.8 25.1" stroke-width="1.8"/><path d="M15.8 18.2 C16.6 17.2 17.6 17.0 19.0 17.0 H25.2 M18.6 17.2 C18.4 20.5 17.8 23.4 16.8 25.4 M22.8 17.2 V23.6 C22.8 24.8 23.4 25.4 24.3 25.4 C24.9 25.4 25.3 25.1 25.6 24.7" stroke-width="1.9"/></svg>"##
        }
    }
}

/// Builds a non-tinted full-color NSH image element at `width` x `height` points.
fn color_icon_element(uri: String, width: f32, height: f32) -> AnyElement {
    image(uri)
        .w(px(width))
        .h(px(height))
        .flex_shrink(0.0)
        .object_fit(ResizeMode::Contain)
        .accessibility_elements_hidden(true)
        .into_element()
}

/// Renders a full-color pen icon element in `style`, `kind`, `color`, `effect`, and `length`.
#[must_use]
pub(crate) fn pen_icon_element(
    style: PenIconStyle,
    kind: PenKind,
    color: u32,
    effect: InkEffect,
    length: PenIconLength,
    width: f32,
    height: f32,
) -> AnyElement {
    color_icon_element(
        pen_data_uri(style, kind, color, effect, length),
        width,
        height,
    )
}

/// Renders a full-color eraser icon element in `style` and `length`.
#[must_use]
pub(crate) fn eraser_icon_element(
    style: PenIconStyle,
    length: PenIconLength,
    width: f32,
    height: f32,
) -> AnyElement {
    color_icon_element(eraser_data_uri(style, length), width, height)
}

/// Renders a full-color laser pointer icon element in `style`, `color`, and `length`.
#[must_use]
pub(crate) fn laser_icon_element(
    style: PenIconStyle,
    color: u32,
    length: PenIconLength,
    width: f32,
    height: f32,
) -> AnyElement {
    color_icon_element(laser_data_uri(style, color, length), width, height)
}

/// Renders a duo-tone `+ Add` menu nib icon element at `width` x `height` points.
#[must_use]
pub(crate) fn add_menu_icon_element(icon: AddMenuIcon, width: f32, height: f32) -> AnyElement {
    color_icon_element(add_menu_icon_uri(icon), width, height)
}

/// Renders a theme-tinted monochrome shape, graph, or Write ribbon icon element at `size` square.
#[must_use]
pub(crate) fn shape_icon_element(
    icon: ShapeMenuIcon,
    size: f32,
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> AnyElement {
    image(shape_icon_uri(icon))
        .w(px(size))
        .h(px(size))
        .flex_shrink(0.0)
        .object_fit(ResizeMode::Contain)
        .tint_color(color)
        .accessibility_elements_hidden(true)
        .into_element()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    const ALL_ADD_MENU_ICONS: [AddMenuIcon; 8] = [
        AddMenuIcon::Ballpoint,
        AddMenuIcon::Highlighter,
        AddMenuIcon::Fountain,
        AddMenuIcon::Calligraphy,
        AddMenuIcon::Brush,
        AddMenuIcon::Marker,
        AddMenuIcon::Pencil,
        AddMenuIcon::Laser,
    ];

    const ALL_SHAPE_MENU_ICONS: [ShapeMenuIcon; 22] = [
        ShapeMenuIcon::Line,
        ShapeMenuIcon::Arrow,
        ShapeMenuIcon::DoubleArrow,
        ShapeMenuIcon::ElbowLine,
        ShapeMenuIcon::ElbowArrow,
        ShapeMenuIcon::ElbowDoubleArrow,
        ShapeMenuIcon::Rectangle,
        ShapeMenuIcon::Ellipse,
        ShapeMenuIcon::Parallelogram,
        ShapeMenuIcon::Triangle,
        ShapeMenuIcon::Diamond,
        ShapeMenuIcon::Graph2DQuad1,
        ShapeMenuIcon::Graph2DQuad4,
        ShapeMenuIcon::Graph3D,
        ShapeMenuIcon::LockDrawingMode,
        ShapeMenuIcon::SnapToGrid,
        ShapeMenuIcon::ShapesTrigger,
        ShapeMenuIcon::AutoShapes,
        ShapeMenuIcon::PanningHand,
        ShapeMenuIcon::Ruler,
        ShapeMenuIcon::InkToText,
        ShapeMenuIcon::InkToMath,
    ];

    fn assert_valid_svg(svg: &str, label: &str) {
        assert!(
            svg.starts_with("<svg ") && svg.ends_with("</svg>"),
            "malformed SVG wrapper for {label}"
        );
        assert!(
            !svg.contains("currentColor"),
            "SVG must not contain currentColor for {label}"
        );
        assert!(
            !svg.contains("<text"),
            "SVG must not depend on <text> fonts for {label}"
        );
        assert!(
            !svg.contains('\u{2014}'),
            "SVG must not contain em dash for {label}"
        );
        let raster = nsh_core::svg::rasterize(svg.as_bytes(), 48)
            .unwrap_or_else(|err| panic!("failed to rasterize {label}: {err}"));
        assert!(
            raster.width > 0 && raster.height > 0,
            "empty bounds for {label}"
        );
        assert!(
            raster.pixels.iter().skip(3).step_by(4).any(|&a| a > 128),
            "rasterized SVG produced blank output for {label}"
        );
    }

    fn decode_data_uri(uri: &str, label: &str) -> String {
        assert!(
            uri.starts_with(SVG_DATA_URI_PREFIX),
            "missing SVG data URI prefix for {label}"
        );
        let encoded = &uri[SVG_DATA_URI_PREFIX.len()..];
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap_or_else(|err| panic!("invalid base64 for {label}: {err}"));
        String::from_utf8(bytes).unwrap_or_else(|err| panic!("non-UTF-8 SVG for {label}: {err}"))
    }

    #[test]
    fn pen_icon_style_default_and_parse_round_trip() {
        assert_eq!(PenIconStyle::default(), PenIconStyle::AtelierDarkEdge);
        assert_eq!(PenIconStyle::parse(None), PenIconStyle::AtelierDarkEdge);
        assert_eq!(
            PenIconStyle::parse(Some("unknown")),
            PenIconStyle::AtelierDarkEdge
        );

        for style in PenIconStyle::ALL {
            assert_eq!(
                PenIconStyle::parse(style.setting_value()),
                style,
                "round-trip failed for {style:?}"
            );
            assert!(style.label_key().starts_with("settings.pen_icon_style."));
        }

        for alias in ["atelier_soft", "SOFT", " plate1 "] {
            assert_eq!(
                PenIconStyle::parse(Some(alias)),
                PenIconStyle::AtelierSoftEdge
            );
        }
        for alias in ["classic", "OneNote", "flat", "v1"] {
            assert_eq!(
                PenIconStyle::parse(Some(alias)),
                PenIconStyle::OneNoteClassic
            );
        }

        let mut settings = Settings::default();
        assert_eq!(
            PenIconStyle::from_settings(&settings),
            PenIconStyle::AtelierDarkEdge
        );
        settings.set_text(
            PEN_ICON_STYLE_KEY,
            PenIconStyle::AtelierSoftEdge.setting_value(),
        );
        assert_eq!(
            PenIconStyle::from_settings(&settings),
            PenIconStyle::AtelierSoftEdge
        );
        settings.set_text(
            PEN_ICON_STYLE_KEY,
            PenIconStyle::OneNoteClassic.setting_value(),
        );
        assert_eq!(
            PenIconStyle::from_settings(&settings),
            PenIconStyle::OneNoteClassic
        );
    }

    #[test]
    fn dynamic_color_changes_all_styles_and_pen_kinds() {
        let colors = [0x2563eb, 0xdc2626, 0x10b981, 0x000000, 0xffffff];
        for style in PenIconStyle::ALL {
            for kind in PenKind::ALL {
                let mut seen = HashSet::new();
                for &color in &colors {
                    let svg = pen_svg(style, kind, color, InkEffect::Solid, PenIconLength::Full);
                    assert_valid_svg(&svg, &format!("{style:?}/{kind:?}/#{color:06X}"));
                    let palette = BarrelPalette::from_rgb(color);
                    assert!(
                        svg.contains(&palette.deep) || svg.contains(&palette.tip),
                        "expected dynamic hex stops for {style:?}/{kind:?}/#{color:06X}"
                    );
                    assert!(
                        seen.insert(svg),
                        "color #{color:06X} collided for {style:?}/{kind:?}"
                    );
                    let uri =
                        pen_data_uri(style, kind, color, InkEffect::Solid, PenIconLength::Full);
                    let decoded =
                        decode_data_uri(&uri, &format!("uri {style:?}/{kind:?}/#{color:06X}"));
                    assert_eq!(
                        decoded,
                        pen_svg(style, kind, color, InkEffect::Solid, PenIconLength::Full)
                    );
                }
            }
        }
    }

    #[test]
    fn compact_framing_crops_upper_barrel_while_preserving_full_length_silhouettes() {
        for style in PenIconStyle::ALL {
            let expected_compact_header = match style {
                PenIconStyle::AtelierDarkEdge | PenIconStyle::AtelierSoftEdge => {
                    ATELIER_COMPACT_HEADER
                }
                PenIconStyle::OneNoteClassic => CLASSIC_COMPACT_HEADER,
            };
            let expected_full_header = match style {
                PenIconStyle::AtelierDarkEdge | PenIconStyle::AtelierSoftEdge => {
                    ATELIER_FULL_HEADER
                }
                PenIconStyle::OneNoteClassic => CLASSIC_FULL_HEADER,
            };

            for kind in PenKind::ALL {
                let full = pen_svg(style, kind, 0x2563eb, InkEffect::Solid, PenIconLength::Full);
                let compact = pen_svg(
                    style,
                    kind,
                    0x2563eb,
                    InkEffect::Solid,
                    PenIconLength::Compact,
                );
                assert!(
                    full.starts_with(expected_full_header),
                    "full header mismatch for {style:?}/{kind:?}"
                );
                assert!(
                    compact.starts_with(expected_compact_header),
                    "compact header mismatch for {style:?}/{kind:?}"
                );
                assert_ne!(full, compact);
                assert_valid_svg(&compact, &format!("compact {style:?}/{kind:?}"));
                let compact_uri = pen_data_uri(
                    style,
                    kind,
                    0x2563eb,
                    InkEffect::Solid,
                    PenIconLength::Compact,
                );
                assert_eq!(
                    decode_data_uri(&compact_uri, &format!("compact uri {style:?}/{kind:?}")),
                    compact
                );
            }

            let eraser_compact = eraser_svg(style, PenIconLength::Compact);
            assert!(eraser_compact.starts_with(expected_compact_header));
            assert_valid_svg(&eraser_compact, &format!("compact eraser {style:?}"));

            let laser_compact = laser_svg(style, 0xdc2626, PenIconLength::Compact);
            assert!(laser_compact.starts_with(expected_compact_header));
            assert_valid_svg(&laser_compact, &format!("compact laser {style:?}"));
        }
    }

    #[test]
    fn all_six_ink_effects_produce_distinct_svgs_and_swatches() {
        assert_eq!(InkEffect::EFFECTS.len(), 6);
        for style in PenIconStyle::ALL {
            for kind in PenKind::ALL {
                let mut seen = HashSet::new();
                let solid = pen_svg(style, kind, 0x2563eb, InkEffect::Solid, PenIconLength::Full);
                seen.insert(solid);
                for effect in InkEffect::EFFECTS {
                    let svg = pen_svg(style, kind, 0x2563eb, effect, PenIconLength::Full);
                    assert_valid_svg(&svg, &format!("{style:?}/{kind:?}/{effect:?}"));
                    assert!(
                        seen.insert(svg),
                        "effect {effect:?} produced duplicate SVG for {style:?}/{kind:?}"
                    );
                }
            }
        }

        let mut swatch_svgs = HashSet::new();
        for effect in InkEffect::EFFECTS {
            let uri = effect_swatch_data_uri(effect);
            let decoded = decode_data_uri(&uri, &format!("swatch {effect:?}"));
            assert_valid_svg(&decoded, &format!("swatch {effect:?}"));
            assert!(
                swatch_svgs.insert(decoded),
                "duplicate swatch SVG for {effect:?}"
            );
        }
        let solid_swatch = decode_data_uri(&effect_swatch_data_uri(InkEffect::Solid), "solid");
        assert_valid_svg(&solid_swatch, "swatch Solid");
    }

    #[test]
    fn eraser_laser_add_menu_and_shape_icons_produce_valid_data_uris() {
        for style in PenIconStyle::ALL {
            for length in [PenIconLength::Full, PenIconLength::Compact] {
                let eraser_decoded = decode_data_uri(
                    &eraser_data_uri(style, length),
                    &format!("eraser {style:?} {length:?}"),
                );
                assert_valid_svg(&eraser_decoded, &format!("eraser {style:?} {length:?}"));

                let red_laser = decode_data_uri(
                    &laser_data_uri(style, 0xdc2626, length),
                    &format!("laser red {style:?} {length:?}"),
                );
                let green_laser = decode_data_uri(
                    &laser_data_uri(style, 0x16a34a, length),
                    &format!("laser green {style:?} {length:?}"),
                );
                assert_valid_svg(&red_laser, &format!("laser red {style:?} {length:?}"));
                assert_valid_svg(&green_laser, &format!("laser green {style:?} {length:?}"));
                assert_ne!(
                    red_laser, green_laser,
                    "laser color must tint {style:?} {length:?}"
                );
            }
        }

        for icon in ALL_ADD_MENU_ICONS {
            let decoded = decode_data_uri(&add_menu_icon_uri(icon), &format!("add {icon:?}"));
            assert_valid_svg(&decoded, &format!("add {icon:?}"));
        }

        for icon in ALL_SHAPE_MENU_ICONS {
            let decoded = decode_data_uri(&shape_icon_uri(icon), &format!("shape {icon:?}"));
            assert_valid_svg(&decoded, &format!("shape {icon:?}"));
        }
    }
}
