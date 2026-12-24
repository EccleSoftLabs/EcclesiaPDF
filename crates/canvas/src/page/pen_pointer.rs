//! GPU-accelerated writing-mode pen pointer styles, JSON prop parsing, contrast-adaptive
//! rendering, and conservative dirty-rectangle bounds for zero-lag partial invalidation.

use std::f32::consts::FRAC_1_SQRT_2;
use std::fmt;

use nsh_core::JsonValue;

use crate::Rect;
use crate::page::host::Host;

/// Default logical pen pointer size at 96 DPI, in pixels.
pub const DEFAULT_SIZE_PX: f32 = 12.0;
/// Minimum allowed logical pen pointer size at 96 DPI, in pixels.
pub const MIN_SIZE_PX: f32 = 6.0;
/// Maximum allowed logical pen pointer size at 96 DPI, in pixels.
pub const MAX_SIZE_PX: f32 = 32.0;

/// Minimum DPI scale accepted by pointer layout math.
const MIN_DPI_SCALE: f32 = 0.5;
/// Maximum DPI scale accepted by pointer layout math.
const MAX_DPI_SCALE: f32 = 4.0;
/// Base hairline stroke thickness at 96 DPI, in logical pixels.
const BASE_HAIRLINE_PX: f32 = 1.15;
/// Extra anti-aliasing padding added around dirty rectangles, in logical pixels.
const DIRTY_PAD_PX: f32 = 2.5;

/// Visual style of the custom writing-mode pen pointer rendered over the canvas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PenPointerStyle {
    /// Compact active-ink dot encircled by a crisp dual-contrast hairline halo.
    #[default]
    NibDotHalo,
    /// Four fine dual-contrast crosshair ticks around an open target gap and ink-core dot.
    DraftingReticle,
    /// Tilted stylus/fountain nib pointing dead-on the hotspot from up-right with ink collar.
    StylusNib,
    /// Hollow dual-contrast circle scaled to real stroke diameter at current zoom plus center dot.
    TrueWidthRing,
}

impl PenPointerStyle {
    /// All four pen pointer styles in settings order.
    pub const ALL: [Self; 4] = [
        Self::NibDotHalo,
        Self::DraftingReticle,
        Self::StylusNib,
        Self::TrueWidthRing,
    ];

    /// Canonical serialized name for the `"penPointer"` JSON prop.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::NibDotHalo => "nib_dot_halo",
            Self::DraftingReticle => "drafting_reticle",
            Self::StylusNib => "stylus_nib",
            Self::TrueWidthRing => "true_width_ring",
        }
    }

    /// Parses a pointer style from its canonical snake_case identifier (trimmed, case-insensitive).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "nib_dot_halo" => Some(Self::NibDotHalo),
            "drafting_reticle" => Some(Self::DraftingReticle),
            "stylus_nib" => Some(Self::StylusNib),
            "true_width_ring" => Some(Self::TrueWidthRing),
            _ => None,
        }
    }
}

impl fmt::Display for PenPointerStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Configured pen pointer style and base logical size (at 96 DPI).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenPointerConfig {
    /// Selected visual style.
    pub style: PenPointerStyle,
    /// Logical pointer size at 96 DPI, clamped to [`MIN_SIZE_PX`]..=[`MAX_SIZE_PX`].
    pub size_px: f32,
}

impl Default for PenPointerConfig {
    fn default() -> Self {
        Self {
            style: PenPointerStyle::default(),
            size_px: DEFAULT_SIZE_PX,
        }
    }
}

impl PenPointerConfig {
    /// Creates a pointer configuration with `size_px` clamped into [`MIN_SIZE_PX`]..=[`MAX_SIZE_PX`].
    /// Non-finite sizes fall back to [`DEFAULT_SIZE_PX`].
    #[must_use]
    pub fn new(style: PenPointerStyle, size_px: f32) -> Self {
        Self {
            style,
            size_px: clamp_size_px(size_px),
        }
    }

    /// Returns `self.size_px` sanitized into [`MIN_SIZE_PX`]..=[`MAX_SIZE_PX`].
    #[must_use]
    pub fn clamped_size_px(self) -> f32 {
        clamp_size_px(self.size_px)
    }

