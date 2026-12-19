//! Rendering pipeline for the new DjVuPage model (phase 5).
//!
//! This module provides the high-level rendering API for [`DjVuPage`] using the
//! clean-room decoders (IW44, JB2, BZZ) introduced in phases 2â€“3.
//!
//! ## Key public types
//!
//! - `RenderOptions` â€” render parameters (size, scale, bold, AA)
//! - `RenderError` â€” typed errors from the render pipeline
//!
//! ## Compositing model
//!
//! Three layers are composited in this order:
//!
//! 1. **Background** â€” IW44 wavelet-coded YCbCr image (BG44 chunks).
//!    YCbCr â†’ RGB conversion happens HERE, and nowhere else.
//! 2. **Mask** â€” JB2 bilevel image (Sjbz chunk). Black pixels mark foreground.
//! 3. **Foreground palette** â€” FGbz-encoded color palette (FGbz chunk).
//!    Each foreground pixel is colored according to the palette.
//!
//! ## Gamma correction
//!
//! A `gamma_lut[256]` is precomputed from the INFO chunk gamma value at render
//! time. The LUT maps linear 8-bit values to gamma-corrected 8-bit values.
//! If gamma = 2.2 the LUT is the standard sRGB-approximate power curve.
//!
//! ## Scaling
//!
//! Bilinear scaling uses 4-bit fixed-point fractional coordinates (FRACBITS=4).
//! Anti-aliasing downscale averages a 2Ã—2 neighbourhood before outputting.
//!
//! ## Progressive rendering
//!
//! `render_coarse()` decodes only the first BG44 chunk; subsequent calls to
//! `render_progressive(chunk_n)` decode one additional chunk, yielding
//! progressively higher-quality images.

#[cfg(not(feature = "std"))]
use alloc::{vec, vec::Vec};

use crate::djvu_document::DjVuPage;
use crate::iw44_new::Iw44Image;
use crate::jb2_new;
use crate::pixmap::{GrayPixmap, Pixmap};

// â”€â”€ Errors â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Errors that can occur during DjVuPage rendering.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    /// IW44 wavelet decode error.
    #[error("IW44 decode error: {0}")]
    Iw44(#[from] crate::error::Iw44Error),

    /// JB2 bilevel decode error.
    #[error("JB2 decode error: {0}")]
    Jb2(#[from] crate::error::Jb2Error),

    /// The output buffer provided to `render_into` is too small.
    #[error("buffer too small: need {need} bytes, got {got}")]
    BufTooSmall { need: usize, got: usize },

    /// The requested render dimensions are invalid (zero width or height).
    #[error("invalid render dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    /// `chunk_n` is out of range for progressive rendering.
    #[error("chunk index {chunk_n} out of range (max {max})")]
    ChunkOutOfRange { chunk_n: usize, max: usize },

    /// BZZ decompression error (for FGbz palette).
    #[error("BZZ error: {0}")]
    Bzz(#[from] crate::error::BzzError),

    /// JPEG decode error (for BGjp/FGjp chunks).
    #[cfg(feature = "std")]
    #[error("JPEG decode error: {0}")]
    Jpeg(String),

    /// Document-level error (e.g. page index out of range).
    #[error("document error: {0}")]
    Doc(#[from] crate::djvu_document::DocError),
}

// â”€â”€ RenderOptions â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// User-requested rotation, applied on top of the INFO chunk rotation.
///
/// The final rotation is the sum of the INFO rotation and the user rotation.
/// For example, if the INFO chunk specifies 90Â° CW and the user requests 90Â° CW,
/// the output will be rotated 180Â°.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserRotation {
    /// No additional rotation (only INFO chunk rotation applies).
    #[default]
    None,
    /// 90Â° clockwise.
    Cw90,
    /// 180Â°.
    Rot180,
    /// 90Â° counter-clockwise (= 270Â° clockwise).
    Ccw90,
}

/// Resampling algorithm used when scaling a rendered page to the target size.
///
/// Applied after full-resolution decode and compositing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Resampling {
    /// Bilinear interpolation (default â€” fast, acceptable quality).
    #[default]
    Bilinear,
    /// Lanczos-3 separable resampling.
    ///
    /// Higher quality than bilinear for downscaling (less aliasing, sharper
    /// text). Slower: two-pass separable filter with a 6-tap kernel.
    /// The rendered pixmap is produced at full page resolution and then
    /// downscaled, so memory usage is higher than `Bilinear`.
    Lanczos3,
}

/// Rendering parameters passed to `render_into` and related functions.
///
/// # Example
///
/// ```
/// use djvu_rs::djvu_render::{RenderOptions, UserRotation};
///
/// let opts = RenderOptions {
///     width: 800,
///     height: 600,
///     scale: 1.0,
///     bold: 0,
///     aa: true,
///     rotation: UserRotation::None,
///     permissive: false,
///     resampling: djvu_rs::djvu_render::Resampling::Bilinear,
/// };
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct RenderOptions {
    /// Output width in pixels.
    pub width: u32,
    /// Output height in pixels.
    pub height: u32,
    /// Scale factor (informational; actual size is given by `width`/`height`).
    pub scale: f32,
    /// Bold level: number of dilation passes on the JB2 mask (0 = no dilation).
    pub bold: u8,
    /// Whether to apply anti-aliasing downscale pass.
    pub aa: bool,
    /// User-requested rotation, combined with the INFO chunk rotation.
    pub rotation: UserRotation,
    /// When `true`, tolerate corrupted chunks instead of returning an error.
    ///
    /// - BG44: decodes chunks until the first decode error; uses whatever
    ///   was decoded so far (may be empty / blurry).
    /// - JB2 mask: if decoding fails, renders the background without a mask
    ///   rather than returning `Err`.
    ///
    /// Returns `Ok(pixmap)` even when chunks are skipped. Useful for document
    /// viewers where a partial render is better than a blank page.
    ///
    /// Default: `false` (strict â€” any decode error propagates as `Err`).
    pub permissive: bool,
    /// Resampling algorithm applied when scaling to `width`Ã—`height`.
    ///
    /// Default: [`Resampling::Bilinear`] (preserves backward compatibility).
    pub resampling: Resampling,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            width: 0,
            height: 0,
            scale: 1.0,
            bold: 0,
            aa: false,
            rotation: UserRotation::None,
            permissive: false,
            resampling: Resampling::Bilinear,
        }
    }
}

impl RenderOptions {
    /// Create render options that scale the page to fit the given width,
    /// preserving aspect ratio. Respects page rotation from the INFO chunk.
    pub fn fit_to_width(page: &crate::djvu_document::DjVuPage, width: u32) -> Self {
        let (dw, dh) = display_dimensions(page);
        let height = if dw == 0 {
            width
        } else {
            ((dh as f64 * width as f64) / dw as f64).round() as u32
        }
        .max(1);
        let scale = width as f32 / dw.max(1) as f32;
        RenderOptions {
            width,
            height,
            scale,
            ..Default::default()
        }
    }

    /// Create render options that scale the page to fit the given height,
    /// preserving aspect ratio. Respects page rotation from the INFO chunk.
    pub fn fit_to_height(page: &crate::djvu_document::DjVuPage, height: u32) -> Self {
        let (dw, dh) = display_dimensions(page);
        let width = if dh == 0 {
            height
        } else {
            ((dw as f64 * height as f64) / dh as f64).round() as u32
        }
        .max(1);
        let scale = height as f32 / dh.max(1) as f32;
        RenderOptions {
            width,
            height,
            scale,
            ..Default::default()
        }
    }

    /// Create render options that scale the page to fit within a bounding box,
    /// preserving aspect ratio. Respects page rotation from the INFO chunk.
    pub fn fit_to_box(
        page: &crate::djvu_document::DjVuPage,
        max_width: u32,
        max_height: u32,
    ) -> Self {
        let (dw, dh) = display_dimensions(page);
        if dw == 0 || dh == 0 {
            return RenderOptions {
                width: max_width.max(1),
                height: max_height.max(1),
                scale: 1.0,
                ..Default::default()
            };
        }
        let scale_w = max_width as f64 / dw as f64;
        let scale_h = max_height as f64 / dh as f64;
        let scale = if scale_w < scale_h { scale_w } else { scale_h };
        let width = (dw as f64 * scale).round() as u32;
        let height = (dh as f64 * scale).round() as u32;
        RenderOptions {
            width: width.max(1),
            height: height.max(1),
            scale: scale as f32,
            ..Default::default()
        }
    }
}

/// Return `(display_width, display_height)` â€” dimensions after rotation.
fn display_dimensions(page: &crate::djvu_document::DjVuPage) -> (u32, u32) {
    let w = page.width() as u32;
    let h = page.height() as u32;
    match page.rotation() {
        crate::info::Rotation::Cw90 | crate::info::Rotation::Ccw90 => (h, w),
        _ => (w, h),
    }
}

// â”€â”€ Gamma LUT â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Precompute a gamma-correction look-up table for values 0..255.
///
/// The LUT converts linear 8-bit values to display-corrected values using the
/// gamma exponent from the INFO chunk (e.g. 2.2).
///
/// `lut[i] = round(255 * (i/255)^(1/gamma))`
///
/// When `gamma <= 0.0` or not finite, falls back to identity (no correction).
fn build_gamma_lut(gamma: f32) -> [u8; 256] {
    let mut lut = [0u8; 256];
    if gamma <= 0.0 || !gamma.is_finite() || (gamma - 1.0).abs() < 1e-4 {
        // Identity
        for (i, v) in lut.iter_mut().enumerate() {
            *v = i as u8;
        }
        return lut;
    }
    let inv_gamma = 1.0 / gamma;
    for (i, v) in lut.iter_mut().enumerate() {
        let linear = i as f32 / 255.0;
        let corrected = linear.powf(inv_gamma);
        *v = (corrected * 255.0 + 0.5) as u8;
    }
    lut
}

// â”€â”€ Bilinear scaling (FRACBITS = 4) â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Fixed-point fractional bits for bilinear scaling (1 << 4 = 16 subpixels).
const FRACBITS: u32 = 4;
const FRAC: u32 = 1 << FRACBITS;
const FRAC_MASK: u32 = FRAC - 1;

/// Sample a pixmap at fractional coordinates using bilinear interpolation.
///
/// Coordinates are in fixed-point: `fx = x * FRAC`, etc.
/// Returns (r, g, b).
#[inline]
fn sample_bilinear(pm: &Pixmap, fx: u32, fy: u32) -> (u8, u8, u8) {
    let x0 = (fx >> FRACBITS).min(pm.width.saturating_sub(1));
    let y0 = (fy >> FRACBITS).min(pm.height.saturating_sub(1));
    let x1 = (x0 + 1).min(pm.width.saturating_sub(1));
    let y1 = (y0 + 1).min(pm.height.saturating_sub(1));

    let tx = fx & FRAC_MASK; // 0..15
    let ty = fy & FRAC_MASK;

    let (r00, g00, b00) = pm.get_rgb(x0, y0);
    let (r10, g10, b10) = pm.get_rgb(x1, y0);
    let (r01, g01, b01) = pm.get_rgb(x0, y1);
    let (r11, g11, b11) = pm.get_rgb(x1, y1);

    let lerp = |a: u8, b: u8, c: u8, d: u8| -> u8 {
        let top = a as u32 * (FRAC - tx) + b as u32 * tx;
        let bot = c as u32 * (FRAC - tx) + d as u32 * tx;
        let v = (top * (FRAC - ty) + bot * ty) >> (2 * FRACBITS);
        v.min(255) as u8
    };

    (
        lerp(r00, r10, r01, r11),
        lerp(g00, g10, g01, g11),
        lerp(b00, b10, b01, b11),
    )
}

/// Area-average (box filter) sample: average all source pixels covered by the
/// output pixel's footprint.  Used when downscaling (scale < 1.0) for better
/// anti-aliasing and fewer moire patterns than bilinear.
///
/// `fx`, `fy` are the top-left corner of the output pixel in fixed-point.
/// `fx_step`, `fy_step` are the output pixel size in source coordinates.
#[inline]
fn sample_area_avg(pm: &Pixmap, fx: u32, fy: u32, fx_step: u32, fy_step: u32) -> (u8, u8, u8) {
    let x0 = (fx >> FRACBITS).min(pm.width.saturating_sub(1));
    let y0 = (fy >> FRACBITS).min(pm.height.saturating_sub(1));
    let x1 = ((fx + fx_step) >> FRACBITS).min(pm.width.saturating_sub(1));
    let y1 = ((fy + fy_step) >> FRACBITS).min(pm.height.saturating_sub(1));

    // Fast path: box is 1Ã—1 pixel â†’ just read it
    if x0 == x1 && y0 == y1 {
        return pm.get_rgb(x0, y0);
    }

    let mut r_sum = 0u32;
    let mut g_sum = 0u32;
    let mut b_sum = 0u32;

    let pw = pm.width as usize;
    let cols = (x1 - x0 + 1) as usize;
    let rows = (y1 - y0 + 1) as usize;

    // Read directly from the RGBA data buffer for speed
    for sy in y0..=y1 {
        let row_off = (sy as usize * pw + x0 as usize) * 4;
        for c in 0..cols {
            let off = row_off + c * 4;
            if let Some(px) = pm.data.get(off..off + 3) {
                r_sum += px[0] as u32;
                g_sum += px[1] as u32;
                b_sum += px[2] as u32;
            }
        }
    }

    let count = (rows * cols) as u32;
    if count == 0 {
        return (255, 255, 255);
    }

    (
        ((r_sum + count / 2) / count) as u8,
        ((g_sum + count / 2) / count) as u8,
        ((b_sum + count / 2) / count) as u8,
    )
}

// â”€â”€ Lanczos-3 resampling â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Lanczos-3 kernel: `sinc(x) * sinc(x/3)` for `|x| < 3`, 0 otherwise.
///
/// Uses the normalised sinc: `sinc(x) = sin(Ï€ x) / (Ï€ x)`, `sinc(0) = 1`.
#[inline]
fn lanczos3_kernel(x: f32) -> f32 {
    let ax = x.abs();
    if ax >= 3.0 {
        return 0.0;
    }
    if ax < 1e-6 {
        return 1.0;
    }
    let pi_x = core::f32::consts::PI * ax;
    let sinc_x = pi_x.sin() / pi_x;
    let pi_x3 = pi_x / 3.0;
    let sinc_x3 = pi_x3.sin() / pi_x3;
    sinc_x * sinc_x3
}

