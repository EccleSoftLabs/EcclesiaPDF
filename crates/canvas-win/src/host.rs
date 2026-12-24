//! The Windows [`Host`] for [`ecclesia_canvas::page::PageCanvas`]: draws directly into NSH's active
//! [`ID2D1DeviceContext`] without creating a child HWND or secondary D3D11/DXGI swap chain.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use ecclesia_canvas::Rect;
use ecclesia_canvas::page::host::{
    InkEffect, InkPixel, LaserCursorStyle, LaserStrokeStyle, Quad, TextAlign, TriangleDirection,
    Wake, Wash, WetInkSpan,
};
use ecclesia_canvas::page::{Host, PageCanvas};
use ecclesia_mupdf::Pixmap;
use nsh_core::{Bounds, JsonValue, Points, Size, geometry::Point};
use nsh_platform_windows::ComponentContext;
use windows::Win32::Foundation::D2DERR_RECREATE_TARGET;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush, ID2D1StrokeStyle1,
};
use windows::Win32::Graphics::DirectWrite::IDWriteTextFormat;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows::core::{Error, Interface};

use crate::gfx;

/// The page canvas as Windows runs it.
pub(crate) type Canvas = PageCanvas<WinHost>;

/// Offscreen GPU wet-ink layer for O(1) incremental drawing of the active stroke.
#[derive(Default)]
struct WetInkLayer {
    dc: Option<ID2D1DeviceContext>,
    brush: Option<ID2D1SolidColorBrush>,
    bitmap: Option<ID2D1Bitmap1>,
    size: (u32, u32),
    stroke_id: u64,
    view_key: u64,
    rgb: u32,
    baked_points: usize,
}

impl WetInkLayer {
    fn reset_stroke(&mut self) {
        self.stroke_id = 0;
        self.view_key = 0;
        self.baked_points = 0;
    }

    fn clear_device(&mut self) {
        self.bitmap = None;
        self.brush = None;
        self.dc = None;
        self.size = (0, 0);
        self.reset_stroke();
    }
}

/// Direct2D host backed by NSH's active device context.
pub(crate) struct WinHost {
    /// Channel for emitting component events and requesting NSH redraws.
    events: ComponentContext,
    /// Shared flag set by background worker wakers when finished jobs are ready to drain.
    jobs_pending: Arc<AtomicBool>,
    /// Active Direct2D device context passed by NSH during `NativeComponent::draw`.
    dc: Option<ID2D1DeviceContext>,
    /// Raw COM pointer identity of the `ID2D1Device` backing `dc`, used to detect device resets.
    device_ptr: usize,
    /// Set when a new `ID2D1Device` is observed so `resize()` triggers `PageCanvas::lose_device`.
    device_changed: bool,
    /// Direct2D factory obtained from `dc`, used for highlight and dimming geometries.
    factory: Option<ID2D1Factory1>,
    /// Round-cap, round-join stroke style created on `factory`, used for ink polylines.
    round: Option<ID2D1StrokeStyle1>,
    /// Reusable solid-color brush on `dc` to avoid per-call COM allocations during drawing.
    brush: Option<ID2D1SolidColorBrush>,
    /// Cached DirectWrite text formats keyed by `(font_size_bits, align_u8)`.
    text_formats: HashMap<(u32, u8), IDWriteTextFormat>,
    /// Incremental offscreen wet-ink target layer on the same `ID2D1Device`.
    wet_ink: WetInkLayer,
    /// Cached GPU stroke geometries for committed pending strokes keyed by `stroke_id`.
    cached_strokes: HashMap<u64, (u64, gfx::CachedStroke)>,
    /// Current viewport size in physical device pixels.
    size: (f32, f32),
    /// Current DPI scale `(scale_x, scale_y)` converting physical device pixels to logical DIPs.
    scale: (f32, f32),
}