    /// Parses the `"penPointer"` JSON prop (`{ "style": "...", "sizePx": 12.0 }`).
    /// Missing, null, or invalid fields fall back individually to defaults.
    #[must_use]
    pub fn from_json(value: Option<&JsonValue>) -> Self {
        let Some(val) = value else {
            return Self::default();
        };
        if val.is_null() {
            return Self::default();
        }
        let style = val
            .get("style")
            .and_then(JsonValue::as_str)
            .and_then(PenPointerStyle::parse)
            .unwrap_or_default();
        let size_px = val
            .get("sizePx")
            .or_else(|| val.get("size_px"))
            .and_then(JsonValue::as_f64)
            .map_or(DEFAULT_SIZE_PX, |n| clamp_size_px(n as f32));
        Self { style, size_px }
    }
}

/// Whether the active writing tool draws standard ink or a translucent highlighter wash.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PointerToolKind {
    /// Standard pen, pencil, marker, brush, or calligraphy instrument.
    #[default]
    Ink,
    /// Broad translucent highlighter pen.
    Highlighter,
}

/// Luminance polarity of the surface behind the pointer for automatic dual-contrast inversion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PaperTone {
    /// Light or sepia background: dark primary lines backed by bright white halos.
    #[default]
    Light,
    /// Dark or blueprint background: bright white primary lines backed by deep charcoal halos.
    Dark,
}

/// Per-frame parameters for rendering and bounding the writing-mode pen pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenPointerContext {
    /// Pointer hotspot `(x, y)` in canvas device pixels (exact ink landing coordinate).
    pub pos: (f32, f32),
    /// User-selected pointer style and logical size.
    pub config: PenPointerConfig,
    /// Active pen ink color as `0xRRGGBB`.
    pub color_rgb: u32,
    /// Active pen stroke diameter on screen at the current zoom, in device pixels.
    pub stroke_screen_px: f32,
    /// Display DPI scale (`1.0` at 96 DPI, `1.5` at 144 DPI, `2.0` at 192 DPI).
    pub dpi_scale: f32,
    /// Whether the active tool is opaque ink or a highlighter.
    pub tool: PointerToolKind,
    /// Paper tone behind the pointer for contrast-ring polarity.
    pub paper_tone: PaperTone,
}

/// Dual-contrast RGB palette chosen for [`PaperTone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContrastPalette {
    /// Primary crisp stroke/outline color.
    primary: u32,
    /// Backing halo color separating the primary stroke from matching text or ink.
    halo: u32,
    /// Body fill color for [`PenPointerStyle::StylusNib`].
    nib_body: u32,
}

const fn contrast_palette(tone: PaperTone) -> ContrastPalette {
    match tone {
        PaperTone::Light => ContrastPalette {
            primary: 0x11_1827,
            halo: 0xff_ffff,
            nib_body: 0xff_ffff,
        },
        PaperTone::Dark => ContrastPalette {
            primary: 0xf8_fafc,
            halo: 0x0f_172a,
            nib_body: 0x1e_293b,
        },
    }
}

/// Clamps `size_px` into [`MIN_SIZE_PX`]..=[`MAX_SIZE_PX`], defaulting non-finite values.
fn clamp_size_px(size_px: f32) -> f32 {
    if size_px.is_finite() {
        size_px.clamp(MIN_SIZE_PX, MAX_SIZE_PX)
    } else {
        DEFAULT_SIZE_PX
    }
}

/// Sanitizes `dpi_scale` to a finite positive scale factor.
fn safe_dpi(dpi_scale: f32) -> f32 {
    if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale.clamp(MIN_DPI_SCALE, MAX_DPI_SCALE)
    } else {
        1.0
    }
}

/// Computes the crisp antialiased hairline width in device pixels for `dpi`.
fn hairline_px(dpi: f32) -> f32 {
    (BASE_HAIRLINE_PX * dpi).max(1.0)
}

/// Computes the halo outer radius (in device pixels) for [`PenPointerStyle::NibDotHalo`].
#[must_use]
pub fn nib_dot_halo_radius(config: PenPointerConfig, dpi_scale: f32) -> f32 {
    let dpi = safe_dpi(dpi_scale);
    let size = config.clamped_size_px() * dpi;
    (size * 0.45).max(3.5 * dpi)
}

/// Computes `(gap_radius, outer_reach)` (in device pixels) for [`PenPointerStyle::DraftingReticle`].
#[must_use]
pub fn drafting_reticle_radii(config: PenPointerConfig, dpi_scale: f32) -> (f32, f32) {
    let dpi = safe_dpi(dpi_scale);
    let size = config.clamped_size_px() * dpi;
    let gap = (size * 0.28).max(2.6 * dpi);
    let outer = (size * 0.78).max(6.0 * dpi).max(gap + 2.5 * dpi);
    (gap, outer)
}