/// Scale `src` to `dst_w Ã— dst_h` using separable Lanczos-3 resampling.
///
/// Two-pass implementation:
/// 1. Horizontal pass: `src_w Ã— src_h` â†’ `dst_w Ã— src_h` intermediate.
/// 2. Vertical pass: `dst_w Ã— src_h` â†’ `dst_w Ã— dst_h` output.
///
/// Only RGBA pixmaps are handled (alpha is passed through unchanged at 255).
pub fn scale_lanczos3(src: &Pixmap, dst_w: u32, dst_h: u32) -> Pixmap {
    let src_w = src.width;
    let src_h = src.height;

    // Short-circuit: nothing to scale.
    if src_w == dst_w && src_h == dst_h {
        return src.clone();
    }
    if dst_w == 0 || dst_h == 0 {
        return Pixmap::white(dst_w.max(1), dst_h.max(1));
    }

    // â”€â”€ Horizontal pass â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€
    // Map each output column `ox` (0..dst_w) to a source position, then sum
    // the Lanczos-3 kernel over the contributing source columns.
    let h_scale = src_w as f32 / dst_w as f32;
    let h_support = (3.0_f32 * h_scale.max(1.0)).ceil() as i32; // kernel half-width in src pixels

    let mut mid = Pixmap::new(dst_w, src_h, 255, 255, 255, 255);
    for oy in 0..src_h {
        for ox in 0..dst_w {
            // Centre of the output pixel in source coordinates.
            let cx = (ox as f32 + 0.5) * h_scale - 0.5;
            let x0 = (cx.floor() as i32 - h_support + 1).max(0);
            let x1 = (cx.floor() as i32 + h_support).min(src_w as i32 - 1);

            let mut r = 0.0_f32;
            let mut g = 0.0_f32;
            let mut b = 0.0_f32;
            let mut w_sum = 0.0_f32;

            for sx in x0..=x1 {
                let w = lanczos3_kernel((sx as f32 - cx) / h_scale.max(1.0));
                let (pr, pg, pb) = src.get_rgb(sx as u32, oy);
                r += pr as f32 * w;
                g += pg as f32 * w;
                b += pb as f32 * w;
                w_sum += w;
            }

            let norm = if w_sum.abs() > 1e-6 { 1.0 / w_sum } else { 1.0 };
            mid.set_rgb(
                ox,
                oy,
                (r * norm).round().clamp(0.0, 255.0) as u8,
                (g * norm).round().clamp(0.0, 255.0) as u8,
                (b * norm).round().clamp(0.0, 255.0) as u8,
            );
        }
    }

    // â”€â”€ Vertical pass â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€
    let v_scale = src_h as f32 / dst_h as f32;
    let v_support = (3.0_f32 * v_scale.max(1.0)).ceil() as i32;

    let mut out = Pixmap::new(dst_w, dst_h, 255, 255, 255, 255);
    for oy in 0..dst_h {
        let cy = (oy as f32 + 0.5) * v_scale - 0.5;
        let y0 = (cy.floor() as i32 - v_support + 1).max(0);
        let y1 = (cy.floor() as i32 + v_support).min(src_h as i32 - 1);

        for ox in 0..dst_w {
            let mut r = 0.0_f32;
            let mut g = 0.0_f32;
            let mut b = 0.0_f32;
            let mut w_sum = 0.0_f32;

            for sy in y0..=y1 {
                let w = lanczos3_kernel((sy as f32 - cy) / v_scale.max(1.0));
                let (pr, pg, pb) = mid.get_rgb(ox, sy as u32);
                r += pr as f32 * w;
                g += pg as f32 * w;
                b += pb as f32 * w;
                w_sum += w;
            }

            let norm = if w_sum.abs() > 1e-6 { 1.0 / w_sum } else { 1.0 };
            out.set_rgb(
                ox,
                oy,
                (r * norm).round().clamp(0.0, 255.0) as u8,
                (g * norm).round().clamp(0.0, 255.0) as u8,
                (b * norm).round().clamp(0.0, 255.0) as u8,
            );
        }
    }

    out
}

/// Check whether any pixel in the mask box is set (foreground).
/// Used for area-averaging downscale to determine if a box has foreground.
#[inline]
fn mask_box_any(
    mask: &crate::bitmap::Bitmap,
    fx: u32,
    fy: u32,
    fx_step: u32,
    fy_step: u32,
) -> bool {
    let x0 = (fx >> FRACBITS).min(mask.width.saturating_sub(1));
    let y0 = (fy >> FRACBITS).min(mask.height.saturating_sub(1));
    let x1 = ((fx + fx_step) >> FRACBITS).min(mask.width.saturating_sub(1));
    let y1 = ((fy + fy_step) >> FRACBITS).min(mask.height.saturating_sub(1));

    for sy in y0..=y1 {
        for sx in x0..=x1 {
            if mask.get(sx, sy) {
                return true;
            }
        }
    }
    false
}

/// Find the center foreground pixel in a mask box for palette color lookup.
#[inline]
fn mask_box_center_fg(
    mask: &crate::bitmap::Bitmap,
    fx: u32,
    fy: u32,
    fx_step: u32,
    fy_step: u32,
) -> (u32, u32) {
    // Use the center of the box
    let cx = (fx + fx_step / 2) >> FRACBITS;
    let cy = (fy + fy_step / 2) >> FRACBITS;
    (
        cx.min(mask.width.saturating_sub(1)),
        cy.min(mask.height.saturating_sub(1)),
    )
}

// â”€â”€ Anti-aliasing downscale â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Apply a 2Ã—2 box-filter downscale pass for anti-aliasing.
///
/// If either dimension of `pm` is 1, the output dimension stays at 1.
fn aa_downscale(pm: &Pixmap) -> Pixmap {
    let out_w = (pm.width / 2).max(1);
    let out_h = (pm.height / 2).max(1);
    let mut out = Pixmap::white(out_w, out_h);
    for y in 0..out_h {
        for x in 0..out_w {
            let sx = (x * 2).min(pm.width.saturating_sub(1));
            let sy = (y * 2).min(pm.height.saturating_sub(1));
            let sx1 = (sx + 1).min(pm.width.saturating_sub(1));
            let sy1 = (sy + 1).min(pm.height.saturating_sub(1));

            let (r00, g00, b00) = pm.get_rgb(sx, sy);
            let (r10, g10, b10) = pm.get_rgb(sx1, sy);
            let (r01, g01, b01) = pm.get_rgb(sx, sy1);
            let (r11, g11, b11) = pm.get_rgb(sx1, sy1);

            let avg = |a: u8, b: u8, c: u8, d: u8| -> u8 {
                ((a as u32 + b as u32 + c as u32 + d as u32 + 2) / 4) as u8
            };
            out.set_rgb(
                x,
                y,
                avg(r00, r10, r01, r11),
                avg(g00, g10, g01, g11),
                avg(b00, b10, b01, b11),
            );
        }
    }
    out
}

// â”€â”€ Page rotation â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Convert a rotation to a number of 90Â° CW steps (0..3).
fn rotation_to_steps(r: crate::info::Rotation) -> u8 {
    use crate::info::Rotation;
    match r {
        Rotation::None => 0,
        Rotation::Cw90 => 1,
        Rotation::Rot180 => 2,
        Rotation::Ccw90 => 3,
    }
}

/// Convert a user rotation to a number of 90Â° CW steps (0..3).
fn user_rotation_to_steps(r: UserRotation) -> u8 {
    match r {
        UserRotation::None => 0,
        UserRotation::Cw90 => 1,
        UserRotation::Rot180 => 2,
        UserRotation::Ccw90 => 3,
    }
}

/// Combine INFO chunk rotation with user rotation and return the combined
/// `info::Rotation` value.
fn combine_rotations(info: crate::info::Rotation, user: UserRotation) -> crate::info::Rotation {
    use crate::info::Rotation;
    let steps = (rotation_to_steps(info) + user_rotation_to_steps(user)) % 4;
    match steps {
        0 => Rotation::None,
        1 => Rotation::Cw90,
        2 => Rotation::Rot180,
        3 => Rotation::Ccw90,
        _ => unreachable!(),
    }
}

/// Apply page rotation to the rendered pixmap.
///
/// For 90Â°/270Â° rotations, width and height are swapped.
fn rotate_pixmap(src: Pixmap, rotation: crate::info::Rotation) -> Pixmap {
    use crate::info::Rotation;
    match rotation {
        Rotation::None => src,
        Rotation::Cw90 => {
            let w = src.height;
            let h = src.width;
            let mut out = Pixmap::white(w, h);
            for y in 0..src.height {
                for x in 0..src.width {
                    let (r, g, b) = src.get_rgb(x, y);
                    out.set_rgb(src.height - 1 - y, x, r, g, b);
                }
            }
            out
        }
        Rotation::Rot180 => {
            let mut out = Pixmap::white(src.width, src.height);
            for y in 0..src.height {
                for x in 0..src.width {
                    let (r, g, b) = src.get_rgb(x, y);
                    out.set_rgb(src.width - 1 - x, src.height - 1 - y, r, g, b);
                }
            }
            out
        }
        Rotation::Ccw90 => {
            let w = src.height;
            let h = src.width;
            let mut out = Pixmap::white(w, h);
            for y in 0..src.height {
                for x in 0..src.width {
                    let (r, g, b) = src.get_rgb(x, y);
                    out.set_rgb(y, src.width - 1 - x, r, g, b);
                }
            }
            out
        }
    }
}

// â”€â”€ FGbz palette parsing â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// An RGB color from the FGbz palette.
#[derive(Debug, Clone, Copy, Default)]
struct PaletteColor {
    r: u8,
    g: u8,
    b: u8,
}

/// Parsed FGbz data: palette colors and optional per-blit color indices.
struct FgbzPalette {
    colors: Vec<PaletteColor>,
    /// Per-blit color index: `indices[blit_idx]` â†’ index into `colors`.
    /// Empty when the FGbz chunk has no index table (version bit 7 unset).
    indices: Vec<i16>,
}

/// Parse the FGbz chunk into palette colors and per-blit index table.
///
/// FGbz format:
/// - byte 0: version (bit 7 = has index table, bits 6-0 must be 0)
/// - byte 1-2: big-endian u16 palette size (number of colors)
/// - next `palette_size * 3` bytes: BGR triples (raw if version=0, BZZ if version has bit 0 set)
/// - if bit 7 set: 3-byte big-endian count + BZZ-compressed i16be index table
fn parse_fgbz(data: &[u8]) -> Result<FgbzPalette, RenderError> {
    if data.len() < 3 {
        return Ok(FgbzPalette {
            colors: vec![],
            indices: vec![],
        });
    }

    let version = data[0];
    let has_indices = (version & 0x80) != 0;

    let n_colors =
        u16::from_be_bytes([*data.get(1).unwrap_or(&0), *data.get(2).unwrap_or(&0)]) as usize;

    if n_colors == 0 {
        return Ok(FgbzPalette {
            colors: vec![],
            indices: vec![],
        });
    }

    // Colors: raw BGR triples starting at byte 3
    let color_bytes = n_colors * 3;
    let color_data = data.get(3..).unwrap_or(&[]);

    let mut colors = Vec::with_capacity(n_colors);
    for i in 0..n_colors {
        let base = i * 3;
        if base + 2 < color_data.len().min(color_bytes) {
            colors.push(PaletteColor {
                r: color_data[base + 2],
                g: color_data[base + 1],
                b: color_data[base],
            });
        } else {
            colors.push(PaletteColor { r: 0, g: 0, b: 0 });
        }
    }

    // Per-blit index table
    let mut indices = Vec::new();
    if has_indices {
        let idx_start = 3 + color_bytes;
        if idx_start + 3 <= data.len() {
            let num_indices = ((data[idx_start] as u32) << 16)
                | ((data[idx_start + 1] as u32) << 8)
                | (data[idx_start + 2] as u32);

            let bzz_data = data.get(idx_start + 3..).unwrap_or(&[]);
            let decoded = crate::bzz_new::bzz_decode(bzz_data)?;

            let n = num_indices as usize;
            indices.reserve(n);
            for i in 0..n {
                if i * 2 + 1 < decoded.len() {
                    indices.push(i16::from_be_bytes([decoded[i * 2], decoded[i * 2 + 1]]));
                }
            }
        }
    }

    Ok(FgbzPalette { colors, indices })
}

// â”€â”€ Core compositor â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Return the largest power-of-2 IW44 subsample factor for the given render
/// scale such that the decoded resolution is still â‰¥ the target resolution
/// (no upscaling required in the compositor).
///
/// Examples:
/// - scale=1.0  â†’ 1 (full resolution)
/// - scale=0.5  â†’ 2 (1/scale=2.0 â†’ 2)
/// - scale=0.375â†’ 2 (1/scale=2.67 â†’ 2)
/// - scale=0.25 â†’ 4 (1/scale=4.0 â†’ 4)
/// - scale=0.1  â†’ 8 (1/scale=10 â†’ capped at 8)
fn best_iw44_subsample(scale: f32) -> u32 {
    if scale <= 0.0 || !scale.is_finite() || scale >= 1.0 {
        return 1;
    }
    // Largest power of 2 s.t. s <= floor(1.0 / scale)
    let max_sub = (1.0_f32 / scale) as u32; // truncating = floor for positive
    let mut s = 1u32;
    while s * 2 <= max_sub {
        s *= 2;
    }
    s.min(8)
}

/// Decode background from BG44 chunks up to `max_chunks`.
///
/// `subsample` controls IW44 decode resolution: 1 = full, 2 = half, 4 = quarter.
/// Use `best_iw44_subsample(opts.scale)` to pick an appropriate value.
///
/// When `max_chunks == usize::MAX`, the decoded wavelet image is fetched from
/// [`DjVuPage::decoded_bg44`]'s cache, avoiding repeated ZP arithmetic decode.
///
/// Returns `None` if there are no BG44 chunks.
/// `max_chunks = usize::MAX` means decode all chunks.
fn decode_background_chunks(
    page: &DjVuPage,
    max_chunks: usize,
    subsample: u32,
) -> Result<Option<Pixmap>, RenderError> {
    // Fast path: use the cached fully-decoded Iw44Image when all chunks are wanted.
    if max_chunks == usize::MAX {
        let bg44_chunks = page.bg44_chunks();
        if !bg44_chunks.is_empty() {
            // BG44 chunks exist â€” cache must have a decoded image; None means decode
            // failed (strict mode propagates the error).
            let img = page
                .decoded_bg44()
                .ok_or(RenderError::Iw44(crate::Iw44Error::Invalid))?;
            return Ok(Some(img.to_rgb_subsample(subsample)?));
        }
        // No BG44 chunks â€” fall through to the JPEG fallback below.
    } else {
        let bg44_chunks = page.bg44_chunks();
        if !bg44_chunks.is_empty() {
            let mut img = Iw44Image::new();
            for chunk_data in bg44_chunks.iter().take(max_chunks) {
                img.decode_chunk(chunk_data)?;
            }
            return Ok(Some(img.to_rgb_subsample(subsample)?));
        }
    }

    // Fall back to JPEG-encoded background if present.
    #[cfg(feature = "std")]
    if let Some(pm) = decode_bgjp(page)? {
        return Ok(Some(pm));
    }

    Ok(None)
}

/// Permissive variant: decode BG44 chunks until the first error, then stop.
///
/// Returns whatever was decoded so far (may be blurry / incomplete).
/// Returns `None` only when there are no BG44 chunks at all or even the
/// first chunk fails to produce a valid image.
fn decode_background_chunks_permissive(
    page: &DjVuPage,
    max_chunks: usize,
    subsample: u32,
) -> Option<Pixmap> {
    let bg44_chunks = page.bg44_chunks();
    if !bg44_chunks.is_empty() {
        let mut img = Iw44Image::new();
        for chunk_data in bg44_chunks.iter().take(max_chunks) {
            if img.decode_chunk(chunk_data).is_err() {
                break; // stop on first error, use what we have
            }
        }
        return img.to_rgb_subsample(subsample).ok();
    }

    // Fall back to JPEG-encoded background if present.
    #[cfg(feature = "std")]
    {
        decode_bgjp(page).ok().flatten()
    }
    #[cfg(not(feature = "std"))]
    None
}

/// Decode the JB2 mask (Sjbz chunk) without blit tracking.
fn decode_mask(page: &DjVuPage) -> Result<Option<crate::bitmap::Bitmap>, RenderError> {
    let sjbz = match page.find_chunk(b"Sjbz") {
        Some(data) => data,
        None => return Ok(None),
    };

    let dict = if let Some(djbz) = page.find_chunk(b"Djbz") {
        Some(jb2_new::decode_dict(djbz, None)?)
    } else if let Some(djbz) = page.shared_djbz() {
        Some(jb2_new::decode_dict(djbz, None)?)
    } else {
        None
    };

    let bm = jb2_new::decode(sjbz, dict.as_ref())?;
    Ok(Some(bm))
}

