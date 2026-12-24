//! Enhanced optical laser pointer configuration, JSON prop parsing, hollow-beam rim math,
//! and conservative dirty-rectangle bounds for smooth low-latency rendering.

use std::time::Duration;

pub use ecclesia_features::present::LaserMode;
use nsh_core::JsonValue;

use crate::Rect;

/// Default optical laser pointer RGB color (`#f44336`, luminous red).
pub const DEFAULT_LASER_COLOR_RGB: u32 = 0xf4_4336;
/// Default optical laser beam and core diameter at 96 DPI, in logical pixels.
pub const DEFAULT_LASER_WIDTH_PX: f32 = 8.0;
/// Minimum allowed optical laser diameter at 96 DPI, in logical pixels.
pub const MIN_LASER_WIDTH_PX: f32 = 0.1;
/// Maximum allowed optical laser diameter at 96 DPI, in logical pixels.
pub const MAX_LASER_WIDTH_PX: f32 = 32.0;
/// Default post-lift disappearance delay in seconds.
pub const DEFAULT_LASER_DISAPPEAR_SECS: f32 = 2.0;
/// Minimum allowed post-lift disappearance delay in seconds.
pub const MIN_LASER_DISAPPEAR_SECS: f32 = 0.1;
/// Maximum allowed post-lift disappearance delay in seconds.
pub const MAX_LASER_DISAPPEAR_SECS: f32 = 120.0;
/// Constant laser stroke opacity (`230 / 255`, approximately 90.2%).
pub const LASER_STROKE_ALPHA: f32 = 230.0 / 255.0;
/// Minimum logical diameter of the optical cursor glow footprint at 96 DPI.
pub const LASER_CURSOR_MIN_SIZE_PX: f32 = 16.0;
/// Maximum retained screen-space points across all active and waiting laser strokes.
pub const LASER_TRAIL_MAX_POINTS: usize = 65_536;

/// Minimum DPI scale accepted by laser geometry math.
const MIN_DPI_SCALE: f32 = 0.5;
/// Maximum DPI scale accepted by laser geometry math.
const MAX_DPI_SCALE: f32 = 4.0;
/// Extra anti-aliasing padding added around dirty rectangles, in logical pixels.
const DIRTY_PAD_PX: f32 = 3.0;

/// Configured optical laser pointer mode, color, diameter, and post-lift disappearance delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaserConfig {
    /// Active laser rendering mode (`Solid` default, `Hollow`, or `Dot`).
    pub mode: LaserMode,
    /// Laser RGB color packed as `0xRRGGBB` (alpha channel ignored).
    pub color_rgb: u32,
    /// Logical laser diameter at 96 DPI, clamped to [`MIN_LASER_WIDTH_PX`]..=[`MAX_LASER_WIDTH_PX`].
    pub width_px: f32,
    /// Seconds after pointer release before a finished stroke disappears, clamped to
    /// [`MIN_LASER_DISAPPEAR_SECS`]..=[`MAX_LASER_DISAPPEAR_SECS`].
    pub disappear_after_secs: f32,
}

impl Default for LaserConfig {
    fn default() -> Self {
        Self {
            mode: LaserMode::Solid,
            color_rgb: DEFAULT_LASER_COLOR_RGB,
            width_px: DEFAULT_LASER_WIDTH_PX,
            disappear_after_secs: DEFAULT_LASER_DISAPPEAR_SECS,
        }
    }
}

impl LaserConfig {
    /// Creates a sanitized optical laser configuration with clamped width and disappear duration.
    #[must_use]
    pub fn new(mode: LaserMode, color_rgb: u32, width_px: f32, disappear_after_secs: f32) -> Self {
        Self {
            mode,
            color_rgb: color_rgb & 0x00ff_ffff,
            width_px: clamp_laser_width_px(width_px),
            disappear_after_secs: clamp_laser_disappear_secs(disappear_after_secs),
        }
    }

    /// Returns `self.width_px` sanitized into [`MIN_LASER_WIDTH_PX`]..=[`MAX_LASER_WIDTH_PX`].
    #[must_use]
    pub fn clamped_width_px(self) -> f32 {
        clamp_laser_width_px(self.width_px)
    }

    /// Returns `self.disappear_after_secs` sanitized into
    /// [`MIN_LASER_DISAPPEAR_SECS`]..=[`MAX_LASER_DISAPPEAR_SECS`].
    #[must_use]
    pub fn clamped_disappear_secs(self) -> f32 {
        clamp_laser_disappear_secs(self.disappear_after_secs)
    }