/// Computes `(length, shoulder_half_width)` (in device pixels) for [`PenPointerStyle::StylusNib`].
#[must_use]
pub fn stylus_nib_dimensions(config: PenPointerConfig, dpi_scale: f32) -> (f32, f32) {
    let dpi = safe_dpi(dpi_scale);
    let size = config.clamped_size_px() * dpi;
    let length = (size * 1.45).max(11.0 * dpi);
    let half_w = length * 0.25;
    (length, half_w)
}

/// Computes the hollow circle radius (in device pixels) for [`PenPointerStyle::TrueWidthRing`]:
/// tracks half of `stroke_screen_px`, clamped cleanly around `config.size_px * dpi_scale`.
#[must_use]
pub fn true_width_ring_radius(
    config: PenPointerConfig,
    stroke_screen_px: f32,
    dpi_scale: f32,
) -> f32 {
    let dpi = safe_dpi(dpi_scale);
    let base_r = config.clamped_size_px() * dpi * 0.5;
    let min_r = (base_r * 0.65).max(3.0 * dpi);
    let max_r = (base_r * 3.5).clamp(18.0 * dpi, 72.0 * dpi);
    let raw_r = if stroke_screen_px.is_finite() && stroke_screen_px > 0.0 {
        stroke_screen_px * 0.5
    } else {
        base_r
    };
    raw_r.clamp(min_r, max_r)
}

/// Returns a conservative device-pixel bounding rectangle covering the full rendered pointer for
/// `ctx`, padded for anti-aliasing so partial dirty-rect invalidation leaves zero visual trails.
#[must_use]
pub fn pen_pointer_bounds(ctx: PenPointerContext) -> Rect {
    let (cx, cy) = ctx.pos;
    if !(cx.is_finite() && cy.is_finite()) {
        return Rect::default();
    }
    let dpi = safe_dpi(ctx.dpi_scale);
    let hl = hairline_px(dpi);
    let pad = hl * 2.5 + DIRTY_PAD_PX * dpi;
    match ctx.config.style {
        PenPointerStyle::NibDotHalo => {
            let reach = nib_dot_halo_radius(ctx.config, dpi) + pad;
            Rect {
                x0: cx - reach,
                y0: cy - reach,
                x1: cx + reach,
                y1: cy + reach,
            }
        }
        PenPointerStyle::DraftingReticle => {
            let (_, outer) = drafting_reticle_radii(ctx.config, dpi);
            let reach = outer + pad;
            Rect {
                x0: cx - reach,
                y0: cy - reach,
                x1: cx + reach,
                y1: cy + reach,
            }
        }
        PenPointerStyle::StylusNib => {
            let (len, _) = stylus_nib_dimensions(ctx.config, dpi);
            let size = ctx.config.clamped_size_px() * dpi;
            let tip_reach = (size * 0.34).max(3.5 * dpi) + pad;
            let body_reach = len * 0.90 + pad;
            Rect {
                x0: cx - tip_reach,
                y0: cy - body_reach,
                x1: cx + body_reach,
                y1: cy + tip_reach,
            }
        }
        PenPointerStyle::TrueWidthRing => {
            let reach = true_width_ring_radius(ctx.config, ctx.stroke_screen_px, dpi) + pad;
            Rect {
                x0: cx - reach,
                y0: cy - reach,
                x1: cx + reach,
                y1: cy + reach,
            }
        }
    }
}

/// Draws the configured writing-mode pen pointer centered on `ctx.pos` through `host`.
///
/// # Errors
///
/// Returns any drawing error produced by `host`.
pub fn draw_pen_pointer<H: Host>(host: &mut H, ctx: PenPointerContext) -> Result<(), H::Error> {
    let (cx, cy) = ctx.pos;
    if !(cx.is_finite() && cy.is_finite()) {
        return Ok(());
    }
    let dpi = safe_dpi(ctx.dpi_scale);
    let hl = hairline_px(dpi);
    let palette = contrast_palette(ctx.paper_tone);
    match ctx.config.style {
        PenPointerStyle::NibDotHalo => draw_nib_dot_halo(host, ctx, dpi, hl, palette),
        PenPointerStyle::DraftingReticle => draw_drafting_reticle(host, ctx, dpi, hl, palette),
        PenPointerStyle::StylusNib => draw_stylus_nib(host, ctx, dpi, hl, palette),
        PenPointerStyle::TrueWidthRing => draw_true_width_ring(host, ctx, dpi, hl, palette),
    }
}

