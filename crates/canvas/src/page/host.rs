//! What a platform gives the page canvas (plan D5): a surface to draw on and the services around it. The canvas's
//! logic ([`super::PageCanvas`]) is the same on every platform; each one (`ecclesia-canvas-win`, `-gtk`, `-mac`)
//! implements [`Host`] for its view and forwards its input to the canvas.

use std::fmt;

use ecclesia_mupdf::Pixmap;
use nsh_core::JsonValue;

pub use ecclesia_features::present::LaserMode;
pub use ecclesia_ink::pens::InkEffect;

use crate::Rect;

/// A quadrilateral on screen: its corners in pixels, in order around it.
pub type Quad = [(f32, f32); 4];

/// A point of a stroke on screen: `(x, y, width)`, all in pixels.
pub type InkPixel = (f32, f32, f32);

/// One incremental stroke span appended to a host's offscreen wet-ink layer during active drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WetInkSpan {
    /// Starting point `(x, y, width)` in canvas device pixels.
    pub start: InkPixel,
    /// Optional quadratic Bezier control point `(cx, cy)` in canvas device pixels.
    pub ctrl: Option<(f32, f32)>,
    /// Ending point `(x, y, width)` in canvas device pixels.
    pub end: InkPixel,
}

/// Visual styling for a unified optical laser stroke passed to [`Host::draw_laser_stroke`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaserStrokeStyle {
    /// Stroke rendering mode (`Solid`, `Hollow`, or `Dot`).
    pub mode: LaserMode,
    /// Laser RGB color packed as `0xRRGGBB`.
    pub rgb: u32,
    /// Constant stroke opacity (`0.0..=1.0`).
    pub alpha: f32,
    /// Outer stroke diameter in canvas device pixels.
    pub diameter_px: f32,
    /// Rim thickness in canvas device pixels for [`LaserMode::Hollow`].
    pub hollow_rim_px: f32,
}

/// Optical parameters for rendering the live laser cursor via [`Host::draw_laser_cursor`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaserCursorStyle {
    /// Cursor center `(x, y)` in canvas device pixels.
    pub center: (f32, f32),
    /// Active laser rendering mode (`Solid`, `Hollow`, or `Dot`).
    pub mode: LaserMode,
    /// Laser RGB color packed as `0xRRGGBB`.
    pub rgb: u32,
    /// Core radius in canvas device pixels (`diameter / 2`).
    pub core_radius_px: f32,
    /// Outer halo glow radius in canvas device pixels (`>= 3 * core_radius_px`).
    pub glow_radius_px: f32,
}

/// How a highlight or the reading ruler's band lies over the pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wash {
    /// Darkest wins: on light paper the colour tints the paper and dark text stays as it is.
    Darkest,
    /// Laid over at [`WASH_OPACITY`]: on dark paper (R.14), where darkest-wins would leave the paper as it is.
    Translucent,
}

/// How much of a translucent wash shows: enough to see on dark paper, little enough to keep its light text readable.
pub const WASH_OPACITY: f32 = 0.3;

/// Direction a soft-rounded scrollbar arrow triangle points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriangleDirection {
    /// Pointing upward (top of a vertical scrollbar).
    Up,
    /// Pointing downward (bottom of a vertical scrollbar).
    Down,
    /// Pointing left (start of a horizontal scrollbar).
    Left,
    /// Pointing right (end of a horizontal scrollbar).
    Right,
}

/// Horizontal text alignment for [`Host::draw_text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    /// Align text to the leading (left) edge of the destination rectangle.
    Left,
    /// Center text horizontally inside the destination rectangle.
    Center,
    /// Align text to the trailing (right) edge of the destination rectangle.
    Right,
}

/// How a mouse wheel event over the reference hover popover should act.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PopoverWheel {
    /// Scroll the previewed region vertically by `delta_y` device pixels (positive scrolls down).
    Scroll {
        /// Vertical scroll delta in device pixels.
        delta_y: f32,
    },
    /// Zoom the previewed region by `notches` wheel notches (positive zooms in, negative zooms out).
    Zoom {
        /// Signed wheel notch count (positive = zoom in, negative = zoom out).
        notches: f32,
    },
}