    /// Returns the post-lift disappearance delay as a [`Duration`].
    #[must_use]
    pub fn disappear_duration(self) -> Duration {
        Duration::from_secs_f32(self.clamped_disappear_secs())
    }

    /// Parses the `"laserConfig"` JSON prop
    /// (`{ "mode": "solid" | "hollow" | "dot", "color": "#f44336", "widthPx": 8.0, "disappearAfterSecs": 2.0 }`).
    /// Missing, null, or invalid fields fall back individually to defaults.
    #[must_use]
    pub fn from_json(value: Option<&JsonValue>) -> Self {
        let Some(val) = value else {
            return Self::default();
        };
        if val.is_null() {
            return Self::default();
        }
        let mode = val
            .get("mode")
            .and_then(JsonValue::as_str)
            .and_then(LaserMode::parse)
            .unwrap_or_default();
        let color_rgb = val
            .get("color")
            .and_then(JsonValue::as_str)
            .and_then(parse_hex_rgb)
            .unwrap_or(DEFAULT_LASER_COLOR_RGB);
        let width_px = val
            .get("widthPx")
            .or_else(|| val.get("width_px"))
            .and_then(JsonValue::as_f64)
            .map_or(DEFAULT_LASER_WIDTH_PX, |n| clamp_laser_width_px(n as f32));
        let disappear_after_secs = val
            .get("disappearAfterSecs")
            .or_else(|| val.get("disappear_after_secs"))
            .and_then(JsonValue::as_f64)
            .map_or(DEFAULT_LASER_DISAPPEAR_SECS, |n| {
                clamp_laser_disappear_secs(n as f32)
            });
        Self::new(mode, color_rgb, width_px, disappear_after_secs)
    }
}

/// Clamps `width_px` into [`MIN_LASER_WIDTH_PX`]..=[`MAX_LASER_WIDTH_PX`], defaulting non-finite
/// values to [`DEFAULT_LASER_WIDTH_PX`].
#[must_use]
pub fn clamp_laser_width_px(width_px: f32) -> f32 {
    if width_px.is_finite() {
        width_px.clamp(MIN_LASER_WIDTH_PX, MAX_LASER_WIDTH_PX)
    } else {
        DEFAULT_LASER_WIDTH_PX
    }
}

/// Clamps `secs` into [`MIN_LASER_DISAPPEAR_SECS`]..=[`MAX_LASER_DISAPPEAR_SECS`], defaulting
/// non-finite values to [`DEFAULT_LASER_DISAPPEAR_SECS`].
#[must_use]
pub fn clamp_laser_disappear_secs(secs: f32) -> f32 {
    if secs.is_finite() {
        secs.clamp(MIN_LASER_DISAPPEAR_SECS, MAX_LASER_DISAPPEAR_SECS)
    } else {
        DEFAULT_LASER_DISAPPEAR_SECS
    }
}

/// Sanitizes `dpi_scale` to a finite positive scale factor.
#[must_use]
fn safe_dpi(dpi_scale: f32) -> f32 {
    if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale.clamp(MIN_DPI_SCALE, MAX_DPI_SCALE)
    } else {
        1.0
    }
}

/// Computes the rim thickness in canvas device pixels for a [`LaserMode::Hollow`] stroke of
/// `diameter_px` at `dpi_scale`.
///
/// Targets `clamp(diameter * 0.22, 1.5 * dpi_scale, diameter * 0.35)` while safeguarding ultra-thin
/// diameters where `1.5 * dpi_scale` would exceed `diameter * 0.35`.
#[must_use]
pub fn hollow_rim_px(diameter_px: f32, dpi_scale: f32) -> f32 {
    let dpi = safe_dpi(dpi_scale);
    if !(diameter_px.is_finite() && diameter_px > 0.0) {
        return 1.5 * dpi;
    }
    let max_rim = (diameter_px * 0.35).max(0.25);
    let min_rim = (1.5 * dpi).min(max_rim);
    (diameter_px * 0.22).clamp(min_rim, max_rim)
}

