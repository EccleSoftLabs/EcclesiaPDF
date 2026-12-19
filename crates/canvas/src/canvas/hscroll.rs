//! Auto-expanding bottom horizontal scrollbar for [`PageCanvas`]: appears whenever the laid-out
//! document is wider than the viewport (for example, zoomed-in PDFs, wide facing/book spreads, or
//! large images), matching the vertical mini-map scrollbar's 16 px hover-expanding Fluent style.

use ecclesia_features::read::minimap::{self, Palette};

use super::PageCanvas;
use crate::Rect;
use crate::page::host::{Host, TriangleDirection, Wash};

/// Room between the strip and the view's edges, in pixels at 96 dpi.
const INSET: f32 = 2.0;
/// A view shorter than this many strips draws none: the pages need the room.
const MIN_VIEW_HEIGHT: f32 = 8.0;
/// Least width of the scrollable track between the left and right arrows, in pixels at 96 dpi.
const MIN_TRACK_WIDTH: f32 = 24.0;
/// Vertical inset on each side of the expanded scrollbar thumb pill, in pixels at 96 dpi.
const THUMB_INSET_Y: f32 = 3.0;
/// Least height of the expanded scrollbar thumb pill, in pixels at 96 dpi.
const MIN_THUMB_HEIGHT: f32 = 4.0;
/// Slim resting height of the scrollbar thumb pill when the pointer is away, in pixels at 96 dpi.
const RESTING_THUMB_HEIGHT: f32 = 4.0;
/// Minimum thumb width in pixels at 96 dpi so zoomed documents remain easy to grab.
const MIN_THUMB_WIDTH: f32 = 32.0;
/// Height of each horizontal arrow triangle along the perpendicular axis, in pixels at 96 dpi.
const ARROW_TRIANGLE_SPAN: f32 = 9.5;
/// Depth of each horizontal arrow triangle along the pointing axis, in pixels at 96 dpi.
const ARROW_TRIANGLE_DEPTH: f32 = 6.2;
/// Corner rounding of each scrollbar arrow triangle, in pixels at 96 dpi.
const ARROW_CORNER_RADIUS: f32 = 1.9;
/// Share of the viewport's width scrolled per press on a left/right scrollbar arrow button.
const ARROW_SCROLL_FRACTION: f32 = 0.15;
/// Least horizontal scroll step per press on a scrollbar arrow button, in pixels at 96 dpi.
const MIN_ARROW_SCROLL: f32 = 80.0;
/// Horizontal overflow tolerance in layout points below which the content counts as fitting.
const OVERFLOW_EPSILON: f32 = 0.5;

/// The canvas's bottom horizontal scrollbar state.
#[derive(Default)]
pub(super) struct HorizontalScroll {
    /// While held: how far right of the thumb's middle the pointer is, in device pixels.
    held: Option<f32>,
    /// Whether the pointer is currently hovering the horizontal scrollbar strip.
    hovered: bool,
}

impl HorizontalScroll {
    /// Resets transient hover and drag state when the document closes.
    pub(super) fn forget(&mut self) {
        self.held = None;
        self.hovered = false;
    }
}

/// The horizontal scrollbar strip's regions and content metrics.
struct HStrip {
    /// Full strip rectangle including both arrow buttons and the track.
    rect: Rect,
    /// Left scrollbar arrow button area.
    left_arrow: Rect,
    /// Right scrollbar arrow button area.
    right_arrow: Rect,
    /// Scrollable track between the left and right arrows.
    track: Rect,
    /// Total laid-out width in layout points.
    total_w: f32,
    /// Visible horizontal span `(x0, x1)` in layout points.
    visible: (f32, f32),
}

impl<H: Host> PageCanvas<H> {
    /// Computes the horizontal scrollbar strip when content overflows the viewport horizontally.
    fn hstrip(&self) -> Option<HStrip> {
        if self.layout.is_empty() {
            return None;
        }
        let visible = self.viewport.visible();
        let total_w = self.layout.width();
        if total_w <= visible.width() + OVERFLOW_EPSILON {
            return None;
        }
        let scale = self.dpi_scale();
        let (width, height) = self.viewport_size();
        let strip_h = minimap::WIDTH * scale;
        if height < MIN_VIEW_HEIGHT * strip_h {
            return None;
        }
        let inset = INSET * scale;
        let arrow_w = minimap::ARROW_HEIGHT * scale;
        let right_reserve = if self.minimap_visible() {
            strip_h + inset
        } else {
            0.0
        };
        let usable_w = width - 2.0 * inset - right_reserve;
        if usable_w < 2.0 * arrow_w + MIN_TRACK_WIDTH * scale {
            return None;
        }
        let y = height - inset - strip_h;
        let rect = Rect::new(inset, y, usable_w, strip_h);
        let left_arrow = Rect::new(rect.x0, y, arrow_w, strip_h);
        let right_arrow = Rect::new(rect.x1 - arrow_w, y, arrow_w, strip_h);
        let track = Rect::new(left_arrow.x1, y, right_arrow.x0 - left_arrow.x1, strip_h);
        Some(HStrip {
            rect,
            left_arrow,
            right_arrow,
            track,
            total_w,
            visible: (visible.x0, visible.x1),
        })
    }