/// Wakes the canvas's thread from a worker: the host posts a message, schedules an idle callback or the like, and
/// then calls [`super::PageCanvas::jobs_done`] on its own thread. It is called at most once per batch of jobs.
pub type Wake = Box<dyn Fn() + Send + Sync>;

/// A platform's view of a page canvas. Colours are `0xRRGGBB`; positions and sizes are the view's pixels, from its
/// top left.
///
/// A frame is drawn between [`Host::begin`] and [`Host::end`], with the drawing calls in between. A drawing call
/// that fails ends the frame: the canvas then calls [`Host::lose_device`], forgets its images and asks for another
/// frame.
pub trait Host {
    /// A tile uploaded for drawing.
    type Image;
    /// Why drawing failed.
    type Error: fmt::Display;

    /// The view's size in pixels.
    fn size(&self) -> (f32, f32);

    /// Asks for a frame: the host calls [`super::PageCanvas::paint`] soon, on its thread.
    fn invalidate(&self);

    /// Asks to repaint only `rect` (in canvas device pixels) on the next frame.
    /// Hosts that do not support partial dirty-rect repainting fall back to [`Host::invalidate`].
    fn invalidate_rect(&self, _rect: Rect) {
        self.invalidate();
    }

    /// Tells the app something happened (the component's events: `pages`, `page`, `view`, `copy` and the rest).
    fn emit(&self, name: &str, data: JsonValue);

    /// Makes what wakes the canvas when a worker finishes.
    fn waker(&self) -> Wake;

    /// Uploads a rendered tile (RGB, `pixmap.components()` bytes a pixel), with its size in bytes; `None` (logged)
    /// when it can't. Called outside a frame, only while the host can draw.
    fn upload(&mut self, pixmap: &Pixmap) -> Option<(Self::Image, usize)>;

    /// Whether the host can upload images now: it has a device, or needs none.
    fn can_upload(&self) -> bool {
        true
    }

    /// Starts a frame of `width` × `height` pixels, making the device first if there is none.
    ///
    /// # Errors
    ///
    /// The device can't be made or the frame can't start.
    fn begin(&mut self, width: f32, height: f32) -> Result<(), Self::Error>;

    /// Ends the frame and shows it.
    ///
    /// # Errors
    ///
    /// The frame couldn't be shown: the device is lost.
    fn end(&mut self) -> Result<(), Self::Error>;

    /// The view changed size; the next frame has it.
    ///
    /// # Errors
    ///
    /// The device couldn't follow: it is lost.
    fn resize(&mut self, _width: u32, _height: u32) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Drops the device and every image made with it; the next frame makes a new one.
    fn lose_device(&mut self) {}

    /// Fills the whole frame with `rgb`.
    fn clear(&mut self, rgb: u32);

    /// Fills `rect` with `rgb`.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn fill(&mut self, rect: &Rect, rgb: u32) -> Result<(), Self::Error>;

    /// Draws `image` stretched over `dest`.
    fn image(&mut self, image: &Self::Image, dest: &Rect);

    /// Draws `image` stretched over `dest` at `opacity` (0 to 1) over what is there: the paper's grain (R.23).
    fn faint_image(&mut self, image: &Self::Image, dest: &Rect, opacity: f32);

    /// Fills `quads` with `rgb` the way a highlighter marks paper, laid as `wash` says (with [`Wash::Darkest`],
    /// each pixel keeps the darker of itself and `rgb`, channel by channel).
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn highlight(&mut self, quads: &[Quad], rgb: u32, wash: Wash) -> Result<(), Self::Error>;

    /// Fills `rect` with its corners rounded by `radius` pixels, laid as `wash` says: the reading ruler's band.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn band(&mut self, rect: &Rect, radius: f32, rgb: u32, wash: Wash) -> Result<(), Self::Error>;