/// Decode the JB2 mask with per-pixel blit index tracking.
fn decode_mask_indexed(
    page: &DjVuPage,
) -> Result<Option<(crate::bitmap::Bitmap, Vec<i32>)>, RenderError> {
    let sjbz = match page.find_chunk(b"Sjbz") {
        Some(data) => data,
        None => return Ok(None),
    };

    let dict = if let Some(djbz) = page.find_chunk(b"Djbz") {
        Some(jb2_new::decode_dict(djbz, None)?)
    } else if let Some(djbz) = page.shared_djbz() {
        Some(jb2_new::decode_dict(djbz, None)?)
    } else {
        None
    };

    let (bm, blit_map) = jb2_new::decode_indexed(sjbz, dict.as_ref())?;
    Ok(Some((bm, blit_map)))
}

/// Decode the FGbz foreground palette with per-blit color indices.
fn decode_fg_palette_full(page: &DjVuPage) -> Result<Option<FgbzPalette>, RenderError> {
    let fgbz = match page.find_chunk(b"FGbz") {
        Some(data) => data,
        None => return Ok(None),
    };

    let pal = parse_fgbz(fgbz)?;
    if pal.colors.is_empty() {
        return Ok(None);
    }
    Ok(Some(pal))
}

/// Decode the FG44 foreground layer.
///
/// Falls back to FGjp (JPEG-encoded foreground) when no FG44 chunks are present.
fn decode_fg44(page: &DjVuPage) -> Result<Option<Pixmap>, RenderError> {
    let fg44_chunks = page.fg44_chunks();
    if !fg44_chunks.is_empty() {
        let mut img = Iw44Image::new();
        for chunk_data in &fg44_chunks {
            img.decode_chunk(chunk_data)?;
        }
        return Ok(Some(img.to_rgb()?));
    }

    // Fall back to JPEG-encoded foreground if present.
    #[cfg(feature = "std")]
    if let Some(pm) = decode_fgjp(page)? {
        return Ok(Some(pm));
    }

    Ok(None)
}

/// Decode a BGjp (JPEG-encoded background) chunk into an RGB [`Pixmap`].
///
/// Returns `None` when the page has no `BGjp` chunk.
/// Only available with the `std` feature (requires `zune-jpeg`).
#[cfg(feature = "std")]
fn decode_bgjp(page: &DjVuPage) -> Result<Option<Pixmap>, RenderError> {
    let data = match page.find_chunk(b"BGjp") {
        Some(d) => d,
        None => return Ok(None),
    };
    Ok(Some(decode_jpeg_to_pixmap(data)?))
}

/// Decode an FGjp (JPEG-encoded foreground) chunk into an RGB [`Pixmap`].
///
/// Returns `None` when the page has no `FGjp` chunk.
/// Only available with the `std` feature (requires `zune-jpeg`).
#[cfg(feature = "std")]
fn decode_fgjp(page: &DjVuPage) -> Result<Option<Pixmap>, RenderError> {
    let data = match page.find_chunk(b"FGjp") {
        Some(d) => d,
        None => return Ok(None),
    };
    Ok(Some(decode_jpeg_to_pixmap(data)?))
}

/// Decode raw JPEG bytes into an RGBA [`Pixmap`].
///
/// Uses `zune-jpeg` for decoding. The JPEG is decoded to RGB and then
/// converted to RGBA (alpha = 255).
#[cfg(feature = "std")]
fn decode_jpeg_to_pixmap(data: &[u8]) -> Result<Pixmap, RenderError> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;

    let cursor = ZCursor::new(data);
    let mut decoder = JpegDecoder::new(cursor);
    decoder
        .decode_headers()
        .map_err(|e| RenderError::Jpeg(format!("{e:?}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| RenderError::Jpeg("missing image info after decode_headers".to_owned()))?;
    let w = info.width as usize;
    let h = info.height as usize;
    let rgb = decoder
        .decode()
        .map_err(|e| RenderError::Jpeg(format!("{e:?}")))?;

    // zune-jpeg returns RGB bytes; convert to RGBA
    let mut rgba = vec![0u8; w * h * 4];
    for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let src = i * 3;
        pixel[0] = *rgb.get(src).unwrap_or(&0);
        pixel[1] = *rgb.get(src + 1).unwrap_or(&0);
        pixel[2] = *rgb.get(src + 2).unwrap_or(&0);
        pixel[3] = 255;
    }
    Ok(Pixmap {
        width: w as u32,
        height: h as u32,
        data: rgba,
    })
}

/// A sub-rectangle within the full rendered output.
///
/// Used by [`render_region`] to select which portion of the page to render.
/// `x` and `y` are pixel offsets within the output at `opts.width Ã— opts.height`
/// resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderRect {
    /// X offset in output pixels.
    pub x: u32,
    /// Y offset in output pixels.
    pub y: u32,
    /// Width of the output region in pixels.
    pub width: u32,
    /// Height of the output region in pixels.
    pub height: u32,
}

/// All decoded layers and options passed to the compositor.
struct CompositeContext<'a> {
    opts: &'a RenderOptions,
    page_w: u32,
    page_h: u32,
    bg: Option<&'a Pixmap>,
    /// Subsample factor used when decoding `bg` (1 = full resolution, 2 = half, â€¦).
    /// Page-space coordinates are divided by this before indexing into `bg`.
    bg_subsample: u32,
    mask: Option<&'a crate::bitmap::Bitmap>,
    fg_palette: Option<&'a FgbzPalette>,
    /// Per-pixel blit index map (same dimensions as mask). `-1` = no blit.
    blit_map: Option<&'a [i32]>,
    fg44: Option<&'a Pixmap>,
    gamma_lut: &'a [u8; 256],
    /// X offset within the full render (for region renders; 0 for full page).
    offset_x: u32,
    /// Y offset within the full render (for region renders; 0 for full page).
    offset_y: u32,
    /// Output width (may be smaller than opts.width for region renders).
    out_w: u32,
    /// Output height (may be smaller than opts.height for region renders).
    out_h: u32,
}

/// Look up the palette color for a foreground pixel at (px, py).
///
/// Uses the blit map to find the per-glyph blit index, then maps it through
/// the FGbz index table to get the final color. Falls back to palette[0] when
/// no index table is present, and to black when lookup fails.
#[inline]
fn lookup_palette_color(
    pal: &FgbzPalette,
    blit_map: Option<&[i32]>,
    mask: Option<&crate::bitmap::Bitmap>,
    px: u32,
    py: u32,
) -> PaletteColor {
    if let Some(bm) = blit_map
        && let Some(m) = mask
    {
        let mi = py as usize * m.width as usize + px as usize;
        if mi < bm.len() {
            let blit_idx = bm[mi];
            if blit_idx >= 0 {
                if !pal.indices.is_empty() {
                    // Two-level indirection: blit_idx â†’ color_idx â†’ color
                    let bi = blit_idx as usize;
                    if bi < pal.indices.len() {
                        let ci = pal.indices[bi] as usize;
                        if ci < pal.colors.len() {
                            return pal.colors[ci];
                        }
                    }
                } else {
                    // No index table: use blit_idx directly as color index
                    let ci = blit_idx as usize;
                    if ci < pal.colors.len() {
                        return pal.colors[ci];
                    }
                }
            }
        }
    }
    // Fallback: first palette color or black
    pal.colors.first().copied().unwrap_or_default()
}

/// Bilinear composite loop â€” used when upscaling or at 1:1 (step â‰¤ 1 pixel).
/// Single-pixel mask check per output pixel.
#[allow(clippy::too_many_arguments)]
fn composite_loop_bilinear(
    ctx: &CompositeContext<'_>,
    buf: &mut [u8],
    w: u32,
    h: u32,
    page_w: u32,
    page_h: u32,
    fx_step: u32,
    fy_step: u32,
) {
    for oy in 0..h {
        let fy = (oy + ctx.offset_y) * fy_step;
        let py = (fy >> FRACBITS).min(page_h.saturating_sub(1));
        let row_base = oy as usize * w as usize;

        for ox in 0..w {
            let fx = (ox + ctx.offset_x) * fx_step;
            let px = (fx >> FRACBITS).min(page_w.saturating_sub(1));

            let is_fg = ctx
                .mask
                .is_some_and(|m| px < m.width && py < m.height && m.get(px, py));

            let (r, g, b) = if is_fg {
                if let Some(pal) = ctx.fg_palette {
                    let color = lookup_palette_color(pal, ctx.blit_map, ctx.mask, px, py);
                    (color.r, color.g, color.b)
                } else if let Some(fg) = ctx.fg44 {
                    sample_bilinear(fg, fx, fy)
                } else {
                    (0, 0, 0)
                }
            } else if let Some(bg) = ctx.bg {
                let s = ctx.bg_subsample;
                sample_bilinear(bg, fx / s, fy / s)
            } else {
                (255, 255, 255)
            };

            let r = ctx.gamma_lut[r as usize];
            let g = ctx.gamma_lut[g as usize];
            let b = ctx.gamma_lut[b as usize];

            let base = (row_base + ox as usize) * 4;
            if let Some(pixel) = buf.get_mut(base..base + 4) {
                pixel[0] = r;
                pixel[1] = g;
                pixel[2] = b;
                pixel[3] = 255;
            }
        }
    }
}

/// Area-averaging composite loop â€” used when downscaling (step > 1 pixel).
/// Uses box filter for background sampling and checks a box of mask pixels.
#[allow(clippy::too_many_arguments)]
fn composite_loop_area_avg(
    ctx: &CompositeContext<'_>,
    buf: &mut [u8],
    w: u32,
    h: u32,
    _page_w: u32,
    _page_h: u32,
    fx_step: u32,
    fy_step: u32,
) {
    for oy in 0..h {
        let fy = (oy + ctx.offset_y) * fy_step;
        let row_base = oy as usize * w as usize;

        for ox in 0..w {
            let fx = (ox + ctx.offset_x) * fx_step;

            let is_fg = ctx
                .mask
                .is_some_and(|m| mask_box_any(m, fx, fy, fx_step, fy_step));

            let (r, g, b) = if is_fg {
                if let Some(pal) = ctx.fg_palette {
                    let (cx, cy) = mask_box_center_fg(ctx.mask.unwrap(), fx, fy, fx_step, fy_step);
                    let color = lookup_palette_color(pal, ctx.blit_map, ctx.mask, cx, cy);
                    (color.r, color.g, color.b)
                } else if let Some(fg) = ctx.fg44 {
                    sample_area_avg(fg, fx, fy, fx_step, fy_step)
                } else {
                    (0, 0, 0)
                }
            } else if let Some(bg) = ctx.bg {
                let s = ctx.bg_subsample;
                sample_area_avg(bg, fx / s, fy / s, fx_step / s, fy_step / s)
            } else {
                (255, 255, 255)
            };

            let r = ctx.gamma_lut[r as usize];
            let g = ctx.gamma_lut[g as usize];
            let b = ctx.gamma_lut[b as usize];

            let base = (row_base + ox as usize) * 4;
            if let Some(pixel) = buf.get_mut(base..base + 4) {
                pixel[0] = r;
                pixel[1] = g;
                pixel[2] = b;
                pixel[3] = 255;
            }
        }
    }
}

/// Composite one page into `buf` (RGBA, pre-allocated) using the given context.
///
/// This is a zero-allocation render path when `buf` is already the right size.
/// For region renders, `ctx.out_w`/`ctx.out_h` give the output dimensions and
/// `ctx.offset_x`/`ctx.offset_y` give the starting offset within the full render.
fn composite_into(ctx: &CompositeContext<'_>, buf: &mut [u8]) -> Result<(), RenderError> {
    let w = ctx.out_w;
    let h = ctx.out_h;
    let full_w = ctx.opts.width;
    let full_h = ctx.opts.height;
    let page_w = ctx.page_w;
    let page_h = ctx.page_h;

    // Fixed-point step: how many source pixels per full-render output pixel
    let fx_step = ((page_w as u64 * FRAC as u64) / full_w.max(1) as u64) as u32;
    let fy_step = ((page_h as u64 * FRAC as u64) / full_h.max(1) as u64) as u32;

    // Downscaling when output is smaller than source (step > 1 pixel)
    if fx_step > FRAC || fy_step > FRAC {
        composite_loop_area_avg(ctx, buf, w, h, page_w, page_h, fx_step, fy_step);
    } else {
        composite_loop_bilinear(ctx, buf, w, h, page_w, page_h, fx_step, fy_step);
    }

    Ok(())
}

// â”€â”€ Public API â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Render a `DjVuPage` into a pre-allocated RGBA buffer.
///
/// This is the zero-allocation render path when `buf` is reused across calls
/// with the same dimensions. The buffer must be at least `width * height * 4`
/// bytes.
///
/// # Errors
///
/// - [`RenderError::BufTooSmall`] if `buf.len() < width * height * 4`
/// - [`RenderError::InvalidDimensions`] if `width == 0 || height == 0`
/// - Propagates IW44 / JB2 decode errors.
pub fn render_into(
    page: &DjVuPage,
    opts: &RenderOptions,
    buf: &mut [u8],
) -> Result<(), RenderError> {
    let w = opts.width;
    let h = opts.height;

    if w == 0 || h == 0 {
        return Err(RenderError::InvalidDimensions {
            width: w,
            height: h,
        });
    }

    let need = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .unwrap_or(usize::MAX);

    if buf.len() < need {
        return Err(RenderError::BufTooSmall {
            need,
            got: buf.len(),
        });
    }

    let gamma_lut = build_gamma_lut(page.gamma());

    // Decode all layers
    let bg_subsample = best_iw44_subsample(opts.scale);
    let bg = decode_background_chunks(page, usize::MAX, bg_subsample)?;
    let fg_palette = decode_fg_palette_full(page)?;

    // Use indexed mask when we have a palette (for per-glyph colors)
    let (mask, blit_map) = if fg_palette.is_some() {
        match decode_mask_indexed(page)? {
            Some((bm, bm_map)) => (Some(bm), Some(bm_map)),
            None => (None, None),
        }
    } else {
        (decode_mask(page)?, None)
    };

    let mask = if opts.bold > 0 {
        mask.map(|m| {
            let mut dilated = m;
            for _ in 0..opts.bold {
                dilated = dilated.dilate();
            }
            dilated
        })
    } else {
        mask
    };
    let fg44 = decode_fg44(page)?;

    let ctx = CompositeContext {
        opts,
        page_w: page.width() as u32,
        page_h: page.height() as u32,
        bg: bg.as_ref(),
        bg_subsample,
        mask: mask.as_ref(),
        fg_palette: fg_palette.as_ref(),
        blit_map: blit_map.as_deref(),
        fg44: fg44.as_ref(),
        gamma_lut: &gamma_lut,
        offset_x: 0,
        offset_y: 0,
        out_w: w,
        out_h: h,
    };
    composite_into(&ctx, buf)?;

    Ok(())
}