impl WinHost {
    /// Creates a new Windows host reporting events and redraws through `events`.
    pub(crate) fn new(events: ComponentContext, jobs_pending: Arc<AtomicBool>) -> Self {
        Self {
            events,
            jobs_pending,
            dc: None,
            device_ptr: 0,
            device_changed: false,
            factory: None,
            round: None,
            brush: None,
            text_formats: HashMap::new(),
            wet_ink: WetInkLayer::default(),
            cached_strokes: HashMap::new(),
            size: (0.0, 0.0),
            scale: (1.0, 1.0),
        }
    }

    /// Updates the cached physical viewport size in device pixels.
    pub(crate) fn set_size(&mut self, width: f32, height: f32) {
        self.size = (width, height);
    }

    /// Updates the DPI scale factors converting physical device pixels to logical DIPs.
    pub(crate) fn set_scale(&mut self, scale_x: f32, scale_y: f32) {
        if scale_x.is_finite() && scale_x > 0.0 && scale_y.is_finite() && scale_y > 0.0 {
            self.scale = (scale_x, scale_y);
        }
    }

    /// Attaches NSH's active Direct2D device context for the current frame.
    ///
    /// Returns `true` when the underlying `ID2D1Device` changed since the previous frame; the caller
    /// should then invoke [`PageCanvas::resize`] so cached bitmaps from the old device are discarded
    /// before calling `attach_dc` again.
    pub(crate) fn attach_dc(&mut self, dc: &ID2D1DeviceContext) -> bool {
        // SAFETY: `GetDevice` is a standard COM getter on the live context NSH passed to `draw`.
        let device = match unsafe { dc.GetDevice() } {
            Ok(device) => device,
            Err(err) => {
                log::warn!("page canvas: cannot query ID2D1Device from NSH context: {err}");
                return false;
            }
        };
        let ptr = device.as_raw() as usize;
        if self.device_ptr != 0 && self.device_ptr != ptr {
            self.device_changed = true;
            return true;
        }
        if self.device_ptr != ptr
            || self.dc.is_none()
            || self.factory.is_none()
            || self.round.is_none()
            || self.brush.is_none()
        {
            match gfx::factory_and_round(dc) {
                Ok((factory, round)) => {
                    // SAFETY: COM call on the live Direct2D context NSH passed for this frame.
                    let brush = unsafe { dc.CreateSolidColorBrush(&gfx::color(0), None) };
                    match brush {
                        Ok(brush) => {
                            self.factory = Some(factory);
                            self.round = Some(round);
                            self.brush = Some(brush);
                            self.device_ptr = ptr;
                            self.dc = Some(dc.clone());
                        }
                        Err(err) => {
                            log::warn!("page canvas: cannot initialize Direct2D brush: {err}");
                            self.lose_device();
                        }
                    }
                }
                Err(err) => {
                    log::warn!("page canvas: cannot initialize Direct2D factory: {err}");
                    self.lose_device();
                }
            }
        } else {
            self.dc = Some(dc.clone());
        }
        false
    }

    /// Returns the attached Direct2D context or `D2DERR_RECREATE_TARGET` if none is attached.
    fn require_dc(&self) -> windows::core::Result<&ID2D1DeviceContext> {
        self.dc
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))
    }

    /// Returns the attached Direct2D factory or `D2DERR_RECREATE_TARGET` if unavailable.
    fn require_factory(&self) -> windows::core::Result<&ID2D1Factory1> {
        self.factory
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))
    }

    /// Returns the round stroke style or `D2DERR_RECREATE_TARGET` if unavailable.
    fn require_round(&self) -> windows::core::Result<&ID2D1StrokeStyle1> {
        self.round
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))
    }

    /// Returns the reusable solid-color brush or `D2DERR_RECREATE_TARGET` if unavailable.
    fn require_brush(&self) -> windows::core::Result<&ID2D1SolidColorBrush> {
        self.brush
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))
    }
}

impl Host for WinHost {
    type Image = ID2D1Bitmap1;
    type Error = windows::core::Error;

    fn size(&self) -> (f32, f32) {
        self.size
    }

    fn invalidate(&self) {
        self.events.redraw();
    }