/// Computes `(core_radius_px, glow_radius_px)` in canvas device pixels for the live optical laser
/// cursor given logical `width_px` and `dpi_scale`.
#[must_use]
pub fn laser_cursor_radii(width_px: f32, dpi_scale: f32) -> (f32, f32) {
    let dpi = safe_dpi(dpi_scale);
    let diameter = clamp_laser_width_px(width_px) * dpi;
    let core_r = (diameter * 0.5).max(0.5 * dpi);
    let min_size = LASER_CURSOR_MIN_SIZE_PX * dpi;
    let cursor_size = (diameter * 3.0).ceil().max(min_size);
    let glow_r = (cursor_size * 0.5).max(core_r * 3.0);
    (core_r, glow_r)
}

/// Returns a conservative device-pixel dirty rectangle covering the full optical glow halo of the
/// live laser cursor at `pos`, padded for anti-aliasing so partial invalidation leaves no trails.
#[must_use]
pub fn laser_cursor_bounds(pos: (f32, f32), config: LaserConfig, dpi_scale: f32) -> Rect {
    let (cx, cy) = pos;
    if !(cx.is_finite() && cy.is_finite()) {
        return Rect::default();
    }
    let dpi = safe_dpi(dpi_scale);
    let (_, glow_r) = laser_cursor_radii(config.width_px, dpi);
    let reach = glow_r + DIRTY_PAD_PX * dpi;
    Rect {
        x0: cx - reach,
        y0: cy - reach,
        x1: cx + reach,
        y1: cy + reach,
    }
}

/// Returns a conservative device-pixel bounding rectangle covering a laser stroke through `points`
/// with logical `width_px` at `dpi_scale`, or `None` when `points` is empty or non-finite.
#[must_use]
pub fn laser_stroke_bounds(points: &[(f32, f32)], width_px: f32, dpi_scale: f32) -> Option<Rect> {
    let dpi = safe_dpi(dpi_scale);
    let pad = clamp_laser_width_px(width_px) * dpi * 0.5 + DIRTY_PAD_PX * dpi;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for &(x, y) in points {
        if x.is_finite() && y.is_finite() {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            any = true;
        }
    }
    any.then_some(Rect {
        x0: min_x - pad,
        y0: min_y - pad,
        x1: max_x + pad,
        y1: max_y + pad,
    })
}