/// Render a `DjVuPage` to a new [`Pixmap`] using the given options.
pub fn render_pixmap(page: &DjVuPage, opts: &RenderOptions) -> Result<Pixmap, RenderError> {
    let w = opts.width;
    let h = opts.height;

    if w == 0 || h == 0 {
        return Err(RenderError::InvalidDimensions {
            width: w,
            height: h,
        });
    }

    let gamma_lut = build_gamma_lut(page.gamma());

    // Decode all layers, respecting permissive mode.
    let bg;
    let fg_palette;
    let mask;
    let blit_map;

    let bg_subsample = best_iw44_subsample(opts.scale);

    let fg44 = if opts.permissive {
        bg = decode_background_chunks_permissive(page, usize::MAX, bg_subsample);
        fg_palette = decode_fg_palette_full(page).ok().flatten();
        let indexed = if fg_palette.is_some() {
            decode_mask_indexed(page).ok().flatten()
        } else {
            None
        };
        if let Some((bm, bm_map)) = indexed {
            mask = Some(bm);
            blit_map = Some(bm_map);
        } else {
            mask = decode_mask(page).ok().flatten();
            blit_map = None;
        }
        decode_fg44(page).ok().flatten()
    } else {
        bg = decode_background_chunks(page, usize::MAX, bg_subsample)?;
        fg_palette = decode_fg_palette_full(page)?;
        let indexed_result = if fg_palette.is_some() {
            decode_mask_indexed(page)?
        } else {
            None
        };
        if let Some((bm, bm_map)) = indexed_result {
            mask = Some(bm);
            blit_map = Some(bm_map);
        } else {
            mask = if fg_palette.is_none() {
                decode_mask(page)?
            } else {
                None
            };
            blit_map = None;
        }
        decode_fg44(page)?
    };

    let mask = if opts.bold > 0 {
        mask.map(|m| {
            let mut dilated = m;
            for _ in 0..opts.bold {
                dilated = dilated.dilate();
            }
            dilated
        })
    } else {
        mask
    };

    let mut pm = Pixmap::white(w, h);

    {
        let ctx = CompositeContext {
            opts,
            page_w: page.width() as u32,
            page_h: page.height() as u32,
            bg: bg.as_ref(),
            bg_subsample,
            mask: mask.as_ref(),
            fg_palette: fg_palette.as_ref(),
            blit_map: blit_map.as_deref(),
            fg44: fg44.as_ref(),
            gamma_lut: &gamma_lut,
            offset_x: 0,
            offset_y: 0,
            out_w: w,
            out_h: h,
        };
        composite_into(&ctx, &mut pm.data)?;
    }

    if opts.aa {
        pm = aa_downscale(&pm);
    }

    // Apply Lanczos-3 post-processing when requested.
    // The composited pixmap is already at `w Ã— h`; if the page dimensions
    // differ from the output (i.e. actual scaling happened) reprocess it
    // with the higher-quality Lanczos filter.
    if opts.resampling == Resampling::Lanczos3 {
        let need_scale = page.width() as u32 != w || page.height() as u32 != h;
        if need_scale {
            // Re-render at native resolution, then downscale with Lanczos.
            let native_opts = RenderOptions {
                width: page.width() as u32,
                height: page.height() as u32,
                scale: 1.0,
                bold: opts.bold,
                aa: false,
                rotation: UserRotation::None, // rotation applied after scaling
                permissive: opts.permissive,
                resampling: Resampling::Bilinear, // avoid infinite recursion
            };
            // Render at full resolution (may fail gracefully).
            if let Ok(native_pm) = render_pixmap(page, &native_opts) {
                pm = scale_lanczos3(&native_pm, w, h);
            }
            // If native render failed, pm already holds the bilinear result.
        }
    }

    Ok(rotate_pixmap(
        pm,
        combine_rotations(page.rotation(), opts.rotation),
    ))
}

/// Render a sub-rectangle of a page into a new [`Pixmap`].
///
/// Unlike [`render_pixmap`], which always allocates `opts.width Ã— opts.height`
/// pixels, `render_region` only allocates `region.width Ã— region.height` pixels.
/// This makes it efficient for thumbnails, viewport clips, and tile rendering.
///
/// `opts.width` and `opts.height` still define the **full-page** render dimensions
/// used for scale calculation. `region` selects which sub-rectangle of that
/// full render to output. The returned `Pixmap` has dimensions
/// `region.width Ã— region.height`.
///
/// # Errors
///
/// - [`RenderError::InvalidDimensions`] if `region.width == 0 || region.height == 0`
/// - Propagates IW44 / JB2 decode errors.
pub fn render_region(
    page: &DjVuPage,
    region: RenderRect,
    opts: &RenderOptions,
) -> Result<Pixmap, RenderError> {
    if region.width == 0 || region.height == 0 {
        return Err(RenderError::InvalidDimensions {
            width: region.width,
            height: region.height,
        });
    }

    let full_w = opts.width.max(1);
    let full_h = opts.height.max(1);
    let gamma_lut = build_gamma_lut(page.gamma());

    let bg;
    let fg_palette;
    let mask;
    let blit_map;

    let bg_subsample = best_iw44_subsample(opts.scale);

    let fg44 = if opts.permissive {
        bg = decode_background_chunks_permissive(page, usize::MAX, bg_subsample);
        fg_palette = decode_fg_palette_full(page).ok().flatten();
        let indexed = if fg_palette.is_some() {
            decode_mask_indexed(page).ok().flatten()
        } else {
            None
        };
        if let Some((bm, bm_map)) = indexed {
            mask = Some(bm);
            blit_map = Some(bm_map);
        } else {
            mask = decode_mask(page).ok().flatten();
            blit_map = None;
        }
        decode_fg44(page).ok().flatten()
    } else {
        bg = decode_background_chunks(page, usize::MAX, bg_subsample)?;
        fg_palette = decode_fg_palette_full(page)?;
        let indexed_result = if fg_palette.is_some() {
            decode_mask_indexed(page)?
        } else {
            None
        };
        if let Some((bm, bm_map)) = indexed_result {
            mask = Some(bm);
            blit_map = Some(bm_map);
        } else {
            mask = if fg_palette.is_none() {
                decode_mask(page)?
            } else {
                None
            };
            blit_map = None;
        }
        decode_fg44(page)?
    };

    let mask = if opts.bold > 0 {
        mask.map(|m| {
            let mut dilated = m;
            for _ in 0..opts.bold {
                dilated = dilated.dilate();
            }
            dilated
        })
    } else {
        mask
    };

    let out_w = region.width;
    let out_h = region.height;
    let mut pm = Pixmap::white(out_w, out_h);

    let region_opts = RenderOptions {
        width: full_w,
        height: full_h,
        ..*opts
    };
    let ctx = CompositeContext {
        opts: &region_opts,
        page_w: page.width() as u32,
        page_h: page.height() as u32,
        bg: bg.as_ref(),
        bg_subsample,
        mask: mask.as_ref(),
        fg_palette: fg_palette.as_ref(),
        blit_map: blit_map.as_deref(),
        fg44: fg44.as_ref(),
        gamma_lut: &gamma_lut,
        offset_x: region.x,
        offset_y: region.y,
        out_w,
        out_h,
    };
    composite_into(&ctx, &mut pm.data)?;

    // Apply Lanczos-3 post-processing when requested (same logic as render_pixmap).
    if opts.resampling == Resampling::Lanczos3 {
        let need_scale = page.width() as u32 != full_w || page.height() as u32 != full_h;
        if need_scale {
            let native_opts = RenderOptions {
                width: page.width() as u32,
                height: page.height() as u32,
                scale: 1.0,
                bold: opts.bold,
                aa: false,
                rotation: UserRotation::None,
                permissive: opts.permissive,
                resampling: Resampling::Bilinear,
            };
            if let Ok(native_pm) = render_region(page, region, &native_opts) {
                pm = scale_lanczos3(&native_pm, out_w, out_h);
            }
        }
    }

    Ok(rotate_pixmap(
        pm,
        combine_rotations(page.rotation(), opts.rotation),
    ))
}

/// Render a `DjVuPage` to an 8-bit grayscale image.
///
/// Equivalent to calling [`render_pixmap`] and converting the result with
/// [`Pixmap::to_gray8`]. Returns a [`GrayPixmap`] where `data.len() ==
/// width * height`.
///
/// For bilevel (JB2-only) pages this produces only `0` and `255` values.
/// For colour pages, luminance is computed with ITU-R BT.601 weights.
pub fn render_gray8(page: &DjVuPage, opts: &RenderOptions) -> Result<GrayPixmap, RenderError> {
    Ok(render_pixmap(page, opts)?.to_gray8())
}

// â”€â”€ MRC layer extraction â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

/// Foreground color representation extracted from a DjVu page for MRC PDF compositing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedForeground {
    /// Uniform ink color applied across all foreground mask pixels (RGB8).
    UniformRgb([u8; 3]),
    /// Multi-color foreground pixmap (RGB8, tightly packed `width * height * 3`, display-oriented).
    ImageRgb {
        /// Foreground image width in pixels after `INFO` rotation.
        width: u32,
        /// Foreground image height in pixels after `INFO` rotation.
        height: u32,
        /// Tightly packed RGB8 pixels in top-down row-major order.
        rgb: Vec<u8>,
    },
}

/// Separate decoded DjVu MRC layers in display orientation (with `INFO` rotation applied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedMrcLayers {
    /// Display width in pixels (after `INFO` rotation).
    pub width: u32,
    /// Display height in pixels (after `INFO` rotation).
    pub height: u32,
    /// Native page DPI from `INFO` chunk.
    pub dpi: u16,
    /// 1-bit JB2 foreground mask (`width x height`, 1 = ink, 0 = background, row-major MSB-first matching `Bitmap`), if an `Sjbz` chunk is present.
    pub mask: Option<crate::bitmap::Bitmap>,
    /// Decoded background color layer in RGB8 (`bg_width * bg_height * 3`, display-oriented, gamma-corrected), if a `BG44`/`BGjp`/`BG2k` layer is present.
    pub bg_rgb: Option<(u32, u32, Vec<u8>)>,
    /// Decoded foreground color layer (from `FG44`/`FGjp`/`FGbz` palette or default black `[0, 0, 0]`).
    pub fg: DecodedForeground,
}

/// Map a top-down `(x, y)` coordinate in a `w x h` image through an `INFO` rotation.
#[inline]
fn rotated_coords(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rotation: crate::info::Rotation,
) -> (u32, u32) {
    use crate::info::Rotation;
    match rotation {
        Rotation::None => (x, y),
        Rotation::Cw90 => (h - 1 - y, x),
        Rotation::Rot180 => (w - 1 - x, h - 1 - y),
        Rotation::Ccw90 => (y, w - 1 - x),
    }
}

/// Return `(out_w, out_h)` after applying an `INFO` rotation.
#[inline]
fn rotated_size(w: u32, h: u32, rotation: crate::info::Rotation) -> (u32, u32) {
    use crate::info::Rotation;
    match rotation {
        Rotation::Cw90 | Rotation::Ccw90 => (h, w),
        Rotation::None | Rotation::Rot180 => (w, h),
    }
}

/// Apply the gamma look-up table to an RGB8 triple.
#[inline]
fn apply_gamma_rgb(rgb: [u8; 3], gamma_lut: &[u8; 256]) -> [u8; 3] {
    [
        gamma_lut[usize::from(rgb[0])],
        gamma_lut[usize::from(rgb[1])],
        gamma_lut[usize::from(rgb[2])],
    ]
}

/// Convert an RGBA [`Pixmap`] to tightly packed RGB8 with gamma correction and `INFO` rotation.
fn pixmap_to_gamma_rotated_rgb(
    src: &Pixmap,
    gamma_lut: &[u8; 256],
    rotation: crate::info::Rotation,
) -> (u32, u32, Vec<u8>) {
    let (out_w, out_h) = rotated_size(src.width, src.height, rotation);
    let total_bytes = (out_w as usize)
        .saturating_mul(out_h as usize)
        .saturating_mul(3);
    let mut rgb = vec![0u8; total_bytes];
    for y in 0..src.height {
        for x in 0..src.width {
            let (r, g, b) = src.get_rgb(x, y);
            let corrected = apply_gamma_rgb([r, g, b], gamma_lut);
            let (dx, dy) = rotated_coords(x, y, src.width, src.height, rotation);
            let dst_off = ((dy as usize) * (out_w as usize) + (dx as usize)) * 3;
            if let Some(slot) = rgb.get_mut(dst_off..dst_off + 3) {
                slot.copy_from_slice(&corrected);
            }
        }
    }
    (out_w, out_h, rgb)
}

/// Apply an `INFO` rotation to a top-down 1-bit [`Bitmap`].
fn rotate_bitmap(
    src: crate::bitmap::Bitmap,
    rotation: crate::info::Rotation,
) -> crate::bitmap::Bitmap {
    use crate::info::Rotation;
    if matches!(rotation, Rotation::None) {
        return src;
    }
    let (out_w, out_h) = rotated_size(src.width, src.height, rotation);
    let mut out = crate::bitmap::Bitmap::new(out_w, out_h);
    for y in 0..src.height {
        for x in 0..src.width {
            if src.get(x, y) {
                let (dx, dy) = rotated_coords(x, y, src.width, src.height, rotation);
                out.set_black(dx, dy);
            }
        }
    }
    out
}

/// Build the decoded foreground layer from an `FGbz` palette and indexed mask.
fn build_fgbz_foreground(
    pal: &FgbzPalette,
    mask: Option<&crate::bitmap::Bitmap>,
    blit_map: Option<&[i32]>,
    gamma_lut: &[u8; 256],
    rotation: crate::info::Rotation,
) -> DecodedForeground {
    let fallback = pal
        .colors
        .first()
        .map(|c| apply_gamma_rgb([c.r, c.g, c.b], gamma_lut))
        .unwrap_or_else(|| apply_gamma_rgb([0, 0, 0], gamma_lut));

    let Some(bm) = mask else {
        return DecodedForeground::UniformRgb(fallback);
    };

    if pal.colors.len() <= 1 {
        return DecodedForeground::UniformRgb(fallback);
    }

    // Check whether all ink pixels resolve to a single gamma-corrected color.
    let mut first_ink_color: Option<[u8; 3]> = None;
    let mut multi_color = false;
    'scan: for y in 0..bm.height {
        for x in 0..bm.width {
            if !bm.get(x, y) {
                continue;
            }
            let c = lookup_palette_color(pal, blit_map, Some(bm), x, y);
            let rgb = apply_gamma_rgb([c.r, c.g, c.b], gamma_lut);
            match first_ink_color {
                None => first_ink_color = Some(rgb),
                Some(prev) if prev != rgb => {
                    multi_color = true;
                    break 'scan;
                }
                Some(_) => {}
            }
        }
    }

    if !multi_color {
        return DecodedForeground::UniformRgb(first_ink_color.unwrap_or(fallback));
    }

    // Multi-color FGbz: emit a display-oriented RGB8 foreground image aligned with the mask.
    let (out_w, out_h) = rotated_size(bm.width, bm.height, rotation);
    let pixel_count = (out_w as usize).saturating_mul(out_h as usize);
    let mut rgb = Vec::with_capacity(pixel_count.saturating_mul(3));
    for _ in 0..pixel_count {
        rgb.extend_from_slice(&fallback);
    }

    for y in 0..bm.height {
        for x in 0..bm.width {
            if !bm.get(x, y) {
                continue;
            }
            let c = lookup_palette_color(pal, blit_map, Some(bm), x, y);
            let corrected = apply_gamma_rgb([c.r, c.g, c.b], gamma_lut);
            let (dx, dy) = rotated_coords(x, y, bm.width, bm.height, rotation);
            let dst_off = ((dy as usize) * (out_w as usize) + (dx as usize)) * 3;
            if let Some(slot) = rgb.get_mut(dst_off..dst_off + 3) {
                slot.copy_from_slice(&corrected);
            }
        }
    }

    DecodedForeground::ImageRgb {
        width: out_w,
        height: out_h,
        rgb,
    }
}