/// Renders Option 1 (`NibDotHalo`): compact active-ink dot inside a dual-contrast hairline halo.
fn draw_nib_dot_halo<H: Host>(
    host: &mut H,
    ctx: PenPointerContext,
    dpi: f32,
    hl: f32,
    palette: ContrastPalette,
) -> Result<(), H::Error> {
    let outer_r = nib_dot_halo_radius(ctx.config, dpi);
    let dot_r = match ctx.tool {
        PointerToolKind::Ink => (outer_r * 0.44).clamp(1.6 * dpi, 5.5 * dpi),
        PointerToolKind::Highlighter => {
            let wash_r = (outer_r - hl).max(1.0);
            host.fill_circle(ctx.pos, wash_r, ctx.color_rgb, 0.28)?;
            (outer_r * 0.30).clamp(1.5 * dpi, 4.0 * dpi)
        }
    };
    host.stroke_circle(ctx.pos, outer_r, hl * 1.9, palette.halo, 0.92)?;
    host.stroke_circle(ctx.pos, outer_r, hl, palette.primary, 0.95)?;
    host.fill_circle(ctx.pos, dot_r + hl * 0.65, palette.halo, 0.90)?;
    host.fill_circle(ctx.pos, dot_r, ctx.color_rgb, 1.0)?;
    Ok(())
}

/// Renders Option 2 (`DraftingReticle`): 4 dual-contrast crosshair ticks around an open gap + dot.
fn draw_drafting_reticle<H: Host>(
    host: &mut H,
    ctx: PenPointerContext,
    dpi: f32,
    hl: f32,
    palette: ContrastPalette,
) -> Result<(), H::Error> {
    let (cx, cy) = ctx.pos;
    let size = ctx.config.clamped_size_px() * dpi;
    let (gap, outer) = drafting_reticle_radii(ctx.config, dpi);
    let dot_r = (size * 0.14).clamp(1.35 * dpi, 3.2 * dpi);

    if ctx.tool == PointerToolKind::Highlighter {
        let tint_r = gap + (outer - gap) * 0.35;
        host.stroke_circle(ctx.pos, tint_r, hl * 1.4, ctx.color_rgb, 0.45)?;
    }

    let ticks = [
        ((cx + gap, cy), (cx + outer, cy)),
        ((cx - gap, cy), (cx - outer, cy)),
        ((cx, cy + gap), (cx, cy + outer)),
        ((cx, cy - gap), (cx, cy - outer)),
    ];
    for (from, to) in ticks {
        host.stroke_segment(from, to, hl * 2.4, palette.halo, 0.90)?;
        host.stroke_segment(from, to, hl * 1.05, palette.primary, 0.96)?;
    }
    host.fill_circle(ctx.pos, dot_r + hl * 0.7, palette.halo, 0.92)?;
    host.fill_circle(ctx.pos, dot_r, ctx.color_rgb, 1.0)?;
    Ok(())
}