    fn invalidate_rect(&self, rect: Rect) {
        let (sx, sy) = self.scale;
        let (w, h) = self.size;
        if !(sx > 0.0 && sy > 0.0 && w > 0.0 && h > 0.0) {
            self.events.redraw();
            return;
        }
        if !rect.x0.is_finite()
            || !rect.y0.is_finite()
            || !rect.x1.is_finite()
            || !rect.y1.is_finite()
        {
            self.events.redraw();
            return;
        }
        let dip_w = w / sx;
        let dip_h = h / sy;
        let left = (rect.x0.clamp(0.0, w) / sx - 1.0).max(0.0);
        let top = (rect.y0.clamp(0.0, h) / sy - 1.0).max(0.0);
        let right = (rect.x1.clamp(0.0, w) / sx + 1.0).min(dip_w);
        let bottom = (rect.y1.clamp(0.0, h) / sy + 1.0).min(dip_h);
        if right <= left || bottom <= top {
            return;
        }
        self.events.redraw_rect(Bounds {
            origin: Point {
                x: Points(left),
                y: Points(top),
            },
            size: Size {
                width: Points(right - left),
                height: Points(bottom - top),
            },
        });
    }

    fn emit(&self, name: &str, data: JsonValue) {
        self.events.emit(name, data);
    }

    fn waker(&self) -> Wake {
        let events = self.events.clone();
        let jobs_pending = Arc::clone(&self.jobs_pending);
        Box::new(move || {
            jobs_pending.store(true, Ordering::Release);
            events.redraw();
        })
    }

    fn can_upload(&self) -> bool {
        self.dc.is_some()
    }