    /// Fills `rect` opaquely with `rgb`, with corners rounded by `radius` pixels.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn fill_rounded_rect(&mut self, rect: &Rect, radius: f32, rgb: u32) -> Result<(), Self::Error> {
        let w = rect.width();
        let h = rect.height();
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
            return Ok(());
        }
        let r = if radius.is_finite() {
            radius.clamp(0.0, (w * 0.5).min(h * 0.5))
        } else {
            0.0
        };
        if r <= 0.0 {
            return self.fill(rect, rgb);
        }
        let inner_w = (w - 2.0 * r).max(0.0);
        if inner_w > 0.0 {
            self.fill(&Rect::new(rect.x0 + r, rect.y0, inner_w, h), rgb)?;
        }
        let inner_h = (h - 2.0 * r).max(0.0);
        if inner_h > 0.0 {
            self.fill(&Rect::new(rect.x0, rect.y0 + r, w, inner_h), rgb)?;
        }
        let diameter = 2.0 * r;
        let corners = [
            (rect.x0 + r, rect.y0 + r),
            (rect.x1 - r, rect.y0 + r),
            (rect.x1 - r, rect.y1 - r),
            (rect.x0 + r, rect.y1 - r),
        ];
        for (cx, cy) in corners {
            self.polyline(&[(cx, cy, diameter)], rgb)?;
        }
        Ok(())
    }

    /// Strokes the perimeter of `rect` with corners rounded by `radius` pixels, using an
    /// anti-aliased `width`-pixel stroke kept strictly inside `rect` in `rgb`.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn stroke_rounded_rect(
        &mut self,
        rect: &Rect,
        radius: f32,
        width: f32,
        rgb: u32,
    ) -> Result<(), Self::Error> {
        let w = rect.width();
        let h = rect.height();
        if !(w > 0.0
            && h > 0.0
            && width > 0.0
            && w.is_finite()
            && h.is_finite()
            && width.is_finite())
        {
            return Ok(());
        }
        let half = width * 0.5;
        let x0 = rect.x0 + half;
        let y0 = rect.y0 + half;
        let x1 = rect.x1 - half;
        let y1 = rect.y1 - half;
        if x1 <= x0 || y1 <= y0 {
            return self.fill_rounded_rect(rect, radius, rgb);
        }
        let r = if radius.is_finite() {
            (radius - half).clamp(0.0, ((x1 - x0) * 0.5).min((y1 - y0) * 0.5))
        } else {
            0.0
        };
        if r <= 0.0 {
            let ring = [
                (x0, y0, width),
                (x1, y0, width),
                (x1, y1, width),
                (x0, y1, width),
                (x0, y0, width),
            ];
            return self.polyline(&ring, rgb);
        }
        const ARC_STEPS: usize = 8;
        let mut points: Vec<InkPixel> = Vec::with_capacity(4 * (ARC_STEPS + 1) + 1);
        let arcs = [
            (x0 + r, y0 + r, std::f32::consts::PI),
            (x1 - r, y0 + r, 1.5 * std::f32::consts::PI),
            (x1 - r, y1 - r, 0.0_f32),
            (x0 + r, y1 - r, std::f32::consts::FRAC_PI_2),
        ];
        for (cx, cy, start_angle) in arcs {
            for step in 0..=ARC_STEPS {
                let t = step as f32 / ARC_STEPS as f32;
                let angle = start_angle + t * std::f32::consts::FRAC_PI_2;
                let (sin, cos) = angle.sin_cos();
                points.push((cx + r * cos, cy + r * sin, width));
            }
        }
        if let Some(&first) = points.first() {
            points.push(first);
        }
        self.polyline(&points, rgb)
    }

    /// Fills an antialiased triangle with softly rounded corners inside `rect`, pointing in `direction`.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn rounded_triangle(
        &mut self,
        rect: &Rect,
        direction: TriangleDirection,
        corner_radius: f32,
        rgb: u32,
    ) -> Result<(), Self::Error> {
        let _ = (rect, direction, corner_radius, rgb);
        Ok(())
    }

    /// Fills an antialiased circle centered at `center` (`(cx, cy)` in canvas device pixels) with
    /// `radius` pixels in `rgb` at `alpha` opacity (`0.0..=1.0`).
    ///
    /// Hosts that do not override this method treat it as a no-op.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn fill_circle(
        &mut self,
        _center: (f32, f32),
        _radius: f32,
        _rgb: u32,
        _alpha: f32,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Strokes an antialiased circle outline centered at `center` (`(cx, cy)` in canvas device
    /// pixels) with `radius` and stroke `width` pixels in `rgb` at `alpha` opacity (`0.0..=1.0`).
    ///
    /// Hosts that do not override this method treat it as a no-op.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn stroke_circle(
        &mut self,
        _center: (f32, f32),
        _radius: f32,
        _width: f32,
        _rgb: u32,
        _alpha: f32,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Strokes an antialiased line segment from `from` to `to` (in canvas device pixels) with
    /// stroke `width` pixels and round caps in `rgb` at `alpha` opacity (`0.0..=1.0`).
    ///
    /// Hosts that do not override this method treat it as a no-op.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn stroke_segment(
        &mut self,
        _from: (f32, f32),
        _to: (f32, f32),
        _width: f32,
        _rgb: u32,
        _alpha: f32,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Fills an antialiased closed polygon through `points` (in canvas device pixels) in `rgb` at
    /// `alpha` opacity (`0.0..=1.0`).
    ///
    /// Hosts that do not override this method treat it as a no-op.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn fill_polygon(
        &mut self,
        _points: &[(f32, f32)],
        _rgb: u32,
        _alpha: f32,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Draws single-line antialiased text inside `rect` at `font_size` device pixels in `rgb` with
    /// `alpha` opacity (`0.0..=1.0`), horizontally aligned according to `align`.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn draw_text(
        &mut self,
        rect: &Rect,
        text: &str,
        font_size: f32,
        rgb: u32,
        alpha: f32,
        align: TextAlign,
    ) -> Result<(), Self::Error> {
        let _ = (rect, text, font_size, rgb, alpha, align);
        Ok(())
    }

    /// Lays `rgb` at `alpha` (0 to 1) over all of `screen` but `hole`, whose corners are rounded by `radius` pixels.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn dim_outside(
        &mut self,
        screen: &Rect,
        hole: &Rect,
        radius: f32,
        rgb: u32,
        alpha: f32,
    ) -> Result<(), Self::Error>;

    /// Draws a stroke through `points`, each as wide as it says, with round joins and ends.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn polyline(&mut self, points: &[InkPixel], rgb: u32) -> Result<(), Self::Error>;

    /// Draws a stroke through `points` in `rgb` at `alpha` opacity (`0.0..=1.0`), with round joins and ends.
    /// Hosts that do not override this fall back to [`Host::polyline`] while `alpha` is visible.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn polyline_alpha(
        &mut self,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
    ) -> Result<(), Self::Error> {
        if alpha.clamp(0.0, 1.0) < 0.05 {
            return Ok(());
        }
        self.polyline(points, rgb)
    }

    /// Draws a smooth freehand ink stroke through `points` in `rgb` at `alpha` opacity (`0.0..=1.0`).
    /// Hosts that implement midpoint curve smoothing override this for pen/stylus ink while keeping
    /// [`Host::polyline`] strictly straight-segmented for geometric outlines and shapes.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn smooth_polyline_alpha(
        &mut self,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
    ) -> Result<(), Self::Error> {
        self.polyline_alpha(points, rgb, alpha)
    }

    /// Draws a smooth freehand ink stroke through `points` styled with gradient/metallic `effect`
    /// (falling back to `rgb`) at `alpha` opacity (`0.0..=1.0`).
    /// Hosts that do not implement GPU effect brushes fall back to [`Host::smooth_polyline_alpha`].
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn smooth_polyline_effect(
        &mut self,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
        _effect: InkEffect,
    ) -> Result<(), Self::Error> {
        self.smooth_polyline_alpha(points, rgb, alpha)
    }

    /// Prepares the host's incremental offscreen wet-ink layer for active stroke `stroke_id` under
    /// viewport/layout state `view_key` and solid color `rgb`.
    ///
    /// Returns `Ok(Some(baked_points))` when incremental wet-ink caching is supported (`0` if the
    /// layer was newly allocated or reset due to a new stroke, resize, or view change), or
    /// `Ok(None)` on hosts that render the full active stroke every frame.
    ///
    /// # Errors
    ///
    /// Offscreen target creation or clearing failed.
    fn wet_ink_prepare(
        &mut self,
        _stroke_id: u64,
        _view_key: u64,
        _rgb: u32,
    ) -> Result<Option<usize>, Self::Error> {
        Ok(None)
    }

    /// Appends newly finalized `spans` onto the offscreen wet-ink layer at full opacity and records
    /// `baked_points` as the number of source stroke points now baked into the layer.
    ///
    /// # Errors
    ///
    /// Offscreen drawing failed.
    fn wet_ink_append(
        &mut self,
        _spans: &[WetInkSpan],
        _rgb: u32,
        _baked_points: usize,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Composites the offscreen wet-ink layer onto the active frame at `alpha` opacity (`0.0..=1.0`).
    ///
    /// # Errors
    ///
    /// Compositing failed.
    fn wet_ink_composite(&mut self, _alpha: f32) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Resets the offscreen wet-ink layer after a stroke finishes, cancels, or the document changes.
    fn wet_ink_clear(&mut self) {}

    /// Returns `true` if the host already holds cached GPU geometry for committed pending stroke
    /// `stroke_id` at `view_key`, allowing the canvas to skip rebuilding screen-space point lists.
    #[must_use]
    fn has_cached_stroke(&self, _stroke_id: u64, _view_key: u64) -> bool {
        false
    }

    /// Draws committed pending stroke `stroke_id` at `view_key`, reusing cached GPU geometry when
    /// available or building and caching it from `points` otherwise.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn draw_cached_stroke(
        &mut self,
        _stroke_id: u64,
        _view_key: u64,
        points: &[InkPixel],
        rgb: u32,
        alpha: f32,
        effect: InkEffect,
    ) -> Result<(), Self::Error> {
        if effect.is_effect() {
            self.smooth_polyline_effect(points, rgb, alpha, effect)
        } else {
            self.smooth_polyline_alpha(points, rgb, alpha)
        }
    }

    /// Drops any cached committed stroke geometries whose identifiers are not in `live_ids`.
    fn retain_cached_strokes(&mut self, _live_ids: &[u64]) {}

    /// Pushes a circular clip mask centered at `(cx, cy)` with `radius` pixels.
    /// Returns `true` when the clip was pushed (caller must pair with [`Host::pop_clip`]).
    ///
    /// # Errors
    ///
    /// Clip creation failed.
    fn push_circle_clip(&mut self, _cx: f32, _cy: f32, _radius: f32) -> Result<bool, Self::Error> {
        Ok(false)
    }

    /// Draws an optical laser pointer stroke through `points` (canvas device pixels) in a single
    /// unified pass according to `style`.
    ///
    /// Hosts with native GPU path-widening and geometry subtraction (such as Direct2D on Windows)
    /// override this to render crisp hollow subtracted beams and single-pass translucent solid
    /// strokes; other hosts fall back to existing polyline and rounded-stroke primitives.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn draw_laser_stroke(
        &mut self,
        points: &[(f32, f32)],
        style: LaserStrokeStyle,
    ) -> Result<(), Self::Error> {
        let alpha = style.alpha.clamp(0.0, 1.0);
        if points.is_empty()
            || alpha <= 0.0
            || !style.diameter_px.is_finite()
            || style.diameter_px <= 0.0
        {
            return Ok(());
        }
        match style.mode {
            LaserMode::Dot => {
                if let Some(&(x, y)) = points.last()
                    && x.is_finite()
                    && y.is_finite()
                {
                    self.polyline_alpha(&[(x, y, style.diameter_px)], style.rgb, alpha)?;
                }
            }
            LaserMode::Solid => {
                let ink: Vec<InkPixel> = points
                    .iter()
                    .copied()
                    .filter(|(x, y)| x.is_finite() && y.is_finite())
                    .map(|(x, y)| (x, y, style.diameter_px))
                    .collect();
                if !ink.is_empty() {
                    self.polyline_alpha(&ink, style.rgb, alpha)?;
                }
            }
            LaserMode::Hollow => {
                let finite: Vec<(f32, f32)> = points
                    .iter()
                    .copied()
                    .filter(|(x, y)| x.is_finite() && y.is_finite())
                    .collect();
                if finite.is_empty() {
                    return Ok(());
                }
                let rim = style.hollow_rim_px.max(0.5);
                if finite.len() == 1 {
                    let (x, y) = finite[0];
                    let r = (style.diameter_px * 0.5).max(0.5);
                    let rect = Rect::new(x - r, y - r, 2.0 * r, 2.0 * r);
                    self.stroke_rounded_rect(&rect, r, rim, style.rgb)?;
                } else {
                    let ink: Vec<InkPixel> = finite.into_iter().map(|(x, y)| (x, y, rim)).collect();
                    self.polyline_alpha(&ink, style.rgb, alpha)?;
                }
            }
        }
        Ok(())
    }

    /// Draws the live optical radial-glow laser cursor described by `style`.
    ///
    /// Hosts with native radial gradient brushes override this for smooth quadratic optical halo
    /// falloff; other hosts fall back to layered antialiased circle primitives.
    ///
    /// # Errors
    ///
    /// Drawing failed.
    fn draw_laser_cursor(&mut self, style: LaserCursorStyle) -> Result<(), Self::Error> {
        let (cx, cy) = style.center;
        if !(cx.is_finite()
            && cy.is_finite()
            && style.core_radius_px.is_finite()
            && style.core_radius_px > 0.0
            && style.glow_radius_px.is_finite()
            && style.glow_radius_px > 0.0)
        {
            return Ok(());
        }
        let core_r = style.core_radius_px;
        let glow_r = style.glow_radius_px.max(core_r * 1.5);
        match style.mode {
            LaserMode::Hollow => {
                let ring_w = (core_r * 0.45).max(1.25);
                let ring_r = (core_r - ring_w * 0.5).max(0.75);
                let mid_glow_r = core_r + (glow_r - core_r) * 0.45;
                self.stroke_circle(
                    style.center,
                    mid_glow_r,
                    (glow_r - core_r) * 0.65,
                    style.rgb,
                    0.18,
                )?;
                self.stroke_circle(style.center, ring_r, ring_w, style.rgb, 0.95)?;
                self.stroke_circle(
                    style.center,
                    ring_r,
                    (ring_w * 0.26).clamp(0.5, 1.4),
                    0xff_ffff,
                    0.65,
                )?;
            }
            LaserMode::Solid | LaserMode::Dot => {
                let mid_glow_r = core_r + (glow_r - core_r) * 0.45;
                self.fill_circle(style.center, glow_r, style.rgb, 0.16)?;
                self.fill_circle(style.center, mid_glow_r, style.rgb, 0.34)?;
                self.fill_circle(style.center, core_r, style.rgb, 0.96)?;
                self.fill_circle(style.center, (core_r * 0.42).max(1.0), 0xff_ffff, 0.95)?;
            }
        }
        Ok(())
    }

    /// Pops the most recent clip mask pushed by [`Host::push_circle_clip`].
    fn pop_clip(&mut self) {}

    /// The text, links or notes screen readers read changed.
    fn content_changed(&self) {}

    /// The selected text changed.
    fn selection_changed(&self) {}

    /// The app's pixels a point at 100 %: 96 / 72 where the UI is laid out in pixels of 1/96 inch (Windows, GTK),
    /// 1 where it is in points (macOS). The margin column (A.11) is placed in them.
    fn ui_pixels_per_point(&self) -> f32 {
        96.0 / 72.0
    }

    /// Whether Shift is held down now, for snapping a shape being drawn (A.8).
    fn shift_down(&self) -> bool {
        false
    }

    /// Whether Ctrl (Command on macOS) is held down now, for adding to the selection of annotations (A.13).
    fn ctrl_down(&self) -> bool {
        false
    }

    /// The system draws a stroke's newest points ahead of the app's frames (Windows' ink trail), in `rgb`.
    fn trail_start(&mut self, _rgb: u32) {}

    /// Hands `points` to that trail; a token to take them off it again, or `None` without a trail.
    fn trail_add(&mut self, _points: &[InkPixel]) -> Option<u32> {
        None
    }

    /// Takes the points of `token` off the trail: the app's frame shows them now.
    fn trail_remove(&mut self, _token: u32) {}

    /// Whether a frame can be drawn now without waiting for the display.
    fn frame_ready(&mut self) -> bool {
        true
    }

    /// Milliseconds since input time stamp `input` (the host's clock, as its pen samples carry), for the ink latency
    /// log; `None` when the host can't tell.
    fn since_input_ms(&self, _input: u64) -> Option<f64> {
        None
    }
}