/// Renders Option 3 (`StylusNib`): tilted fountain/stylus nib pointing dead-on `ctx.pos` from
/// up-right, with dual-contrast body, colored ink collar, and pinpoint tip.
fn draw_stylus_nib<H: Host>(
    host: &mut H,
    ctx: PenPointerContext,
    dpi: f32,
    hl: f32,
    palette: ContrastPalette,
) -> Result<(), H::Error> {
    let (cx, cy) = ctx.pos;
    let size = ctx.config.clamped_size_px() * dpi;
    let (len, half_w) = stylus_nib_dimensions(ctx.config, dpi);
    let tip_r = (size * 0.11).clamp(1.25 * dpi, 2.4 * dpi);

    // Shaft axis extends up-right at 45 degrees; perpendicular axis points down-right.
    let pt = |along: f32, across: f32| {
        (
            cx + FRAC_1_SQRT_2 * (along + across),
            cy + FRAC_1_SQRT_2 * (-along + across),
        )
    };

    if ctx.tool == PointerToolKind::Highlighter {
        let wash_r = (size * 0.34).max(3.5 * dpi);
        host.fill_circle(ctx.pos, wash_r, ctx.color_rgb, 0.24)?;
    }

    let nib_body = [
        pt(0.0, 0.0),
        pt(len * 0.44, -half_w),
        pt(len * 0.74, -half_w * 0.68),
        pt(len * 0.74, half_w * 0.68),
        pt(len * 0.44, half_w),
    ];
    let collar = [
        pt(len * 0.74, -half_w * 0.72),
        pt(len * 0.96, -half_w * 0.72),
        pt(len * 0.96, half_w * 0.72),
        pt(len * 0.74, half_w * 0.72),
    ];

    stroke_closed_loop(host, &nib_body, hl * 2.0, palette.halo, 0.78)?;
    host.fill_polygon(&nib_body, palette.nib_body, 0.96)?;
    stroke_closed_loop(host, &nib_body, hl, palette.primary, 0.95)?;

    // Center fountain-nib slit and breather hole.
    let breather = pt(len * 0.48, 0.0);
    host.stroke_segment(
        pt(len * 0.16, 0.0),
        breather,
        hl * 0.85,
        palette.primary,
        0.88,
    )?;
    host.fill_circle(breather, (hl * 1.1).max(1.2 * dpi), palette.primary, 0.92)?;

    let collar_alpha = match ctx.tool {
        PointerToolKind::Ink => 0.98,
        PointerToolKind::Highlighter => 0.88,
    };
    stroke_closed_loop(host, &collar, hl * 1.9, palette.halo, 0.75)?;
    host.fill_polygon(&collar, ctx.color_rgb, collar_alpha)?;
    stroke_closed_loop(host, &collar, hl * 0.95, palette.primary, 0.94)?;

    host.fill_circle(ctx.pos, tip_r + hl * 0.65, palette.halo, 0.92)?;
    host.fill_circle(ctx.pos, tip_r, ctx.color_rgb, 1.0)?;
    Ok(())
}

/// Renders Option 4 (`TrueWidthRing`): hollow dual-contrast circle scaled to real stroke diameter
/// at current zoom (clamped around `size_px`), plus a pinpoint colored center dot.
fn draw_true_width_ring<H: Host>(
    host: &mut H,
    ctx: PenPointerContext,
    dpi: f32,
    hl: f32,
    palette: ContrastPalette,
) -> Result<(), H::Error> {
    let ring_r = true_width_ring_radius(ctx.config, ctx.stroke_screen_px, dpi);
    let dot_r = (1.5 * dpi).max(1.25);

    if ctx.tool == PointerToolKind::Highlighter {
        let wash_r = (ring_r - hl).max(0.5);
        host.fill_circle(ctx.pos, wash_r, ctx.color_rgb, 0.22)?;
    }
    host.stroke_circle(ctx.pos, ring_r, hl * 2.1, palette.halo, 0.90)?;
    host.stroke_circle(ctx.pos, ring_r, hl, palette.primary, 0.96)?;
    if ring_r >= 5.0 * dpi {
        let inner_r = (ring_r - hl).max(1.0);
        host.stroke_circle(ctx.pos, inner_r, hl * 0.75, ctx.color_rgb, 0.65)?;
    }
    host.fill_circle(ctx.pos, dot_r + hl * 0.65, palette.halo, 0.92)?;
    host.fill_circle(ctx.pos, dot_r, ctx.color_rgb, 1.0)?;
    Ok(())
}