    // shortcut: RGB is swizzled to BGRA on the UI thread (about 0.1 ms a tile); move it to the worker if it shows in
    // K.24.
    fn upload(&mut self, pixmap: &Pixmap) -> Option<(ID2D1Bitmap1, usize)> {
        let dc = self.dc.as_ref()?;
        let (width, height) = (pixmap.width(), pixmap.height());
        let n = pixmap.components();
        if width == 0 || height == 0 || n < 3 {
            return None;
        }
        let stride = pixmap.stride();
        let pixel_count = width as usize * height as usize;
        let mut bgra = vec![0xff_u8; pixel_count * 4];
        let mut dst_rows = bgra.chunks_exact_mut(width as usize * 4);
        for (src_row, dst_row) in pixmap
            .samples()
            .chunks_exact(stride)
            .take(height as usize)
            .zip(&mut dst_rows)
        {
            let (dst_chunks, _) = dst_row.as_chunks_mut::<4>();
            for (src, dst) in src_row[..width as usize * n]
                .chunks_exact(n)
                .zip(dst_chunks.iter_mut())
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
            }
        }
        match gfx::bitmap(dc, width, height, &bgra) {
            Ok(bitmap) => Some((bitmap, bgra.len())),
            Err(err) => {
                log::warn!("cannot make a tile bitmap: {err}");
                None
            }
        }
    }

    fn begin(&mut self, width: f32, height: f32) -> windows::core::Result<()> {
        let _ = self.require_dc()?;
        self.size = (width, height);
        Ok(())
    }

    fn end(&mut self) -> windows::core::Result<()> {
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) -> windows::core::Result<()> {
        self.size = (width as f32, height as f32);
        if self.device_changed {
            self.device_changed = false;
            return Err(Error::from_hresult(D2DERR_RECREATE_TARGET));
        }
        Ok(())
    }

    fn lose_device(&mut self) {
        self.wet_ink.clear_device();
        self.cached_strokes.clear();
        self.text_formats.clear();
        self.dc = None;
        self.factory = None;
        self.round = None;
        self.brush = None;
        self.device_ptr = 0;
        self.device_changed = false;
    }

    fn clear(&mut self, rgb: u32) {
        // Never call `dc.Clear`: NSH owns the render target and clip stack. Fill the exact canvas rectangle instead.
        let (Some(dc), Some(brush)) = (&self.dc, &self.brush) else {
            return;
        };
        let full = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: self.size.0,
            bottom: self.size.1,
        };
        gfx::fill(dc, brush, &full, rgb);
    }

    fn fill(&mut self, rect: &Rect, rgb: u32) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let brush = self.require_brush()?;
        gfx::fill(dc, brush, &gfx::rect(rect), rgb);
        Ok(())
    }

    fn image(&mut self, image: &ID2D1Bitmap1, dest: &Rect) {
        if let Some(dc) = &self.dc {
            gfx::draw_bitmap(dc, image, &gfx::rect(dest), 1.0);
        }
    }

    fn faint_image(&mut self, image: &ID2D1Bitmap1, dest: &Rect, opacity: f32) {
        if let Some(dc) = &self.dc {
            gfx::draw_bitmap(dc, image, &gfx::rect(dest), opacity.clamp(0.0, 1.0));
        }
    }

    fn highlight(&mut self, quads: &[Quad], rgb: u32, wash: Wash) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let brush = self.require_brush()?;
        gfx::highlight(dc, factory, brush, quads, rgb, wash)
    }

    fn band(
        &mut self,
        rect: &Rect,
        radius: f32,
        rgb: u32,
        wash: Wash,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let brush = self.require_brush()?;
        gfx::band(dc, brush, &gfx::rect(rect), radius, rgb, wash);
        Ok(())
    }

    fn rounded_triangle(
        &mut self,
        rect: &Rect,
        direction: TriangleDirection,
        corner_radius: f32,
        rgb: u32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let brush = self.require_brush()?;
        gfx::rounded_triangle(
            dc,
            factory,
            brush,
            &gfx::rect(rect),
            direction,
            corner_radius,
            rgb,
        )
    }

    fn fill_circle(
        &mut self,
        center: (f32, f32),
        radius: f32,
        rgb: u32,
        alpha: f32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let brush = self.require_brush()?;
        gfx::fill_circle(dc, brush, center, radius, gfx::SolidPaint { rgb, alpha });
        Ok(())
    }

    fn stroke_circle(
        &mut self,
        center: (f32, f32),
        radius: f32,
        width: f32,
        rgb: u32,
        alpha: f32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let brush = self.require_brush()?;
        gfx::stroke_circle(
            dc,
            brush,
            center,
            radius,
            width,
            gfx::SolidPaint { rgb, alpha },
        );
        Ok(())
    }

    fn stroke_segment(
        &mut self,
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        rgb: u32,
        alpha: f32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let round = self.require_round()?;
        let brush = self.require_brush()?;
        gfx::stroke_segment(
            dc,
            round,
            brush,
            [from, to],
            width,
            gfx::SolidPaint { rgb, alpha },
        );
        Ok(())
    }

    fn fill_polygon(
        &mut self,
        points: &[(f32, f32)],
        rgb: u32,
        alpha: f32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let brush = self.require_brush()?;
        gfx::fill_polygon(dc, factory, brush, points, gfx::SolidPaint { rgb, alpha })
    }

    fn draw_text(
        &mut self,
        rect: &Rect,
        text: &str,
        font_size: f32,
        rgb: u32,
        alpha: f32,
        align: TextAlign,
    ) -> windows::core::Result<()> {
        if text.is_empty() || !(font_size > 0.0 && font_size.is_finite()) {
            return Ok(());
        }
        let align_key = match align {
            TextAlign::Left => 0_u8,
            TextAlign::Center => 1_u8,
            TextAlign::Right => 2_u8,
        };
        let key = (font_size.to_bits(), align_key);
        if !self.text_formats.contains_key(&key) {
            let format = gfx::create_text_format(font_size, align)?;
            if self.text_formats.len() >= 64 {
                self.text_formats.clear();
            }
            self.text_formats.insert(key, format);
        }
        let Some(format) = self.text_formats.get(&key) else {
            return Ok(());
        };
        let dc = self
            .dc
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
        let brush = self
            .brush
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
        gfx::draw_text(dc, brush, format, &gfx::rect(rect), text, rgb, alpha);
        Ok(())
    }

    fn dim_outside(
        &mut self,
        screen: &Rect,
        hole: &Rect,
        radius: f32,
        rgb: u32,
        alpha: f32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let brush = self.require_brush()?;
        let rounded_hole = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
            rect: gfx::rect(hole),
            radiusX: radius,
            radiusY: radius,
        };
        gfx::dim_outside(
            dc,
            factory,
            brush,
            &gfx::rect(screen),
            &rounded_hole,
            rgb,
            alpha,
        )
    }

    fn polyline(&mut self, points: &[InkPixel], rgb: u32) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let round = self.require_round()?;
        let brush = self.require_brush()?;
        gfx::polyline(dc, factory, round, brush, points, rgb)
    }

    fn polyline_alpha(
        &mut self,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let round = self.require_round()?;
        let brush = self.require_brush()?;
        gfx::polyline_alpha(dc, factory, round, brush, points, rgb, alpha)
    }

    fn smooth_polyline_alpha(
        &mut self,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let round = self.require_round()?;
        let brush = self.require_brush()?;
        gfx::smooth_polyline_alpha(dc, factory, round, brush, points, rgb, alpha)
    }

    fn smooth_polyline_effect(
        &mut self,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
        effect: InkEffect,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let round = self.require_round()?;
        let brush = self.require_brush()?;
        gfx::smooth_polyline_effect(
            dc,
            factory,
            round,
            brush,
            points,
            gfx::StrokePaint { rgb, alpha, effect },
        )
    }

    fn wet_ink_prepare(
        &mut self,
        stroke_id: u64,
        view_key: u64,
        rgb: u32,
    ) -> windows::core::Result<Option<usize>> {
        let w = self.size.0.round().max(0.0) as u32;
        let h = self.size.1.round().max(0.0) as u32;
        if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
            return Ok(None);
        }
        let dc = self
            .dc
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
        let wet_ink = &mut self.wet_ink;
        if wet_ink.dc.is_none() || wet_ink.brush.is_none() {
            let (wet_dc, wet_brush) = gfx::create_wet_ink_dc(dc)?;
            wet_ink.dc = Some(wet_dc);
            wet_ink.brush = Some(wet_brush);
            wet_ink.bitmap = None;
            wet_ink.size = (0, 0);
            wet_ink.reset_stroke();
        }
        let mut needs_clear = false;
        if wet_ink.bitmap.is_none() || wet_ink.size != (w, h) {
            let Some(wet_dc) = wet_ink.dc.as_ref() else {
                return Ok(None);
            };
            let bitmap = gfx::create_wet_ink_bitmap(wet_dc, w, h)?;
            wet_ink.bitmap = Some(bitmap);
            wet_ink.size = (w, h);
            wet_ink.reset_stroke();
            needs_clear = true;
        }
        if wet_ink.stroke_id != stroke_id || wet_ink.view_key != view_key || wet_ink.rgb != rgb {
            wet_ink.stroke_id = stroke_id;
            wet_ink.view_key = view_key;
            wet_ink.rgb = rgb;
            wet_ink.baked_points = 0;
            needs_clear = true;
        }
        if needs_clear
            && let (Some(wet_dc), Some(bitmap)) = (wet_ink.dc.as_ref(), wet_ink.bitmap.as_ref())
        {
            gfx::clear_wet_ink_bitmap(wet_dc, bitmap)?;
        }
        Ok(Some(wet_ink.baked_points))
    }

    fn wet_ink_append(
        &mut self,
        spans: &[WetInkSpan],
        rgb: u32,
        baked_points: usize,
    ) -> windows::core::Result<()> {
        let (Some(wet_dc), Some(wet_brush), Some(bitmap), Some(round)) = (
            self.wet_ink.dc.as_ref(),
            self.wet_ink.brush.as_ref(),
            self.wet_ink.bitmap.as_ref(),
            self.round.as_ref(),
        ) else {
            return Ok(());
        };
        gfx::append_wet_ink_spans(wet_dc, wet_brush, round, bitmap, spans, rgb)?;
        self.wet_ink.baked_points = baked_points;
        Ok(())
    }

    fn wet_ink_composite(&mut self, alpha: f32) -> windows::core::Result<()> {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.0 || self.wet_ink.baked_points == 0 {
            return Ok(());
        }
        let dc = self
            .dc
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
        let Some(bitmap) = self.wet_ink.bitmap.as_ref() else {
            return Ok(());
        };
        let dest = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: self.wet_ink.size.0 as f32,
            bottom: self.wet_ink.size.1 as f32,
        };
        gfx::draw_bitmap(dc, bitmap, &dest, alpha);
        Ok(())
    }

    fn wet_ink_clear(&mut self) {
        self.wet_ink.reset_stroke();
    }

    fn has_cached_stroke(&self, stroke_id: u64, view_key: u64) -> bool {
        self.cached_strokes
            .get(&stroke_id)
            .is_some_and(|(cached_key, _)| *cached_key == view_key)
    }

    fn draw_cached_stroke(
        &mut self,
        stroke_id: u64,
        view_key: u64,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
        effect: InkEffect,
    ) -> windows::core::Result<()> {
        let cache_hit = self
            .cached_strokes
            .get(&stroke_id)
            .is_some_and(|(cached_key, _)| *cached_key == view_key);
        if !cache_hit {
            let factory = self
                .factory
                .as_ref()
                .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
            let Some(built) = gfx::build_cached_stroke(factory, points, effect)? else {
                return Ok(());
            };
            self.cached_strokes.insert(stroke_id, (view_key, built));
        }
        let Some((_, cached)) = self.cached_strokes.get(&stroke_id) else {
            return Ok(());
        };
        let dc = self
            .dc
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
        let round = self
            .round
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
        let brush = self
            .brush
            .as_ref()
            .ok_or_else(|| Error::from_hresult(D2DERR_RECREATE_TARGET))?;
        gfx::draw_cached_stroke(dc, round, brush, cached, rgb, alpha, effect)
    }

    fn retain_cached_strokes(&mut self, live_ids: &[u64]) {
        if self.cached_strokes.is_empty() {
            return;
        }
        if live_ids.is_empty() {
            self.cached_strokes.clear();
            return;
        }
        self.cached_strokes.retain(|id, _| live_ids.contains(id));
    }

    fn push_circle_clip(&mut self, cx: f32, cy: f32, radius: f32) -> windows::core::Result<bool> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        gfx::push_circle_clip(dc, factory, cx, cy, radius)?;
        Ok(true)
    }

    fn pop_clip(&mut self) {
        if let Some(dc) = &self.dc {
            gfx::pop_clip(dc);
        }
    }

    fn draw_laser_stroke(
        &mut self,
        points: &[(f32, f32)],
        style: LaserStrokeStyle,
    ) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let factory = self.require_factory()?;
        let round = self.require_round()?;
        let brush = self.require_brush()?;
        gfx::draw_laser_stroke(dc, factory, round, brush, points, style)
    }

    fn draw_laser_cursor(&mut self, style: LaserCursorStyle) -> windows::core::Result<()> {
        let dc = self.require_dc()?;
        let brush = self.require_brush()?;
        gfx::draw_laser_cursor(dc, brush, style)
    }

    fn frame_ready(&mut self) -> bool {
        // Direct2D drawing is only valid inside NSH's `NativeComponent::draw` pass, never directly
        // inside pointer callbacks: returning `false` schedules an immediate redraw via `invalidate`.
        false
    }

    fn shift_down(&self) -> bool {
        // SAFETY: plain Win32 query reading modifier key state on the UI thread.
        unsafe { GetKeyState(i32::from(VK_SHIFT.0)) < 0 }
    }

    fn ctrl_down(&self) -> bool {
        // SAFETY: plain Win32 query reading modifier key state on the UI thread.
        unsafe { GetKeyState(i32::from(VK_CONTROL.0)) < 0 }
    }

    fn since_input_ms(&self, input: u64) -> Option<f64> {
        Some((now() - input as i64) as f64 * 1000.0 / frequency() as f64)
    }
}

/// The performance counter now.
fn now() -> i64 {
    let mut count = 0;
    // SAFETY: plain query; `count` lives for the call. It cannot fail on Windows XP and later.
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    count
}

/// Performance counter ticks per second.
fn frequency() -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut frequency = 1;
        // SAFETY: plain query; `frequency` lives for the call.
        let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
        frequency.max(1)
    })
}