/// Parses `#rrggbb` into `0xRRGGBB`.
#[must_use]
fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let hex = raw.trim().strip_prefix('#').filter(|s| s.len() == 6)?;
    u32::from_str_radix(hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laser_config_defaults_parsing_and_clamping() {
        let def = LaserConfig::default();
        assert_eq!(def.mode, LaserMode::Solid);
        assert_eq!(def.color_rgb, DEFAULT_LASER_COLOR_RGB);
        assert!((def.width_px - DEFAULT_LASER_WIDTH_PX).abs() < f32::EPSILON);
        assert!((def.disappear_after_secs - DEFAULT_LASER_DISAPPEAR_SECS).abs() < f32::EPSILON);

        assert_eq!(LaserConfig::from_json(None), def);
        assert_eq!(LaserConfig::from_json(Some(&JsonValue::Null)), def);

        let parsed = LaserConfig::from_json(Some(&serde_json::json!({
            "mode": "hollow",
            "color": "#2196F3",
            "widthPx": 14.5,
            "disappearAfterSecs": 7.25,
        })));
        assert_eq!(parsed.mode, LaserMode::Hollow);
        assert_eq!(parsed.color_rgb, 0x21_96f3);
        assert!((parsed.width_px - 14.5).abs() < 1e-5);
        assert!((parsed.disappear_after_secs - 7.25).abs() < 1e-5);

        let clamped_low = LaserConfig::from_json(Some(&serde_json::json!({
            "mode": "dot",
            "color": "not-a-color",
            "widthPx": -5.0,
            "disappearAfterSecs": 0.0,
        })));
        assert_eq!(clamped_low.mode, LaserMode::Dot);
        assert_eq!(clamped_low.color_rgb, DEFAULT_LASER_COLOR_RGB);
        assert!((clamped_low.width_px - MIN_LASER_WIDTH_PX).abs() < 1e-5);
        assert!((clamped_low.disappear_after_secs - MIN_LASER_DISAPPEAR_SECS).abs() < 1e-5);

        let clamped_high = LaserConfig::from_json(Some(&serde_json::json!({
            "mode": "unknown",
            "widthPx": 999.0,
            "disappearAfterSecs": 999.0,
        })));
        assert_eq!(clamped_high.mode, LaserMode::Solid);
        assert!((clamped_high.width_px - MAX_LASER_WIDTH_PX).abs() < 1e-5);
        assert!((clamped_high.disappear_after_secs - MAX_LASER_DISAPPEAR_SECS).abs() < 1e-5);

        let non_finite = LaserConfig::new(LaserMode::Hollow, 0xff_123456, f32::NAN, f32::INFINITY);
        assert_eq!(non_finite.color_rgb, 0x12_3456);
        assert!((non_finite.width_px - DEFAULT_LASER_WIDTH_PX).abs() < f32::EPSILON);
        assert!(
            (non_finite.disappear_after_secs - DEFAULT_LASER_DISAPPEAR_SECS).abs() < f32::EPSILON
        );
    }

    #[test]
    fn hollow_rim_math_stays_readable_and_never_panics_on_small_diameters() {
        // Standard 8 px beam at 100% DPI: 8 * 0.22 = 1.76 px, comfortably within [1.5, 2.8].
        let rim8 = hollow_rim_px(8.0, 1.0);
        assert!((rim8 - 1.76).abs() < 1e-4, "expected 1.76, got {rim8}");
        assert!(8.0 - 2.0 * rim8 > 4.0, "interior must stay legible");

        // Large 32 px beam at 100% DPI: 32 * 0.22 = 7.04 px <= 32 * 0.35 = 11.2.
        let rim32 = hollow_rim_px(32.0, 1.0);
        assert!((rim32 - 7.04).abs() < 1e-4, "expected 7.04, got {rim32}");

        // Narrow 5 px beam at 100% DPI: 5 * 0.22 = 1.1 -> clamped up to 1.5 <= 5 * 0.35 = 1.75.
        let rim5 = hollow_rim_px(5.0, 1.0);
        assert!((rim5 - 1.5).abs() < 1e-4, "expected 1.5, got {rim5}");

        // Ultra-thin 2 px and 0.1 px beams must not panic and stay bounded.
        let rim2 = hollow_rim_px(2.0, 1.0);
        assert!((rim2 - 0.7).abs() < 1e-4, "expected 0.7, got {rim2}");
        let rim_tiny = hollow_rim_px(0.1, 1.0);
        assert!(rim_tiny.is_finite() && rim_tiny > 0.0);

        // Scales proportionally at 200% DPI.
        let rim8_hidpi = hollow_rim_px(16.0, 2.0);
        assert!((rim8_hidpi - rim8 * 2.0).abs() < 1e-4);
    }

    #[test]
    fn optical_cursor_radii_and_dirty_rect_bounds_scale_monotonically() {
        let small = LaserConfig::new(LaserMode::Solid, 0xf4_4336, 4.0, 2.0);
        let medium = LaserConfig::new(LaserMode::Solid, 0xf4_4336, 8.0, 2.0);
        let large = LaserConfig::new(LaserMode::Hollow, 0x21_96f3, 24.0, 2.0);

        let (c_s, g_s) = laser_cursor_radii(small.width_px, 1.0);
        let (c_m, g_m) = laser_cursor_radii(medium.width_px, 1.0);
        let (c_l, g_l) = laser_cursor_radii(large.width_px, 1.0);
        assert!(c_s < c_m && c_m < c_l);
        assert!(g_s >= 8.0 && g_m >= c_m * 3.0 && g_l >= c_l * 3.0);
        assert!(g_s < g_m && g_m < g_l);

        let bounds = laser_cursor_bounds((120.5, 240.25), medium, 1.5);
        let (_, glow_15) = laser_cursor_radii(medium.width_px, 1.5);
        assert!(bounds.x0 < 120.5 - glow_15 && bounds.x1 > 120.5 + glow_15);
        assert!(bounds.y0 < 240.25 - glow_15 && bounds.y1 > 240.25 + glow_15);
        assert!((bounds.width() - bounds.height()).abs() < 1e-4);

        let empty = laser_cursor_bounds((f32::NAN, 10.0), medium, 1.0);
        assert_eq!(empty, Rect::default());

        let stroke_rect =
            laser_stroke_bounds(&[(50.0, 60.0), (140.0, 120.0)], 10.0, 1.0).expect("stroke rect");
        assert!(stroke_rect.x0 < 45.0 && stroke_rect.x1 > 145.0);
        assert!(stroke_rect.y0 < 55.0 && stroke_rect.y1 > 125.0);
        assert!(laser_stroke_bounds(&[], 10.0, 1.0).is_none());
    }
}