/// Strokes every edge of closed vertex slice `verts` using round-capped line segments.
fn stroke_closed_loop<H: Host>(
    host: &mut H,
    verts: &[(f32, f32)],
    width: f32,
    rgb: u32,
    alpha: f32,
) -> Result<(), H::Error> {
    let Some(&first) = verts.first() else {
        return Ok(());
    };
    for pair in verts.windows(2) {
        host.stroke_segment(pair[0], pair[1], width, rgb, alpha)?;
    }
    if let Some(&last) = verts.last()
        && verts.len() >= 2
    {
        host.stroke_segment(last, first, width, rgb, alpha)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::host::{InkPixel, Quad, Wake, Wash};
    use ecclesia_mupdf::Pixmap;

    type FilledCircleCall = ((f32, f32), f32, u32, f32);
    type StrokedCircleCall = ((f32, f32), f32, f32, u32, f32);
    type SegmentCall = ((f32, f32), (f32, f32), f32, u32, f32);
    type PolygonCall = (Vec<(f32, f32)>, u32, f32);

    #[derive(Debug, Default)]
    struct PointerMockHost {
        filled_circles: Vec<FilledCircleCall>,
        stroked_circles: Vec<StrokedCircleCall>,
        segments: Vec<SegmentCall>,
        polygons: Vec<PolygonCall>,
    }

    impl Host for PointerMockHost {
        type Image = ();
        type Error = &'static str;

        fn size(&self) -> (f32, f32) {
            (800.0, 600.0)
        }

        fn invalidate(&self) {}

        fn emit(&self, _name: &str, _data: JsonValue) {}

        fn waker(&self) -> Wake {
            Box::new(|| {})
        }

        fn upload(&mut self, _pixmap: &Pixmap) -> Option<(Self::Image, usize)> {
            None
        }

        fn begin(&mut self, _width: f32, _height: f32) -> Result<(), Self::Error> {
            Ok(())
        }

        fn end(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }

        fn clear(&mut self, _rgb: u32) {}

        fn fill(&mut self, _rect: &Rect, _rgb: u32) -> Result<(), Self::Error> {
            Ok(())
        }

        fn image(&mut self, _image: &Self::Image, _dest: &Rect) {}

        fn faint_image(&mut self, _image: &Self::Image, _dest: &Rect, _opacity: f32) {}

        fn highlight(
            &mut self,
            _quads: &[Quad],
            _rgb: u32,
            _wash: Wash,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        fn band(
            &mut self,
            _rect: &Rect,
            _radius: f32,
            _rgb: u32,
            _wash: Wash,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        fn dim_outside(
            &mut self,
            _screen: &Rect,
            _hole: &Rect,
            _radius: f32,
            _rgb: u32,
            _alpha: f32,
        ) -> Result<(), Self::Error> {
            Ok(())
        }

        fn polyline(&mut self, _points: &[InkPixel], _rgb: u32) -> Result<(), Self::Error> {
            Ok(())
        }

        fn fill_circle(
            &mut self,
            center: (f32, f32),
            radius: f32,
            rgb: u32,
            alpha: f32,
        ) -> Result<(), Self::Error> {
            self.filled_circles.push((center, radius, rgb, alpha));
            Ok(())
        }

        fn stroke_circle(
            &mut self,
            center: (f32, f32),
            radius: f32,
            width: f32,
            rgb: u32,
            alpha: f32,
        ) -> Result<(), Self::Error> {
            self.stroked_circles
                .push((center, radius, width, rgb, alpha));
            Ok(())
        }

        fn stroke_segment(
            &mut self,
            from: (f32, f32),
            to: (f32, f32),
            width: f32,
            rgb: u32,
            alpha: f32,
        ) -> Result<(), Self::Error> {
            self.segments.push((from, to, width, rgb, alpha));
            Ok(())
        }

        fn fill_polygon(
            &mut self,
            points: &[(f32, f32)],
            rgb: u32,
            alpha: f32,
        ) -> Result<(), Self::Error> {
            self.polygons.push((points.to_vec(), rgb, alpha));
            Ok(())
        }
    }

    #[test]
    fn style_names_round_trip_and_reject_unknown() {
        for style in PenPointerStyle::ALL {
            assert_eq!(
                PenPointerStyle::parse(&style.to_string()),
                Some(style),
                "display round-trip for {style:?}"
            );
            assert_eq!(
                PenPointerStyle::parse(&format!("  {}  ", style.name().to_ascii_uppercase())),
                Some(style),
                "trimmed uppercase parse for {style:?}"
            );
        }
        assert_eq!(PenPointerStyle::default(), PenPointerStyle::NibDotHalo);
        assert_eq!(PenPointerStyle::parse("laser"), None);
        assert_eq!(PenPointerStyle::parse(""), None);
    }

    #[test]
    fn config_from_json_parses_styles_defaults_and_clamps_size() {
        assert_eq!(
            PenPointerConfig::from_json(None),
            PenPointerConfig {
                style: PenPointerStyle::NibDotHalo,
                size_px: DEFAULT_SIZE_PX,
            }
        );
        assert_eq!(
            PenPointerConfig::from_json(Some(&JsonValue::Null)),
            PenPointerConfig::default()
        );

        let parsed = PenPointerConfig::from_json(Some(&serde_json::json!({
            "style": "drafting_reticle",
            "sizePx": 18.5,
        })));
        assert_eq!(parsed.style, PenPointerStyle::DraftingReticle);
        assert!((parsed.size_px - 18.5).abs() < 1e-5);

        let clamped_low = PenPointerConfig::from_json(Some(&serde_json::json!({
            "style": "stylus_nib",
            "sizePx": 2.0,
        })));
        assert_eq!(clamped_low.style, PenPointerStyle::StylusNib);
        assert!((clamped_low.size_px - MIN_SIZE_PX).abs() < f32::EPSILON);

        let clamped_neg = PenPointerConfig::from_json(Some(&serde_json::json!({
            "style": "true_width_ring",
            "sizePx": -100.0,
        })));
        assert_eq!(clamped_neg.style, PenPointerStyle::TrueWidthRing);
        assert!((clamped_neg.size_px - MIN_SIZE_PX).abs() < f32::EPSILON);

        let clamped_high = PenPointerConfig::from_json(Some(&serde_json::json!({
            "style": "true_width_ring",
            "sizePx": 99.0,
        })));
        assert!((clamped_high.size_px - MAX_SIZE_PX).abs() < f32::EPSILON);

        let invalid_fields = PenPointerConfig::from_json(Some(&serde_json::json!({
            "style": "unknown_style",
            "sizePx": "wide",
        })));
        assert_eq!(invalid_fields, PenPointerConfig::default());

        assert!(
            (PenPointerConfig::new(PenPointerStyle::NibDotHalo, f32::NAN).size_px
                - DEFAULT_SIZE_PX)
                .abs()
                < f32::EPSILON
        );
        assert!(
            (PenPointerConfig::new(PenPointerStyle::NibDotHalo, f32::INFINITY).size_px
                - DEFAULT_SIZE_PX)
                .abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn radius_and_dimension_scaling_math_for_all_four_styles() {
        let small = PenPointerConfig::new(PenPointerStyle::NibDotHalo, MIN_SIZE_PX);
        let medium = PenPointerConfig::new(PenPointerStyle::NibDotHalo, DEFAULT_SIZE_PX);
        let large = PenPointerConfig::new(PenPointerStyle::NibDotHalo, MAX_SIZE_PX);

        // Option 1: NibDotHalo scales monotonically with size and DPI.
        let r_small = nib_dot_halo_radius(small, 1.0);
        let r_med = nib_dot_halo_radius(medium, 1.0);
        let r_large = nib_dot_halo_radius(large, 1.0);
        assert!(r_small < r_med && r_med < r_large);
        assert!((nib_dot_halo_radius(medium, 2.0) - r_med * 2.0).abs() < 1e-4);

        // Option 2: DraftingReticle keeps an open target gap strictly inside outer tick reach.
        for cfg in [small, medium, large] {
            let (gap, outer) = drafting_reticle_radii(cfg, 1.5);
            assert!(gap > 0.0 && outer > gap + 2.0, "cfg={cfg:?}");
        }
        let (_, outer_s) = drafting_reticle_radii(small, 1.0);
        let (_, outer_l) = drafting_reticle_radii(large, 1.0);
        assert!(outer_s < outer_l);

        // Option 3: StylusNib scales length and shoulder width proportionally.
        let (len_s, w_s) = stylus_nib_dimensions(small, 1.0);
        let (len_l, w_l) = stylus_nib_dimensions(large, 1.0);
        assert!(len_s < len_l && w_s < w_l);
        assert!((w_l / len_l - 0.25).abs() < 1e-5);

        // Option 4: TrueWidthRing tracks exact stroke radius within its [min, max] clamp band.
        let ring_cfg = PenPointerConfig::new(PenPointerStyle::TrueWidthRing, 12.0);
        let tiny_stroke = true_width_ring_radius(ring_cfg, 1.0, 1.0);
        let exact_stroke = true_width_ring_radius(ring_cfg, 16.0, 1.0);
        let huge_stroke = true_width_ring_radius(ring_cfg, 200.0, 1.0);
        assert!(
            (tiny_stroke - 3.9).abs() < 1e-4,
            "expected floor 3.9, got {tiny_stroke}"
        );
        assert!(
            (exact_stroke - 8.0).abs() < 1e-4,
            "expected exact 1:1 radius 8.0, got {exact_stroke}"
        );
        assert!(
            (huge_stroke - 21.0).abs() < 1e-4,
            "expected ceiling 21.0, got {huge_stroke}"
        );
        // Non-finite stroke falls back cleanly to base radius.
        assert!((true_width_ring_radius(ring_cfg, f32::NAN, 1.0) - 6.0).abs() < 1e-4);
    }

    #[test]
    fn draw_pen_pointer_emits_bounded_dual_contrast_primitives_for_every_style() {
        let ink_color = 0x25_63eb;
        for style in PenPointerStyle::ALL {
            for tool in [PointerToolKind::Ink, PointerToolKind::Highlighter] {
                let light_ctx = PenPointerContext {
                    pos: (240.5, 180.25),
                    config: PenPointerConfig::new(style, 14.0),
                    color_rgb: ink_color,
                    stroke_screen_px: 14.0,
                    dpi_scale: 1.5,
                    tool,
                    paper_tone: PaperTone::Light,
                };
                let dark_ctx = PenPointerContext {
                    paper_tone: PaperTone::Dark,
                    ..light_ctx
                };

                let mut light_host = PointerMockHost::default();
                let mut dark_host = PointerMockHost::default();
                draw_pen_pointer(&mut light_host, light_ctx).expect("light draw");
                draw_pen_pointer(&mut dark_host, dark_ctx).expect("dark draw");

                let bounds = pen_pointer_bounds(light_ctx);
                assert!(bounds.width() > 0.0 && bounds.height() > 0.0);

                // Every primitive drawn must fit strictly inside `pen_pointer_bounds`.
                for ((cx, cy), r, _, _) in &light_host.filled_circles {
                    assert!(
                        *cx - *r >= bounds.x0
                            && *cx + *r <= bounds.x1
                            && *cy - *r >= bounds.y0
                            && *cy + *r <= bounds.y1,
                        "{style:?} ({tool:?}): filled circle ({cx}, {cy}, r={r}) escaped {bounds:?}"
                    );
                }
                for ((cx, cy), r, w, _, _) in &light_host.stroked_circles {
                    let ext = *r + *w * 0.5;
                    assert!(
                        *cx - ext >= bounds.x0
                            && *cx + ext <= bounds.x1
                            && *cy - ext >= bounds.y0
                            && *cy + ext <= bounds.y1,
                        "{style:?} ({tool:?}): stroked circle ({cx}, {cy}, ext={ext}) escaped {bounds:?}"
                    );
                }
                for ((x0, y0), (x1, y1), w, _, _) in &light_host.segments {
                    let half = *w * 0.5;
                    for (px, py) in [(*x0, *y0), (*x1, *y1)] {
                        assert!(
                            px - half >= bounds.x0
                                && px + half <= bounds.x1
                                && py - half >= bounds.y0
                                && py + half <= bounds.y1,
                            "{style:?} ({tool:?}): segment endpoint ({px}, {py}, w={w}) escaped {bounds:?}"
                        );
                    }
                }
                for (pts, _, _) in &light_host.polygons {
                    for &(px, py) in pts {
                        assert!(
                            px >= bounds.x0
                                && px <= bounds.x1
                                && py >= bounds.y0
                                && py <= bounds.y1,
                            "{style:?} ({tool:?}): polygon vertex ({px}, {py}) escaped {bounds:?}"
                        );
                    }
                }

                // Active ink color must appear in at least one emitted primitive.
                let has_ink = light_host
                    .filled_circles
                    .iter()
                    .any(|(_, _, rgb, _)| *rgb == ink_color)
                    || light_host
                        .polygons
                        .iter()
                        .any(|(_, rgb, _)| *rgb == ink_color);
                assert!(has_ink, "{style:?} ({tool:?}) must show active ink color");

                // Light and dark paper tones must produce different contrast colors.
                assert_ne!(
                    (
                        &light_host.filled_circles,
                        &light_host.stroked_circles,
                        &light_host.segments,
                        &light_host.polygons,
                    ),
                    (
                        &dark_host.filled_circles,
                        &dark_host.stroked_circles,
                        &dark_host.segments,
                        &dark_host.polygons,
                    ),
                    "{style:?} ({tool:?}) must adapt contrast colors to dark paper"
                );
            }
        }
    }

    #[test]
    fn non_finite_position_draws_nothing_and_returns_empty_bounds() {
        let ctx = PenPointerContext {
            pos: (f32::NAN, 100.0),
            config: PenPointerConfig::default(),
            color_rgb: 0x1a_3d8f,
            stroke_screen_px: 8.0,
            dpi_scale: 1.0,
            tool: PointerToolKind::Ink,
            paper_tone: PaperTone::Light,
        };
        let mut host = PointerMockHost::default();
        draw_pen_pointer(&mut host, ctx).expect("non-finite pos is no-op");
        assert!(host.filled_circles.is_empty());
        assert!(host.stroked_circles.is_empty());
        assert!(host.segments.is_empty());
        assert!(host.polygons.is_empty());
        assert_eq!(pen_pointer_bounds(ctx), Rect::default());
    }
}