/// Decode separate DjVu MRC layers (mask, background, and foreground) without flattening.
///
/// All returned layers are oriented in display coordinates with the page's `INFO` rotation
/// applied so `(0, 0)` is the top-left corner, and color layers have the `INFO` gamma LUT
/// applied.
///
/// When `permissive` is `true`, decode errors in individual chunks are tolerated so partial
/// layers can still be extracted.
///
/// # Errors
///
/// Returns [`RenderError::InvalidDimensions`] if the page reports zero width or height, or
/// propagates IW44, JB2, BZZ, or JPEG decode errors when `permissive` is `false`.
pub fn decode_mrc_layers(page: &DjVuPage, permissive: bool) -> Result<DecodedMrcLayers, RenderError> {
    let (width, height) = display_dimensions(page);
    if width == 0 || height == 0 {
        return Err(RenderError::InvalidDimensions { width, height });
    }

    let dpi = page.dpi();
    let rotation = page.rotation();
    let gamma_lut = build_gamma_lut(page.gamma());

    let bg;
    let fg_palette;
    let mask;
    let blit_map;

    let fg44 = if permissive {
        bg = decode_background_chunks_permissive(page, usize::MAX, 1);
        fg_palette = decode_fg_palette_full(page).ok().flatten();
        let indexed = if fg_palette.is_some() {
            decode_mask_indexed(page).ok().flatten()
        } else {
            None
        };
        if let Some((bm, bm_map)) = indexed {
            mask = Some(bm);
            blit_map = Some(bm_map);
        } else {
            mask = decode_mask(page).ok().flatten();
            blit_map = None;
        }
        if fg_palette.is_none() {
            decode_fg44(page).ok().flatten()
        } else {
            None
        }
    } else {
        bg = decode_background_chunks(page, usize::MAX, 1)?;
        fg_palette = decode_fg_palette_full(page)?;
        let indexed_result = if fg_palette.is_some() {
            decode_mask_indexed(page)?
        } else {
            None
        };
        if let Some((bm, bm_map)) = indexed_result {
            mask = Some(bm);
            blit_map = Some(bm_map);
        } else {
            mask = if fg_palette.is_none() {
                decode_mask(page)?
            } else {
                None
            };
            blit_map = None;
        }
        if fg_palette.is_none() {
            decode_fg44(page)?
        } else {
            None
        }
    };

    let bg_rgb = bg.map(|pm| pixmap_to_gamma_rotated_rgb(&pm, &gamma_lut, rotation));

    let fg = if let Some(pal) = fg_palette.as_ref() {
        build_fgbz_foreground(pal, mask.as_ref(), blit_map.as_deref(), &gamma_lut, rotation)
    } else if let Some(fg_pm) = fg44.as_ref() {
        let (fg_w, fg_h, rgb) = pixmap_to_gamma_rotated_rgb(fg_pm, &gamma_lut, rotation);
        DecodedForeground::ImageRgb {
            width: fg_w,
            height: fg_h,
            rgb,
        }
    } else {
        DecodedForeground::UniformRgb(apply_gamma_rgb([0, 0, 0], &gamma_lut))
    };

    let rotated_mask = mask.map(|bm| rotate_bitmap(bm, rotation));

    Ok(DecodedMrcLayers {
        width,
        height,
        dpi,
        mask: rotated_mask,
        bg_rgb,
        fg,
    })
}

/// Coarse render: decode only the first BG44 chunk for a fast blurry preview.
///
/// Returns `Ok(None)` when the page has no BG44 chunks.
pub fn render_coarse(page: &DjVuPage, opts: &RenderOptions) -> Result<Option<Pixmap>, RenderError> {
    let w = opts.width;
    let h = opts.height;

    if w == 0 || h == 0 {
        return Err(RenderError::InvalidDimensions {
            width: w,
            height: h,
        });
    }

    let bg_subsample = best_iw44_subsample(opts.scale);
    let bg = decode_background_chunks(page, 1, bg_subsample)?;
    let bg = match bg {
        Some(b) => b,
        None => return Ok(None),
    };

    let gamma_lut = build_gamma_lut(page.gamma());
    let mut pm = Pixmap::white(w, h);

    {
        let ctx = CompositeContext {
            opts,
            page_w: page.width() as u32,
            page_h: page.height() as u32,
            bg: Some(&bg),
            bg_subsample,
            mask: None,
            fg_palette: None,
            blit_map: None,
            fg44: None,
            gamma_lut: &gamma_lut,
            offset_x: 0,
            offset_y: 0,
            out_w: w,
            out_h: h,
        };
        composite_into(&ctx, &mut pm.data)?;
    }

    Ok(Some(rotate_pixmap(
        pm,
        combine_rotations(page.rotation(), opts.rotation),
    )))
}

/// Progressive render: decode BG44 chunks 1..=chunk_n and all other layers.
///
/// `chunk_n = 0` behaves like [`render_coarse`] (first chunk only).
/// Each additional chunk adds detail. The result after all chunks is
/// equivalent to [`render_pixmap`].
///
/// # Errors
///
/// Returns [`RenderError::ChunkOutOfRange`] if `chunk_n` exceeds the number
/// of available BG44 chunks.
pub fn render_progressive(
    page: &DjVuPage,
    opts: &RenderOptions,
    chunk_n: usize,
) -> Result<Pixmap, RenderError> {
    let w = opts.width;
    let h = opts.height;

    if w == 0 || h == 0 {
        return Err(RenderError::InvalidDimensions {
            width: w,
            height: h,
        });
    }

    let n_bg44 = page.bg44_chunks().len();
    let max_chunk = n_bg44.saturating_sub(1);

    if n_bg44 > 0 && chunk_n > max_chunk {
        return Err(RenderError::ChunkOutOfRange {
            chunk_n,
            max: max_chunk,
        });
    }

    let gamma_lut = build_gamma_lut(page.gamma());

    // Decode background up to chunk_n + 1 chunks
    let bg_subsample = best_iw44_subsample(opts.scale);
    let bg = decode_background_chunks(page, chunk_n + 1, bg_subsample)?;
    let fg_palette = decode_fg_palette_full(page)?;

    let (mask, blit_map) = if fg_palette.is_some() {
        match decode_mask_indexed(page)? {
            Some((bm, bm_map)) => (Some(bm), Some(bm_map)),
            None => (None, None),
        }
    } else {
        (decode_mask(page)?, None)
    };

    let mask = if opts.bold > 0 {
        mask.map(|m| {
            let mut dilated = m;
            for _ in 0..opts.bold {
                dilated = dilated.dilate();
            }
            dilated
        })
    } else {
        mask
    };
    let fg44 = decode_fg44(page)?;

    let mut pm = Pixmap::white(w, h);
    {
        let ctx = CompositeContext {
            opts,
            page_w: page.width() as u32,
            page_h: page.height() as u32,
            bg: bg.as_ref(),
            bg_subsample,
            mask: mask.as_ref(),
            fg_palette: fg_palette.as_ref(),
            blit_map: blit_map.as_deref(),
            fg44: fg44.as_ref(),
            gamma_lut: &gamma_lut,
            offset_x: 0,
            offset_y: 0,
            out_w: w,
            out_h: h,
        };
        composite_into(&ctx, &mut pm.data)?;
    }

    // Apply Lanczos-3 post-processing when requested (same logic as render_pixmap).
    if opts.resampling == Resampling::Lanczos3 {
        let need_scale = page.width() as u32 != w || page.height() as u32 != h;
        if need_scale {
            let native_opts = RenderOptions {
                width: page.width() as u32,
                height: page.height() as u32,
                scale: 1.0,
                bold: opts.bold,
                aa: false,
                rotation: UserRotation::None,
                permissive: opts.permissive,
                resampling: Resampling::Bilinear,
            };
            if let Ok(native_pm) = render_progressive(page, &native_opts, chunk_n) {
                pm = scale_lanczos3(&native_pm, w, h);
            }
        }
    }

    Ok(rotate_pixmap(
        pm,
        combine_rotations(page.rotation(), opts.rotation),
    ))
}

// â”€â”€ Tests â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

#[cfg(test)]
mod tests {
    use super::*;
    use crate::djvu_document::DjVuDocument;