    /// Draws the bottom horizontal scrollbar over the pages whenever content exceeds viewport width.
    pub(super) fn draw_hscroll(&mut self) -> Result<(), H::Error> {
        let Some(strip) = self.hstrip() else {
            return Ok(());
        };
        let px = self.dpi_scale();
        let (x0, x1) = thumb_span(
            strip.visible.0,
            strip.visible.1,
            strip.total_w,
            strip.track.x0,
            strip.track.width(),
            MIN_THUMB_WIDTH * px,
        );
        let expanded = self.hscroll.hovered || self.hscroll.held.is_some();
        let palette = Palette::for_background(self.background);
        let host = &mut self.host;

        if expanded {
            let left_tri = arrow_triangle_rect(&strip.left_arrow, px);
            let right_tri = arrow_triangle_rect(&strip.right_arrow, px);
            let corner_radius = ARROW_CORNER_RADIUS * px;
            let thumb_h =
                (strip.track.height() - 2.0 * THUMB_INSET_Y * px).max(MIN_THUMB_HEIGHT * px);
            let thumb_y = strip.track.y0 + (strip.track.height() - thumb_h) * 0.5;
            host.fill(&strip.rect, palette.track)?;
            host.rounded_triangle(
                &left_tri,
                TriangleDirection::Left,
                corner_radius,
                palette.arrow,
            )?;
            host.rounded_triangle(
                &right_tri,
                TriangleDirection::Right,
                corner_radius,
                palette.arrow,
            )?;
            host.band(
                &Rect::new(x0, thumb_y, x1 - x0, thumb_h),
                thumb_h * 0.5,
                palette.thumb,
                Wash::Translucent,
            )?;
        } else {
            let resting_h = (RESTING_THUMB_HEIGHT * px).min(strip.track.height());
            let thumb_y = strip.track.y1 - THUMB_INSET_Y * px - resting_h;
            host.band(
                &Rect::new(x0, thumb_y, x1 - x0, resting_h),
                resting_h * 0.5,
                palette.thumb,
                Wash::Translucent,
            )?;
        }
        Ok(())
    }

    /// Handles a left mouse press at client pixel (`x`, `y`) on the horizontal scrollbar.
    /// Returns whether the scrollbar consumed the press.
    pub(super) fn hscroll_down(&mut self, x: i32, y: i32) -> bool {
        let Some(strip) = self.hstrip() else {
            return false;
        };
        let (x, y) = (x as f32, y as f32);
        if !contains(&strip.rect, x, y) {
            return false;
        }
        if contains(&strip.left_arrow, x, y) {
            let step = (self.viewport_size().0 * ARROW_SCROLL_FRACTION)
                .max(MIN_ARROW_SCROLL * self.dpi_scale());
            self.scroll_by(-step, 0.0);
            return true;
        }
        if contains(&strip.right_arrow, x, y) {
            let step = (self.viewport_size().0 * ARROW_SCROLL_FRACTION)
                .max(MIN_ARROW_SCROLL * self.dpi_scale());
            self.scroll_by(step, 0.0);
            return true;
        }
        let px = self.dpi_scale();
        let (x0, x1) = thumb_span(
            strip.visible.0,
            strip.visible.1,
            strip.total_w,
            strip.track.x0,
            strip.track.width(),
            MIN_THUMB_WIDTH * px,
        );
        let grab = if (x0..=x1).contains(&x) {
            x - (x0 + x1) * 0.5
        } else {
            0.0
        };
        self.hscroll.held = Some(grab);
        self.scroll_horizontal_to(&strip, x, grab);
        true
    }

    /// Handles pointer motion while dragging the horizontal scrollbar thumb.
    pub(super) fn hscroll_drag(&mut self, x: i32) -> bool {
        let Some(grab) = self.hscroll.held else {
            return false;
        };
        if let Some(strip) = self.hstrip() {
            self.scroll_horizontal_to(&strip, x as f32, grab);
        }
        true
    }

    /// Releases an active horizontal scrollbar thumb drag.
    pub(super) fn hscroll_up(&mut self) -> bool {
        if self.hscroll.held.take().is_some() {
            self.invalidate();
            true
        } else {
            false
        }
    }

    /// Tracks whether the pointer is hovering over the visible horizontal scrollbar strip.
    pub(super) fn hscroll_hover(&mut self, at: Option<(i32, i32)>) {
        let over = at.is_some_and(|(x, y)| {
            self.hstrip()
                .is_some_and(|strip| contains(&strip.rect, x as f32, y as f32))
        });
        if self.hscroll.hovered != over {
            self.hscroll.hovered = over;
            self.invalidate();
        }
    }

    /// Whether the horizontal scrollbar is held or under the pointer at client pixel (`x`, `y`).
    pub(super) fn over_hscroll(&self, x: i32, y: i32) -> bool {
        if self.hscroll.held.is_some() {
            return true;
        }
        self.hstrip()
            .is_some_and(|strip| contains(&strip.rect, x as f32, y as f32))
    }