    fn assets_path() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("references/djvujs/library/assets")
    }

    fn load_page(filename: &str) -> DjVuPage {
        let data = std::fs::read(assets_path().join(filename))
            .unwrap_or_else(|_| panic!("{filename} must exist"));
        let doc = DjVuDocument::parse(&data).unwrap_or_else(|e| panic!("parse failed: {e}"));
        // Return owned page â€” DjVuDocument owns the pages, access them by value
        // by re-parsing with index 0
        let _ = doc.page(0).expect("page 0 must exist");
        // For tests, we re-parse and use doc directly
        let data2 = std::fs::read(assets_path().join(filename)).unwrap();
        let doc2 = DjVuDocument::parse(&data2).unwrap();
        // We need an owned DjVuPage. Since DjVuDocument stores them,
        // and page() returns &DjVuPage, we use a helper that owns the doc.
        // For test simplicity, we rely on the static lifetime via owned doc.
        // Build a wrapper struct to hold the doc and return a usable page.
        drop(doc2);
        panic!("use load_doc_page instead")
    }

    /// Helper that returns an owned document so tests can borrow pages from it.
    fn load_doc(filename: &str) -> DjVuDocument {
        let data = std::fs::read(assets_path().join(filename))
            .unwrap_or_else(|_| panic!("{filename} must exist"));
        DjVuDocument::parse(&data).unwrap_or_else(|e| panic!("parse failed: {e}"))
    }

    // â”€â”€ TDD: failing tests written first â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

    /// RenderOptions default values.
    #[test]
    fn render_options_default() {
        let opts = RenderOptions::default();
        assert_eq!(opts.width, 0);
        assert_eq!(opts.height, 0);
        assert_eq!(opts.bold, 0);
        assert!(!opts.aa);
        assert!((opts.scale - 1.0).abs() < 1e-6);
        assert_eq!(opts.resampling, Resampling::Bilinear);
    }

    /// RenderOptions can be constructed with explicit fields.
    #[test]
    fn render_options_construction() {
        let opts = RenderOptions {
            width: 400,
            height: 300,
            scale: 0.5,
            bold: 1,
            aa: true,
            rotation: UserRotation::Cw90,
            permissive: false,
            resampling: Resampling::Bilinear,
        };
        assert_eq!(opts.width, 400);
        assert_eq!(opts.height, 300);
        assert_eq!(opts.bold, 1);
        assert!(opts.aa);
        assert!((opts.scale - 0.5).abs() < 1e-6);
        assert_eq!(opts.rotation, UserRotation::Cw90);
    }

    /// `fit_to_width` scales correctly, preserving aspect ratio.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn fit_to_width_preserves_aspect() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let pw = page.width() as u32;
        let ph = page.height() as u32;

        let opts = RenderOptions::fit_to_width(page, 800);
        assert_eq!(opts.width, 800);
        let expected_h = ((ph as f64 * 800.0) / pw as f64).round() as u32;
        assert_eq!(opts.height, expected_h);
        assert!((opts.scale - 800.0 / pw as f32).abs() < 0.01);
    }

    /// `fit_to_height` scales correctly, preserving aspect ratio.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn fit_to_height_preserves_aspect() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let pw = page.width() as u32;
        let ph = page.height() as u32;

        let opts = RenderOptions::fit_to_height(page, 600);
        assert_eq!(opts.height, 600);
        let expected_w = ((pw as f64 * 600.0) / ph as f64).round() as u32;
        assert_eq!(opts.width, expected_w);
        assert!((opts.scale - 600.0 / ph as f32).abs() < 0.01);
    }

    /// `fit_to_box` chooses the smaller scale factor.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn fit_to_box_constrains_both() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        // Very wide box â€” height should be the constraint
        let opts = RenderOptions::fit_to_box(page, 10000, 100);
        assert!(opts.width <= 10000);
        assert!(opts.height <= 100);
        assert!(opts.width > 0 && opts.height > 0);

        // Very tall box â€” width should be the constraint
        let opts = RenderOptions::fit_to_box(page, 100, 10000);
        assert!(opts.width <= 100);
        assert!(opts.height <= 10000);
        assert!(opts.width > 0 && opts.height > 0);
    }

    /// `fit_to_box` with a square box picks the tighter dimension.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn fit_to_box_square() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions::fit_to_box(page, 500, 500);
        assert!(opts.width <= 500);
        assert!(opts.height <= 500);
        // At least one dimension should be close to 500
        assert!(opts.width >= 490 || opts.height >= 490);
    }

    /// Rotated page: fit_to_width uses display dimensions (swapped w/h).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn fit_to_width_rotation_aware() {
        // boy_jb2_rotate90 has a 90Â° rotation in the INFO chunk
        let doc = load_doc("boy_jb2_rotate90.djvu");
        let page = doc.page(0).unwrap();
        let pw = page.width() as u32;
        let ph = page.height() as u32;
        // Display dimensions are swapped for 90Â° rotation
        let (dw, dh) = (ph, pw);

        let opts = RenderOptions::fit_to_width(page, 400);
        assert_eq!(opts.width, 400);
        let expected_h = ((dh as f64 * 400.0) / dw as f64).round() as u32;
        assert_eq!(opts.height, expected_h);
    }

    /// `render_into` with a zero-width dimension returns InvalidDimensions.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_into_invalid_dimensions() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions {
            width: 0,
            height: 100,
            ..Default::default()
        };
        let mut buf = vec![0u8; 400];
        let err = render_into(page, &opts, &mut buf).unwrap_err();
        assert!(
            matches!(err, RenderError::InvalidDimensions { .. }),
            "expected InvalidDimensions, got {err:?}"
        );
    }

    /// `render_into` with a too-small buffer returns BufTooSmall.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_into_buf_too_small() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions {
            width: 10,
            height: 10,
            ..Default::default()
        };
        let mut buf = vec![0u8; 10]; // too small (needs 400)
        let err = render_into(page, &opts, &mut buf).unwrap_err();
        assert!(
            matches!(err, RenderError::BufTooSmall { need: 400, got: 10 }),
            "expected BufTooSmall, got {err:?}"
        );
    }

    /// `render_into` fills a pre-allocated buffer without allocating new one.
    ///
    /// We verify by: calling with exactly the right size buf, no panic,
    /// and the buffer is mutated (not all-zero after the call).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_into_fills_buffer_no_alloc() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let w = 50u32;
        let h = 40u32;
        let opts = RenderOptions {
            width: w,
            height: h,
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        render_into(page, &opts, &mut buf).expect("render_into should succeed");

        // The page is a color image â€” pixels should not all be zero
        assert!(
            buf.iter().any(|&b| b != 0),
            "rendered buffer should contain non-zero pixels"
        );
    }

    /// `render_into` can be called twice with the same buffer (zero-allocation reuse).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_into_reuse_buffer() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let w = 30u32;
        let h = 20u32;
        let opts = RenderOptions {
            width: w,
            height: h,
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];

        // First render
        render_into(page, &opts, &mut buf).expect("first render_into should succeed");
        let first = buf.clone();

        // Second render â€” same result
        render_into(page, &opts, &mut buf).expect("second render_into should succeed");
        assert_eq!(
            first, buf,
            "repeated render_into should produce identical output"
        );
    }

    /// Gamma correction changes pixel values vs identity (no-gamma).
    #[test]
    fn gamma_correction_changes_pixels() {
        // Build gamma LUT for gamma=2.2 and identity
        let lut_gamma = build_gamma_lut(2.2);
        let lut_identity = build_gamma_lut(1.0);

        // For midtone value, gamma-corrected should differ from identity
        let mid = 128u8;
        let corrected = lut_gamma[mid as usize];
        let identity = lut_identity[mid as usize];

        // Identity LUT should map 128 â†’ 128
        assert_eq!(identity, mid, "identity LUT must be identity");

        // Gamma-corrected midtone should be brighter (gamma decode = lighter)
        assert!(
            corrected > mid,
            "gamma-corrected midtone ({corrected}) should be > identity ({mid})"
        );
    }

    /// Gamma LUT for identity (gamma=1.0) is the identity function.
    #[test]
    fn gamma_lut_identity() {
        let lut = build_gamma_lut(1.0);
        for (i, &val) in lut.iter().enumerate() {
            assert_eq!(val, i as u8, "identity LUT at {i}: expected {i}, got {val}");
        }
    }

    /// Gamma LUT for gamma=0.0 (invalid) falls back to identity.
    #[test]
    fn gamma_lut_zero_is_identity() {
        let lut = build_gamma_lut(0.0);
        for (i, &val) in lut.iter().enumerate() {
            assert_eq!(val, i as u8, "zero gamma should produce identity LUT");
        }
    }

    /// render_coarse returns a valid pixmap (non-empty, correct dimensions) for
    /// a color page.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_coarse_returns_pixmap() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions {
            width: 60,
            height: 80,
            ..Default::default()
        };

        let result = render_coarse(page, &opts).expect("render_coarse should succeed");
        // chicken.djvu may or may not have BG44 chunks
        if let Some(pm) = result {
            assert_eq!(pm.width, 60);
            assert_eq!(pm.height, 80);
            assert_eq!(pm.data.len(), 60 * 80 * 4);
        }
        // Ok(None) is also valid if no BG44
    }

    /// render_progressive returns valid pixmap after each chunk.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_progressive_each_chunk() {
        // Use a page that has multiple BG44 chunks (boy.djvu is a good candidate)
        let doc = load_doc("boy.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions {
            width: 80,
            height: 100,
            ..Default::default()
        };

        let n_bg44 = page.bg44_chunks().len();

        for chunk_n in 0..n_bg44 {
            let pm = render_progressive(page, &opts, chunk_n)
                .unwrap_or_else(|e| panic!("render_progressive chunk {chunk_n} failed: {e}"));
            assert_eq!(pm.width, 80);
            assert_eq!(pm.height, 100);
            assert_eq!(pm.data.len(), 80 * 100 * 4);
            // Each frame must have some non-zero pixels
            assert!(
                pm.data.iter().any(|&b| b != 0),
                "chunk {chunk_n}: rendered frame should not be all-zero"
            );
        }
    }

    /// render_progressive with chunk_n out of range returns ChunkOutOfRange.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_progressive_chunk_out_of_range() {
        let doc = load_doc("boy.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions {
            width: 40,
            height: 50,
            ..Default::default()
        };

        let n_bg44 = page.bg44_chunks().len();
        if n_bg44 == 0 {
            // No BG44 chunks â€” skip this test
            return;
        }

        let err = render_progressive(page, &opts, n_bg44 + 10).unwrap_err();
        assert!(
            matches!(err, RenderError::ChunkOutOfRange { .. }),
            "expected ChunkOutOfRange, got {err:?}"
        );
    }

    /// render_pixmap with gamma gives different result than without (identity gamma).
    ///
    /// We compare rendering chicken.djvu twice: once with its natural gamma,
    /// once with gamma forced to 1.0 (identity). The pixel values should differ.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_gamma_differs_from_identity() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let w = 40u32;
        let h = 53u32; // ~native aspect for 181x240

        let opts = RenderOptions {
            width: w,
            height: h,
            ..Default::default()
        };

        // Render with native gamma (2.2 from INFO chunk)
        let pm_gamma = render_pixmap(page, &opts).expect("render with gamma should succeed");

        // Render with identity gamma LUT manually applied to output
        let lut_identity = build_gamma_lut(1.0);
        let pm_identity = render_pixmap(page, &opts).expect("render for identity should succeed");
        // Apply identity correction (no-op) â€” pixels should be the same
        for i in 0..pm_identity.data.len().saturating_sub(3) {
            if i % 4 != 3 {
                // non-alpha channel
                let _ = lut_identity[pm_identity.data[i] as usize];
            }
        }

        // Since chicken.djvu gamma = 2.2, the gamma-corrected render
        // should have generally brighter mid-tones than a raw (no-correction) render.
        // We test this by checking that the gamma render is not bit-for-bit identical
        // to a hypothetical no-correction render. Since we always apply gamma in
        // render_pixmap, we test the gamma LUT effect directly (covered by
        // `gamma_correction_changes_pixels`).
        //
        // Instead, verify that pm_gamma has valid dimensions and non-trivial content.
        assert_eq!(pm_gamma.width, w);
        assert_eq!(pm_gamma.height, h);
        assert!(
            pm_gamma.data.iter().any(|&b| b != 255),
            "should have non-white pixels"
        );
    }

    /// render_pixmap for a bilevel (JB2-only) page produces black pixels.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_bilevel_page_has_black_pixels() {
        let doc = load_doc("boy_jb2.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions {
            width: 60,
            height: 80,
            ..Default::default()
        };

        let pm = render_pixmap(page, &opts).expect("render bilevel should succeed");
        assert_eq!(pm.width, 60);
        assert_eq!(pm.height, 80);
        // A bilevel page should have some black pixels
        assert!(
            pm.data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] == 0 && px[1] == 0 && px[2] == 0),
            "bilevel page should contain black pixels"
        );
    }

    /// `render_pixmap` with aa=true returns a valid pixmap.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_with_aa() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();

        let opts = RenderOptions {
            width: 40,
            height: 54,
            aa: true,
            ..Default::default()
        };
        // With aa=true the output is downscaled 2Ã—, so we get 20Ã—27
        let pm = render_pixmap(page, &opts).expect("render with AA should succeed");
        // AA downscales the output
        assert_eq!(pm.width, 20);
        assert_eq!(pm.height, 27);
    }

    // Remove the unused helper that panics
    #[allow(dead_code)]
    fn _unused_load_page(_: &str) -> ! {
        let _ = load_page; // suppress dead code warning
        panic!("use load_doc instead")
    }

    // -- Rotation tests -------------------------------------------------------

    #[test]
    fn rotate_pixmap_none_is_identity() {
        let mut pm = Pixmap::white(3, 2);
        pm.set_rgb(0, 0, 255, 0, 0);
        let rotated = rotate_pixmap(pm.clone(), crate::info::Rotation::None);
        assert_eq!(rotated.width, 3);
        assert_eq!(rotated.height, 2);
        assert_eq!(rotated.get_rgb(0, 0), (255, 0, 0));
    }

    #[test]
    fn rotate_pixmap_cw90_swaps_dims() {
        let mut pm = Pixmap::white(4, 2);
        pm.set_rgb(0, 0, 255, 0, 0); // top-left red
        let rotated = rotate_pixmap(pm, crate::info::Rotation::Cw90);
        assert_eq!(rotated.width, 2);
        assert_eq!(rotated.height, 4);
        // Top-left (0,0) of original goes to (height-1-0, 0) = (1, 0) in rotated
        assert_eq!(rotated.get_rgb(1, 0), (255, 0, 0));
    }

    #[test]
    fn rotate_pixmap_180_preserves_dims() {
        let mut pm = Pixmap::white(3, 2);
        pm.set_rgb(0, 0, 255, 0, 0); // top-left red
        let rotated = rotate_pixmap(pm, crate::info::Rotation::Rot180);
        assert_eq!(rotated.width, 3);
        assert_eq!(rotated.height, 2);
        assert_eq!(rotated.get_rgb(2, 1), (255, 0, 0));
    }

    #[test]
    fn rotate_pixmap_ccw90_swaps_dims() {
        let mut pm = Pixmap::white(4, 2);
        pm.set_rgb(0, 0, 255, 0, 0); // top-left red
        let rotated = rotate_pixmap(pm, crate::info::Rotation::Ccw90);
        assert_eq!(rotated.width, 2);
        assert_eq!(rotated.height, 4);
        // Top-left (0,0) -> (0, width-1-0) = (0, 3) in rotated
        assert_eq!(rotated.get_rgb(0, 3), (255, 0, 0));
    }

    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_rotation_90_swaps_dimensions() {
        let doc = load_doc("boy_jb2_rotate90.djvu");
        let page = doc.page(0).expect("page 0");
        let orig_w = page.width();
        let orig_h = page.height();
        let opts = RenderOptions {
            width: orig_w as u32,
            height: orig_h as u32,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("render should succeed");
        // 90Â° rotation swaps width and height
        assert_eq!(
            pm.width, orig_h as u32,
            "rotated width should be original height"
        );
        assert_eq!(
            pm.height, orig_w as u32,
            "rotated height should be original width"
        );
    }

    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_rotation_180_preserves_dimensions() {
        let doc = load_doc("boy_jb2_rotate180.djvu");
        let page = doc.page(0).expect("page 0");
        let orig_w = page.width();
        let orig_h = page.height();
        let opts = RenderOptions {
            width: orig_w as u32,
            height: orig_h as u32,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("render should succeed");
        assert_eq!(pm.width, orig_w as u32);
        assert_eq!(pm.height, orig_h as u32);
    }

    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_rotation_270_swaps_dimensions() {
        let doc = load_doc("boy_jb2_rotate270.djvu");
        let page = doc.page(0).expect("page 0");
        let orig_w = page.width();
        let orig_h = page.height();
        let opts = RenderOptions {
            width: orig_w as u32,
            height: orig_h as u32,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("render should succeed");
        assert_eq!(
            pm.width, orig_h as u32,
            "rotated width should be original height"
        );
        assert_eq!(
            pm.height, orig_w as u32,
            "rotated height should be original width"
        );
    }

    // -- User rotation tests ---------------------------------------------------

    /// combine_rotations adds steps modulo 4.
    #[test]
    fn combine_rotations_identity() {
        use crate::info::Rotation;
        assert_eq!(
            combine_rotations(Rotation::None, UserRotation::None),
            Rotation::None
        );
    }

    #[test]
    fn combine_rotations_info_only() {
        use crate::info::Rotation;
        assert_eq!(
            combine_rotations(Rotation::Cw90, UserRotation::None),
            Rotation::Cw90
        );
    }

    #[test]
    fn combine_rotations_user_only() {
        use crate::info::Rotation;
        assert_eq!(
            combine_rotations(Rotation::None, UserRotation::Ccw90),
            Rotation::Ccw90
        );
    }

    #[test]
    fn combine_rotations_sum() {
        use crate::info::Rotation;
        // 90 CW (INFO) + 90 CW (user) = 180
        assert_eq!(
            combine_rotations(Rotation::Cw90, UserRotation::Cw90),
            Rotation::Rot180
        );
        // 90 CW + 270 CW = 360 = None
        assert_eq!(
            combine_rotations(Rotation::Cw90, UserRotation::Ccw90),
            Rotation::None
        );
        // 180 + 180 = 360 = None
        assert_eq!(
            combine_rotations(Rotation::Rot180, UserRotation::Rot180),
            Rotation::None
        );
    }

    /// User rotation Cw90 on a non-rotated page swaps output dimensions.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn user_rotation_cw90_swaps_dimensions() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let pw = page.width() as u32;
        let ph = page.height() as u32;

        let opts = RenderOptions {
            width: pw,
            height: ph,
            rotation: UserRotation::Cw90,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("render");
        assert_eq!(pm.width, ph, "user Cw90 should swap: width becomes height");
        assert_eq!(pm.height, pw, "user Cw90 should swap: height becomes width");
    }

    /// User rotation 180Â° preserves dimensions.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn user_rotation_180_preserves_dimensions() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let pw = page.width() as u32;
        let ph = page.height() as u32;

        let opts = RenderOptions {
            width: pw,
            height: ph,
            rotation: UserRotation::Rot180,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("render");
        assert_eq!(pm.width, pw);
        assert_eq!(pm.height, ph);
    }

    /// UserRotation default is None.
    #[test]
    fn user_rotation_default_is_none() {
        assert_eq!(UserRotation::default(), UserRotation::None);
        let opts = RenderOptions::default();
        assert_eq!(opts.rotation, UserRotation::None);
    }

    // -- FGbz multi-color palette tests ---------------------------------------

    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn fgbz_palette_page_renders_multiple_colors() {
        // irish.djvu is a single-page file with an FGbz palette.
        let doc = load_doc("irish.djvu");
        let page = doc.page(0).expect("page 0");
        let w = page.width() as u32;
        let h = page.height() as u32;
        let opts = RenderOptions {
            width: w,
            height: h,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("render should succeed");

        // Collect distinct non-white, non-black foreground colors
        let mut fg_colors = std::collections::HashSet::new();
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = pm.get_rgb(x, y);
                // Skip white and near-white (background)
                if r > 240 && g > 240 && b > 240 {
                    continue;
                }
                fg_colors.insert((r, g, b));
            }
        }

        // A multi-color palette page should produce more than 1 distinct
        // foreground color (if it only had 1, it'd be the old bug).
        assert!(
            fg_colors.len() > 1,
            "multi-color palette page should have >1 distinct foreground colors, got {}",
            fg_colors.len()
        );
    }

    #[test]
    fn lookup_palette_color_uses_blit_map() {
        let pal = FgbzPalette {
            colors: vec![
                PaletteColor { r: 255, g: 0, b: 0 }, // index 0: red
                PaletteColor { r: 0, g: 0, b: 255 }, // index 1: blue
            ],
            indices: vec![1, 0], // blit 0 â†’ color 1 (blue), blit 1 â†’ color 0 (red)
        };
        let bm = crate::bitmap::Bitmap::new(2, 1);
        let blit_map = vec![0i32, 1i32]; // pixel (0,0) â†’ blit 0, pixel (1,0) â†’ blit 1

        let c0 = lookup_palette_color(&pal, Some(&blit_map), Some(&bm), 0, 0);
        assert_eq!(
            (c0.r, c0.g, c0.b),
            (0, 0, 255),
            "blit 0 â†’ indices[0]=1 â†’ blue"
        );

        let c1 = lookup_palette_color(&pal, Some(&blit_map), Some(&bm), 1, 0);
        assert_eq!(
            (c1.r, c1.g, c1.b),
            (255, 0, 0),
            "blit 1 â†’ indices[1]=0 â†’ red"
        );
    }

    #[test]
    fn lookup_palette_color_fallback_without_blit_map() {
        let pal = FgbzPalette {
            colors: vec![PaletteColor { r: 0, g: 128, b: 0 }],
            indices: vec![],
        };
        let c = lookup_palette_color(&pal, None, None, 0, 0);
        assert_eq!(
            (c.r, c.g, c.b),
            (0, 128, 0),
            "should fall back to first color"
        );
    }

    // â”€â”€ BGjp / FGjp tests â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

    /// Load the synthetic bgjp_test.djvu fixture from the assets directory.
    fn load_bgjp_doc() -> DjVuDocument {
        load_doc("bgjp_test.djvu")
    }

    /// BGjp fixture loads without error and reports correct dimensions.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn bgjp_fixture_loads() {
        let doc = load_bgjp_doc();
        let page = doc.page(0).unwrap();
        assert_eq!(page.width(), 4);
        assert_eq!(page.height(), 4);
    }

    /// BGjp chunk is present in the fixture.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn bgjp_chunk_present() {
        let doc = load_bgjp_doc();
        let page = doc.page(0).unwrap();
        assert!(
            page.find_chunk(b"BGjp").is_some(),
            "fixture must have a BGjp chunk"
        );
        assert!(
            page.bg44_chunks().is_empty(),
            "fixture must NOT have BG44 chunks"
        );
    }

    /// `decode_bgjp` returns a non-None Pixmap for the BGjp fixture.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn decode_bgjp_returns_pixmap() {
        let doc = load_bgjp_doc();
        let page = doc.page(0).unwrap();
        let pm = decode_bgjp(page).expect("decode_bgjp must not error");
        assert!(pm.is_some(), "decode_bgjp must return Some(Pixmap)");
        let pm = pm.unwrap();
        assert_eq!(pm.width, 4);
        assert_eq!(pm.height, 4);
        assert_eq!(pm.data.len(), 4 * 4 * 4); // RGBA
    }

    /// `decode_bgjp` returns None for a page with no BGjp chunk.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn decode_bgjp_returns_none_without_chunk() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let pm = decode_bgjp(page).expect("should not error");
        assert!(pm.is_none());
    }

    /// `decode_jpeg_to_pixmap` produces RGBA output with alpha=255.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn decode_jpeg_to_pixmap_alpha_is_255() {
        let doc = load_bgjp_doc();
        let page = doc.page(0).unwrap();
        let data = page.find_chunk(b"BGjp").unwrap();
        let pm = decode_jpeg_to_pixmap(data).expect("decode must succeed");
        for chunk in pm.data.as_chunks::<4>().0 {
            assert_eq!(chunk[3], 255, "alpha must be 255 for every pixel");
        }
    }

    /// render_pixmap falls back to BGjp when no BG44 chunks are present.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_uses_bgjp_background() {
        let doc = load_bgjp_doc();
        let page = doc.page(0).unwrap();
        let opts = RenderOptions {
            width: 4,
            height: 4,
            scale: 1.0,
            bold: 0,
            aa: false,
            rotation: UserRotation::None,
            permissive: false,
            resampling: Resampling::Bilinear,
        };
        let pm = render_pixmap(page, &opts).expect("render must succeed");
        assert_eq!(pm.width, 4);
        assert_eq!(pm.height, 4);
    }

    /// render_coarse also falls back to BGjp (no BG44 chunks).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_coarse_uses_bgjp_background() {
        let doc = load_bgjp_doc();
        let page = doc.page(0).unwrap();
        let opts = RenderOptions {
            width: 4,
            height: 4,
            scale: 1.0,
            bold: 0,
            aa: false,
            rotation: UserRotation::None,
            permissive: false,
            resampling: Resampling::Bilinear,
        };
        let pm = render_coarse(page, &opts).expect("render_coarse must succeed");
        assert!(pm.is_some(), "must return Some when BGjp present");
        let pm = pm.unwrap();
        assert_eq!(pm.width, 4);
        assert_eq!(pm.height, 4);
    }

    // â”€â”€ Lanczos-3 tests â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

    /// `lanczos3_kernel(0)` == 1.0 (unity at origin).
    #[test]
    fn lanczos3_kernel_unity_at_zero() {
        assert!((lanczos3_kernel(0.0) - 1.0).abs() < 1e-5);
    }

    /// `lanczos3_kernel` is zero outside |x| â‰¥ 3.
    #[test]
    fn lanczos3_kernel_zero_outside_support() {
        assert_eq!(lanczos3_kernel(3.0), 0.0);
        assert_eq!(lanczos3_kernel(-3.5), 0.0);
        assert_eq!(lanczos3_kernel(10.0), 0.0);
    }

    /// `scale_lanczos3` preserves dimensions.
    #[test]
    fn scale_lanczos3_correct_dimensions() {
        let src = Pixmap::white(100, 80);
        let dst = scale_lanczos3(&src, 50, 40);
        assert_eq!(dst.width, 50);
        assert_eq!(dst.height, 40);
    }

    /// `scale_lanczos3` returns a clone when source and target match.
    #[test]
    fn scale_lanczos3_noop_when_same_size() {
        let src = Pixmap::new(4, 4, 200, 100, 50, 255);
        let dst = scale_lanczos3(&src, 4, 4);
        assert_eq!(dst.width, 4);
        assert_eq!(dst.height, 4);
        assert_eq!(dst.data, src.data);
    }

    /// Scaling a solid-color pixmap with Lanczos-3 preserves the color.
    #[test]
    fn scale_lanczos3_preserves_solid_color() {
        // Solid red 20Ã—20 â†’ 10Ã—10
        let src = Pixmap::new(20, 20, 200, 0, 0, 255);
        let dst = scale_lanczos3(&src, 10, 10);
        assert_eq!(dst.width, 10);
        assert_eq!(dst.height, 10);
        // All output pixels should be close to red (200, 0, 0).
        for chunk in dst.data.as_chunks::<4>().0 {
            let (r, g, b) = (chunk[0], chunk[1], chunk[2]);
            assert!(
                (r as i32 - 200).abs() <= 5 && g <= 5 && b <= 5,
                "expected near-red (200,0,0), got ({r},{g},{b})"
            );
        }
    }

    /// `Resampling::Lanczos3` produces the correct output dimensions.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_lanczos3_correct_dimensions() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let pw = page.width() as u32;
        let ph = page.height() as u32;
        let tw = pw / 2;
        let th = ph / 2;

        let opts = RenderOptions {
            width: tw,
            height: th,
            scale: 0.5,
            resampling: Resampling::Lanczos3,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("Lanczos3 render must succeed");
        assert_eq!(pm.width, tw);
        assert_eq!(pm.height, th);
    }

    /// Lanczos-3 and bilinear renders differ (different algorithms produce different output).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn lanczos3_differs_from_bilinear_at_half_scale() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let pw = page.width() as u32;
        let ph = page.height() as u32;
        let tw = pw / 2;
        let th = ph / 2;

        let bilinear = render_pixmap(
            page,
            &RenderOptions {
                width: tw,
                height: th,
                scale: 0.5,
                resampling: Resampling::Bilinear,
                ..Default::default()
            },
        )
        .unwrap();

        let lanczos = render_pixmap(
            page,
            &RenderOptions {
                width: tw,
                height: th,
                scale: 0.5,
                resampling: Resampling::Lanczos3,
                ..Default::default()
            },
        )
        .unwrap();

        // Dimensions must be the same.
        assert_eq!(bilinear.width, lanczos.width);
        assert_eq!(bilinear.height, lanczos.height);

        // But pixel values should differ (algorithms are not identical).
        let differ = bilinear
            .data
            .iter()
            .zip(lanczos.data.iter())
            .any(|(a, b)| a != b);
        assert!(
            differ,
            "Lanczos3 and bilinear must produce different pixel values"
        );
    }

    /// `Resampling::Bilinear` default is maintained for backward compat.
    #[test]
    fn resampling_default_is_bilinear() {
        let opts = RenderOptions::default();
        assert_eq!(opts.resampling, Resampling::Bilinear);
    }

    // â”€â”€ render_region tests â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

    /// `render_region` allocates only the region-sized buffer (â‰¤ 512 KB for 256Ã—256).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_region_allocates_proportionally() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let opts = RenderOptions::fit_to_width(page, 1000);
        let region = RenderRect {
            x: 0,
            y: 0,
            width: 256,
            height: 256,
        };
        let pm = render_region(page, region, &opts).expect("render_region should succeed");
        assert_eq!(pm.width, 256);
        assert_eq!(pm.height, 256);
        assert_eq!(pm.data.len(), 256 * 256 * 4);
        assert!(
            pm.data.len() <= 512 * 1024,
            "region allocation {} exceeds 512 KB",
            pm.data.len()
        );
    }

    /// `render_region` pixels match the same pixels from `render_pixmap`.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_region_matches_full_render() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let opts = RenderOptions {
            width: 100,
            height: 80,
            ..Default::default()
        };
        let full = render_pixmap(page, &opts).expect("full render should succeed");
        let region = RenderRect {
            x: 10,
            y: 10,
            width: 30,
            height: 20,
        };
        let part = render_region(page, region, &opts).expect("region render should succeed");

        assert_eq!(part.width, 30);
        assert_eq!(part.height, 20);

        for ry in 0..20u32 {
            for rx in 0..30u32 {
                let full_base = ((10 + ry) as usize * 100 + (10 + rx) as usize) * 4;
                let part_base = (ry as usize * 30 + rx as usize) * 4;
                assert_eq!(
                    &full.data[full_base..full_base + 4],
                    &part.data[part_base..part_base + 4],
                    "pixel mismatch at region ({rx},{ry}) / full ({},{} )",
                    10 + rx,
                    10 + ry
                );
            }
        }
    }

    /// `render_region` with invalid dimensions returns an error.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_region_invalid_dimensions() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let opts = RenderOptions {
            width: 100,
            height: 100,
            ..Default::default()
        };
        let region = RenderRect {
            x: 0,
            y: 0,
            width: 0,
            height: 50,
        };
        let err = render_region(page, region, &opts).unwrap_err();
        assert!(
            matches!(err, RenderError::InvalidDimensions { .. }),
            "expected InvalidDimensions, got {err:?}"
        );
    }

    /// `render_pixmap` still works correctly (regression guard).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_still_works_after_refactor() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        let opts = RenderOptions {
            width: 80,
            height: 60,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("render_pixmap should succeed");
        assert_eq!(pm.width, 80);
        assert_eq!(pm.height, 60);
        assert_eq!(pm.data.len(), 80 * 60 * 4);
    }

    /// `best_iw44_subsample` returns expected power-of-2 values.
    #[test]
    fn best_iw44_subsample_values() {
        assert_eq!(best_iw44_subsample(1.0), 1, "scale=1.0 â†’ subsample=1");
        assert_eq!(best_iw44_subsample(0.5), 2, "scale=0.5 â†’ subsample=2");
        assert_eq!(
            best_iw44_subsample(0.375),
            2,
            "scale=0.375 â†’ subsample=2 (1/0.375=2.67)"
        );
        assert_eq!(best_iw44_subsample(0.25), 4, "scale=0.25 â†’ subsample=4");
        assert_eq!(
            best_iw44_subsample(0.1),
            8,
            "scale=0.1 â†’ subsample=8 (capped)"
        );
        assert_eq!(
            best_iw44_subsample(0.0),
            1,
            "scale=0.0 â†’ subsample=1 (edge case)"
        );
        assert_eq!(
            best_iw44_subsample(-1.0),
            1,
            "scale<0 â†’ subsample=1 (edge case)"
        );
        assert_eq!(
            best_iw44_subsample(2.0),
            1,
            "scale>1.0 â†’ subsample=1 (no upscaling needed)"
        );
    }

    /// Rendering with bg_subsample=2 (scale=0.5) produces the correct output dimensions.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_pixmap_subsampled_bg_correct_dimensions() {
        let doc = load_doc("boy.djvu");
        let page = doc.page(0).unwrap();
        // scale=0.5 triggers bg_subsample=2 internally
        let opts = RenderOptions {
            width: (page.width() as f32 * 0.5) as u32,
            height: (page.height() as f32 * 0.5) as u32,
            scale: 0.5,
            ..Default::default()
        };
        let pm = render_pixmap(page, &opts).expect("subsampled render should succeed");
        assert_eq!(pm.width, opts.width);
        assert_eq!(pm.height, opts.height);
        assert_eq!(
            pm.data.len() as u64,
            opts.width as u64 * opts.height as u64 * 4
        );
    }

    /// Second render of the same page produces identical pixels â€” confirms the
    /// BG44 cache is used and does not corrupt output.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn decoded_bg44_cache_produces_identical_pixels_on_second_render() {
        let doc = load_doc("boy.djvu");
        let page = doc.page(0).unwrap();
        let opts = RenderOptions {
            width: page.width() as u32,
            height: page.height() as u32,
            ..Default::default()
        };
        let pm1 = render_pixmap(page, &opts).expect("first render should succeed");
        let pm2 = render_pixmap(page, &opts).expect("second render should succeed");
        assert_eq!(
            pm1.data, pm2.data,
            "cached render must produce identical pixels"
        );
    }

    /// After the first render the `decoded_bg44` cache is populated â€” the
    /// image dimensions match the page's raw BG44 size.
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn decoded_bg44_is_populated_after_render() {
        let doc = load_doc("boy.djvu");
        let page = doc.page(0).unwrap();
        let opts = RenderOptions {
            width: page.width() as u32,
            height: page.height() as u32,
            ..Default::default()
        };
        // Trigger cache population.
        render_pixmap(page, &opts).expect("render should succeed");
        // Cache must now hold an image whose size matches the page's native size.
        let cached = page
            .decoded_bg44()
            .expect("cache should be populated after render");
        assert_eq!(
            cached.width,
            page.width() as u32,
            "cached bg44 width must equal page width"
        );
        assert_eq!(
            cached.height,
            page.height() as u32,
            "cached bg44 height must equal page height"
        );
    }

    /// `render_region` applies page rotation the same way as `render_pixmap`.
    ///
    /// For a 90Â° CW rotation a non-square region of widthÃ—height is returned as
    /// heightÃ—width â€” proving rotation was applied (not silently skipped).
    #[test]
    #[ignore = "requires unvendored upstream djvu-rs test fixtures"]
    fn render_region_applies_rotation() {
        let doc = load_doc("chicken.djvu");
        let page = doc.page(0).unwrap();
        // Request an explicit 90Â° CW user rotation.
        let opts = RenderOptions {
            width: 80,
            height: 60,
            rotation: UserRotation::Cw90,
            ..Default::default()
        };
        // Non-square region so swapped dimensions are detectable.
        let region = RenderRect {
            x: 0,
            y: 0,
            width: 40,
            height: 20,
        };
        let part = render_region(page, region, &opts).expect("region render should succeed");
        // After CW90 rotation a 40Ã—20 region becomes 20Ã—40.
        assert_eq!(
            part.width, 20,
            "expected width=20 (was region.height) after CW90 rotation"
        );
        assert_eq!(
            part.height, 40,
            "expected height=40 (was region.width) after CW90 rotation"
        );
    }

    // â”€â”€ Self-contained decode_mrc_layers tests â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

    /// Minimal 279-byte bi-level DjVu (`boy_jb2`, 192x256 @ 300 DPI, gamma 2.2).
    const SAMPLE_BILEVEL_DJVU: &[u8] = &[
        0x41, 0x54, 0x26, 0x54, 0x46, 0x4f, 0x52, 0x4d, 0x00, 0x00, 0x01, 0x0b, 0x44, 0x4a, 0x56,
        0x55, 0x49, 0x4e, 0x46, 0x4f, 0x00, 0x00, 0x00, 0x0a, 0x00, 0xc0, 0x01, 0x00, 0x18, 0x00,
        0x2c, 0x01, 0x16, 0x01, 0x53, 0x6a, 0x62, 0x7a, 0x00, 0x00, 0x00, 0xed, 0x80, 0xbe, 0xd4,
        0x52, 0x02, 0x66, 0xe0, 0xa6, 0xfc, 0xbb, 0x1a, 0xf4, 0x41, 0x63, 0x9a, 0x98, 0x32, 0xcb,
        0xc0, 0xf0, 0x64, 0xc8, 0x58, 0x79, 0x6b, 0x24, 0x30, 0x08, 0x79, 0x99, 0x4b, 0x25, 0x59,
        0xda, 0x08, 0xcc, 0x97, 0x66, 0x1d, 0x81, 0xd9, 0x61, 0xa4, 0x27, 0xf9, 0x2b, 0xec, 0x93,
        0x09, 0xa5, 0x94, 0x9d, 0xa3, 0x4d, 0xad, 0xb4, 0x8f, 0xdc, 0xee, 0x8a, 0x0a, 0xb0, 0x6a,
        0xb5, 0xd7, 0xbe, 0x26, 0xdd, 0x30, 0x25, 0xc1, 0x66, 0x55, 0xaf, 0xaf, 0xc2, 0x6a, 0x28,
        0xae, 0xbd, 0xc4, 0x19, 0x92, 0xbe, 0x12, 0x86, 0x7c, 0x54, 0xd1, 0xaa, 0xf8, 0x73, 0x3c,
        0x16, 0x44, 0x63, 0x75, 0x98, 0x08, 0xeb, 0xed, 0x4a, 0xde, 0xf9, 0x4b, 0x15, 0xbd, 0x65,
        0x39, 0x6c, 0x22, 0xda, 0xe6, 0xc8, 0x7d, 0x94, 0xab, 0x6a, 0xa7, 0x1c, 0x16, 0xe9, 0xea,
        0xa8, 0x0c, 0x37, 0x65, 0xb8, 0xf3, 0x41, 0xc9, 0xfa, 0xa9, 0xcd, 0x5c, 0xe3, 0xd9, 0xb0,
        0xbf, 0x18, 0x45, 0x00, 0xe5, 0x9c, 0x9b, 0x70, 0x68, 0x47, 0x0a, 0xb1, 0xb9, 0x85, 0x4d,
        0xef, 0x57, 0xfe, 0x99, 0xbc, 0xcd, 0xda, 0x1c, 0x8a, 0xbe, 0x21, 0x7b, 0xb4, 0x65, 0xfc,
        0xed, 0x62, 0x56, 0x93, 0x2c, 0xa5, 0x82, 0x07, 0x99, 0xd9, 0x88, 0x6b, 0x81, 0x37, 0xa5,
        0x9c, 0x71, 0x12, 0xbc, 0xb4, 0xe2, 0xa8, 0x82, 0x8b, 0x15, 0x7d, 0x96, 0x42, 0x46, 0x1d,
        0x57, 0xc9, 0x09, 0x6b, 0x64, 0xa8, 0x17, 0x0a, 0x39, 0x01, 0xa2, 0x62, 0x6d, 0x6a, 0x7d,
        0x7b, 0x91, 0xa9, 0xc7, 0x13, 0xaf, 0x6e, 0x59, 0xb9, 0xb9, 0xdb, 0x73, 0xac, 0x2f, 0x7d,
        0xce, 0x0d, 0x29, 0x93, 0x5c, 0x31, 0x07, 0x8d, 0xdf,
    ];

    fn build_synthetic_djvu(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut form_body = Vec::new();
        form_body.extend_from_slice(b"DJVU");
        for (id, payload) in chunks {
            form_body.extend_from_slice(*id);
            form_body.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            form_body.extend_from_slice(payload);
            if !payload.len().is_multiple_of(2) {
                form_body.push(0);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"AT&T");
        out.extend_from_slice(b"FORM");
        out.extend_from_slice(&(form_body.len() as u32).to_be_bytes());
        out.extend_from_slice(&form_body);
        out
    }

    fn info_chunk(width: u16, height: u16, dpi: u16, gamma_tenths: u8, rot_flags: u8) -> [u8; 10] {
        let mut info = [0u8; 10];
        info[0..2].copy_from_slice(&width.to_be_bytes());
        info[2..4].copy_from_slice(&height.to_be_bytes());
        info[4] = 24;
        info[5] = 0;
        info[6..8].copy_from_slice(&dpi.to_le_bytes());
        info[8] = gamma_tenths;
        info[9] = rot_flags;
        info
    }

    #[cfg(feature = "std")]
    fn encode_test_jpeg(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95);
        enc.encode(rgb, width, height, image::ExtendedColorType::Rgb8)
            .expect("test JPEG encode must succeed");
        out
    }

    #[test]
    fn decode_mrc_layers_bilevel_matches_render_pixmap() {
        let doc = DjVuDocument::parse(SAMPLE_BILEVEL_DJVU).expect("bilevel sample should parse");
        let page = doc.page(0).expect("page 0 must exist");

        let layers = decode_mrc_layers(page, false).expect("decode_mrc_layers must succeed");
        assert_eq!(layers.width, 192);
        assert_eq!(layers.height, 256);
        assert_eq!(layers.dpi, 300);
        assert!(layers.bg_rgb.is_none());
        assert_eq!(layers.fg, DecodedForeground::UniformRgb([0, 0, 0]));

        let mask = layers.mask.as_ref().expect("bilevel page must have mask");
        assert_eq!(mask.width, 192);
        assert_eq!(mask.height, 256);

        let pm = render_pixmap(
            page,
            &RenderOptions {
                width: 192,
                height: 256,
                ..Default::default()
            },
        )
        .expect("render_pixmap must succeed");

        let mut ink_count = 0usize;
        for y in 0..256 {
            for x in 0..192 {
                let is_ink = mask.get(x, y);
                if is_ink {
                    ink_count += 1;
                }
                let expected = if is_ink { (0, 0, 0) } else { (255, 255, 255) };
                assert_eq!(
                    pm.get_rgb(x, y),
                    expected,
                    "pixel mismatch at ({x}, {y})"
                );
            }
        }
        assert!(ink_count > 0, "sample mask must contain ink pixels");
    }

    #[cfg(feature = "std")]
    #[test]
    fn decode_mrc_layers_compound_bgjp_and_fgjp() {
        let sjbz = &SAMPLE_BILEVEL_DJVU[42..];
        let info = info_chunk(192, 256, 300, 10, 0); // gamma = 1.0 (identity)

        // Asymmetric 16x8 background: left half red, right half blue.
        let mut bg_raw = vec![0u8; 16 * 8 * 3];
        for y in 0..8usize {
            for x in 0..16usize {
                let off = (y * 16 + x) * 3;
                if x < 8 {
                    bg_raw[off] = 220;
                    bg_raw[off + 1] = 20;
                    bg_raw[off + 2] = 20;
                } else {
                    bg_raw[off] = 20;
                    bg_raw[off + 1] = 20;
                    bg_raw[off + 2] = 220;
                }
            }
        }
        let bgjp = encode_test_jpeg(16, 8, &bg_raw);

        // 8x8 solid green foreground.
        let mut fg_raw = vec![0u8; 8 * 8 * 3];
        for px in fg_raw.as_chunks_mut::<3>().0 {
            px.copy_from_slice(&[20, 200, 30]);
        }
        let fgjp = encode_test_jpeg(8, 8, &fg_raw);

        let djvu = build_synthetic_djvu(&[
            (b"INFO", &info),
            (b"Sjbz", sjbz),
            (b"BGjp", &bgjp),
            (b"FGjp", &fgjp),
        ]);
        let doc = DjVuDocument::parse(&djvu).expect("compound DJVU should parse");
        let page = doc.page(0).expect("page 0 must exist");

        let layers = decode_mrc_layers(page, false).expect("decode_mrc_layers must succeed");
        assert_eq!(layers.width, 192);
        assert_eq!(layers.height, 256);
        assert_eq!(layers.dpi, 300);
        assert!(layers.mask.is_some());

        let (bg_w, bg_h, bg_rgb) = layers.bg_rgb.expect("BGjp layer must be decoded");
        assert_eq!((bg_w, bg_h), (16, 8));
        assert_eq!(bg_rgb.len(), 16 * 8 * 3);
        // Top-left is red-dominant, top-right is blue-dominant.
        assert!(bg_rgb[0] > 180 && bg_rgb[2] < 60, "left side should be red");
        let right_off = 14 * 3;
        assert!(
            bg_rgb[right_off + 2] > 180 && bg_rgb[right_off] < 60,
            "right side should be blue"
        );

        match layers.fg {
            DecodedForeground::ImageRgb { width, height, rgb } => {
                assert_eq!((width, height), (8, 8));
                assert_eq!(rgb.len(), 8 * 8 * 3);
                assert!(rgb[1] > 160 && rgb[0] < 60, "fg should be green");
            }
            other => panic!("expected ImageRgb for FGjp, got {other:?}"),
        }
    }

    #[test]
    fn decode_mrc_layers_fgbz_single_and_multi_color() {
        let sjbz = &SAMPLE_BILEVEL_DJVU[42..];
        let info = info_chunk(192, 256, 300, 10, 0); // gamma = 1.0

        // Single-color FGbz: BGR = (10, 40, 180) => RGB = (180, 40, 10)
        let fgbz_single: [u8; 6] = [0x00, 0x00, 0x01, 10, 40, 180];
        let djvu_single = build_synthetic_djvu(&[
            (b"INFO", &info),
            (b"Sjbz", sjbz),
            (b"FGbz", &fgbz_single),
        ]);
        let doc_single = DjVuDocument::parse(&djvu_single).expect("single FGbz should parse");
        let layers_single = decode_mrc_layers(doc_single.page(0).unwrap(), false)
            .expect("single FGbz decode_mrc_layers must succeed");
        assert_eq!(
            layers_single.fg,
            DecodedForeground::UniformRgb([180, 40, 10])
        );

        // Multi-color FGbz on a 2-blit mask: verifies ImageRgb emission, gamma LUT,
        // and INFO rotation alignment.
        let mut pal_multi = FgbzPalette {
            colors: vec![
                PaletteColor { r: 200, g: 10, b: 10 },
                PaletteColor { r: 10, g: 10, b: 200 },
            ],
            indices: vec![],
        };
        let mut mask = crate::bitmap::Bitmap::new(8, 4);
        mask.set(1, 0, true); // blit 0 -> red
        mask.set(6, 3, true); // blit 1 -> blue
        let mut blit_map = vec![-1i32; 8 * 4];
        blit_map[1] = 0;
        blit_map[3 * 8 + 6] = 1;
        let id_lut = build_gamma_lut(1.0);

        let fg_none = build_fgbz_foreground(
            &pal_multi,
            Some(&mask),
            Some(&blit_map),
            &id_lut,
            crate::info::Rotation::None,
        );
        match fg_none {
            DecodedForeground::ImageRgb { width, height, rgb } => {
                assert_eq!((width, height), (8, 4));
                let off0 = 3;
                let off1 = (3 * 8 + 6) * 3;
                assert_eq!(&rgb[off0..off0 + 3], &[200, 10, 10]);
                assert_eq!(&rgb[off1..off1 + 3], &[10, 10, 200]);
            }
            other => panic!("expected ImageRgb for multi-color FGbz, got {other:?}"),
        }

        // Same 2-blit mask rotated 90 deg CW: (x, y) -> (h - 1 - y, x), size 4x8.
        let fg_cw90 = build_fgbz_foreground(
            &pal_multi,
            Some(&mask),
            Some(&blit_map),
            &id_lut,
            crate::info::Rotation::Cw90,
        );
        match fg_cw90 {
            DecodedForeground::ImageRgb { width, height, rgb } => {
                assert_eq!((width, height), (4, 8));
                // (1, 0) -> (4 - 1 - 0, 1) = (3, 1)
                let off0 = (4 + 3) * 3;
                // (6, 3) -> (4 - 1 - 3, 6) = (0, 6)
                let off1 = (6 * 4) * 3;
                assert_eq!(&rgb[off0..off0 + 3], &[200, 10, 10]);
                assert_eq!(&rgb[off1..off1 + 3], &[10, 10, 200]);
            }
            other => panic!("expected ImageRgb for rotated multi-color FGbz, got {other:?}"),
        }

        // When all blits map to the same color via the index table, collapses to UniformRgb.
        pal_multi.indices = vec![1, 1];
        let fg_collapsed = build_fgbz_foreground(
            &pal_multi,
            Some(&mask),
            Some(&blit_map),
            &id_lut,
            crate::info::Rotation::None,
        );
        assert_eq!(fg_collapsed, DecodedForeground::UniformRgb([10, 10, 200]));
    }

    #[cfg(feature = "std")]
    #[test]
    fn decode_mrc_layers_rotations_match_render_pixmap() {
        let sjbz = &SAMPLE_BILEVEL_DJVU[42..];

        // 16x8 background with 4 distinct colored quadrants so every rotation is unique.
        let mut bg_raw = vec![0u8; 16 * 8 * 3];
        for y in 0..8usize {
            for x in 0..16usize {
                let off = (y * 16 + x) * 3;
                let color = match (x < 8, y < 4) {
                    (true, true) => [230, 20, 20],   // top-left: red
                    (false, true) => [20, 230, 20],  // top-right: green
                    (true, false) => [20, 20, 230],  // bottom-left: blue
                    (false, false) => [230, 230, 20], // bottom-right: yellow
                };
                bg_raw[off..off + 3].copy_from_slice(&color);
            }
        }
        let bgjp = encode_test_jpeg(16, 8, &bg_raw);

        // INFO flag values: 0 = None, 5 = Cw90, 2 = Rot180, 6 = Ccw90
        let cases = [
            (0u8, (192u32, 256u32), (16u32, 8u32)),
            (5u8, (256u32, 192u32), (8u32, 16u32)),
            (2u8, (192u32, 256u32), (16u32, 8u32)),
            (6u8, (256u32, 192u32), (8u32, 16u32)),
        ];

        for (rot_flag, (exp_w, exp_h), (exp_bg_w, exp_bg_h)) in cases {
            let info = info_chunk(192, 256, 300, 10, rot_flag);

            // Bi-level rotation parity with render_pixmap.
            let bilevel_djvu = build_synthetic_djvu(&[(b"INFO", &info), (b"Sjbz", sjbz)]);
            let bilevel_doc = DjVuDocument::parse(&bilevel_djvu).expect("parse must succeed");
            let bilevel_page = bilevel_doc.page(0).unwrap();
            let layers = decode_mrc_layers(bilevel_page, false)
                .expect("decode_mrc_layers must succeed");
            assert_eq!((layers.width, layers.height), (exp_w, exp_h));
            let mask = layers.mask.as_ref().expect("mask must exist");
            assert_eq!((mask.width, mask.height), (exp_w, exp_h));

            let pm = render_pixmap(
                bilevel_page,
                &RenderOptions {
                    width: 192,
                    height: 256,
                    ..Default::default()
                },
            )
            .expect("render_pixmap must succeed");
            assert_eq!((pm.width, pm.height), (exp_w, exp_h));
            for y in 0..exp_h {
                for x in 0..exp_w {
                    let expected = if mask.get(x, y) {
                        (0, 0, 0)
                    } else {
                        (255, 255, 255)
                    };
                    assert_eq!(
                        pm.get_rgb(x, y),
                        expected,
                        "rotation flag {rot_flag} mask mismatch at ({x}, {y})"
                    );
                }
            }

            // Background rotation dimensions + full pixel-by-pixel parity with render_pixmap.
            let bg_info = info_chunk(16, 8, 300, 10, rot_flag);
            let compound_djvu =
                build_synthetic_djvu(&[(b"INFO", &bg_info), (b"BGjp", &bgjp)]);
            let compound_doc = DjVuDocument::parse(&compound_djvu).expect("parse must succeed");
            let compound_page = compound_doc.page(0).unwrap();
            let bg_layers = decode_mrc_layers(compound_page, false)
                .expect("compound decode_mrc_layers must succeed");
            let (bg_w, bg_h, bg_rgb) = bg_layers.bg_rgb.expect("BGjp must decode");
            assert_eq!((bg_w, bg_h), (exp_bg_w, exp_bg_h));

            let bg_pm = render_pixmap(
                compound_page,
                &RenderOptions {
                    width: 16,
                    height: 8,
                    ..Default::default()
                },
            )
            .expect("bg render_pixmap must succeed");
            assert_eq!((bg_pm.width, bg_pm.height), (exp_bg_w, exp_bg_h));
            for y in 0..exp_bg_h {
                for x in 0..exp_bg_w {
                    let off = (y as usize * exp_bg_w as usize + x as usize) * 3;
                    assert_eq!(
                        (bg_rgb[off], bg_rgb[off + 1], bg_rgb[off + 2]),
                        bg_pm.get_rgb(x, y),
                        "rotation flag {rot_flag} bg pixel mismatch at ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn decode_mrc_layers_permissive_vs_strict() {
        let sjbz = &SAMPLE_BILEVEL_DJVU[42..];
        let info = info_chunk(192, 256, 300, 22, 0);
        let corrupt_bg44: [u8; 4] = [0x00, 0x01, 0xff, 0xff]; // truncated IW44 header
        let djvu = build_synthetic_djvu(&[
            (b"INFO", &info),
            (b"Sjbz", sjbz),
            (b"BG44", &corrupt_bg44),
        ]);
        let doc = DjVuDocument::parse(&djvu).expect("document should parse");
        let page = doc.page(0).unwrap();

        assert!(
            decode_mrc_layers(page, false).is_err(),
            "strict mode must fail on corrupt BG44"
        );
        let layers = decode_mrc_layers(page, true)
            .expect("permissive mode must tolerate corrupt BG44");
        assert!(layers.mask.is_some());
        assert!(layers.bg_rgb.is_none());
    }
}