    /// Scrolls horizontally so the thumb center sits at `pointer_x - grab` along `strip.track`.
    fn scroll_horizontal_to(&mut self, strip: &HStrip, pointer_x: f32, grab: f32) {
        let px = self.dpi_scale();
        let (x0, x1) = thumb_span(
            strip.visible.0,
            strip.visible.1,
            strip.total_w,
            strip.track.x0,
            strip.track.width(),
            MIN_THUMB_WIDTH * px,
        );
        let target = scroll_target_for_x(
            pointer_x,
            grab,
            x1 - x0,
            strip.total_w,
            strip.visible.1 - strip.visible.0,
            strip.track.x0,
            strip.track.width(),
        );
        let delta = (target - strip.visible.0) * self.viewport.scale();
        self.scroll_by(delta, 0.0);
    }
}

/// Computes the horizontal thumb pixel span `(x0, x1)` along a track starting at `track_x0`.
pub(super) fn thumb_span(
    from: f32,
    to: f32,
    total_w: f32,
    track_x0: f32,
    track_w: f32,
    min_thumb: f32,
) -> (f32, f32) {
    if !(total_w > 0.0 && track_w > 0.0) {
        return (track_x0, track_x0);
    }
    let visible_w = (to - from).clamp(0.0, total_w);
    let max_scroll = (total_w - visible_w).max(0.0);
    let thumb_w = (track_w * (visible_w / total_w)).clamp(min_thumb.min(track_w), track_w);
    let travel = (track_w - thumb_w).max(0.0);
    let progress = if max_scroll > 0.0 {
        (from / max_scroll).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let x0 = track_x0 + progress * travel;
    (x0, x0 + thumb_w)
}

/// Computes the target horizontal layout scroll offset `x` for a pointer at `pointer_x` holding
/// the thumb `grab` pixels right of its center.
pub(super) fn scroll_target_for_x(
    pointer_x: f32,
    grab: f32,
    thumb_w: f32,
    total_w: f32,
    visible_w: f32,
    track_x0: f32,
    track_w: f32,
) -> f32 {
    let max_scroll = (total_w - visible_w).max(0.0);
    let travel = (track_w - thumb_w).max(0.0);
    if max_scroll <= 0.0 || travel <= 0.0 {
        return 0.0;
    }
    let thumb_left = (pointer_x - grab) - thumb_w * 0.5;
    let progress = ((thumb_left - track_x0) / travel).clamp(0.0, 1.0);
    progress * max_scroll
}

/// Whether client pixel (`x`, `y`) lies inside `rect`.
fn contains(rect: &Rect, x: f32, y: f32) -> bool {
    x >= rect.x0 && x < rect.x1 && y >= rect.y0 && y < rect.y1
}

/// Centered bounding box for a left/right scrollbar arrow triangle inside `button`.
fn arrow_triangle_rect(button: &Rect, px: f32) -> Rect {
    let w = ARROW_TRIANGLE_DEPTH * px;
    let h = ARROW_TRIANGLE_SPAN * px;
    Rect::new(
        button.x0 + (button.width() - w) * 0.5,
        button.y0 + (button.height() - h) * 0.5,
        w,
        h,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_span_maps_start_middle_and_end() {
        let (s0, s1) = thumb_span(0.0, 400.0, 1000.0, 20.0, 500.0, 32.0);
        assert!((s0 - 20.0).abs() < 1e-3);
        assert!((s1 - 220.0).abs() < 1e-3);

        let (m0, m1) = thumb_span(300.0, 700.0, 1000.0, 20.0, 500.0, 32.0);
        assert!((m0 - 170.0).abs() < 1e-3);
        assert!((m1 - 370.0).abs() < 1e-3);

        let (e0, e1) = thumb_span(600.0, 1000.0, 1000.0, 20.0, 500.0, 32.0);
        assert!((e0 - 320.0).abs() < 1e-3);
        assert!((e1 - 520.0).abs() < 1e-3);
    }

    #[test]
    fn thumb_span_enforces_minimum_thumb_width() {
        let (x0, x1) = thumb_span(0.0, 10.0, 10_000.0, 10.0, 400.0, 32.0);
        assert!((x1 - x0 - 32.0).abs() < 1e-3);
    }

    #[test]
    fn scroll_target_for_x_round_trips_and_clamps() {
        let (x0, x1) = thumb_span(300.0, 700.0, 1000.0, 20.0, 500.0, 32.0);
        let mid = (x0 + x1) * 0.5;
        let target = scroll_target_for_x(mid, 0.0, x1 - x0, 1000.0, 400.0, 20.0, 500.0);
        assert!((target - 300.0).abs() < 1e-3);

        let clamped_left = scroll_target_for_x(-500.0, 0.0, x1 - x0, 1000.0, 400.0, 20.0, 500.0);
        assert!((clamped_left - 0.0).abs() < 1e-3);

        let clamped_right = scroll_target_for_x(5000.0, 0.0, x1 - x0, 1000.0, 400.0, 20.0, 500.0);
        assert!((clamped_right - 600.0).abs() < 1e-3);
    }
}
