//! Interactive distance measurement tool (`measureMode` prop):
//! while active, shows a crosshair cursor, draws a live measurement line with perpendicular
//! endpoint ticks and a crisp pill badge showing the distance in `pt`, and on mouse-up emits
//! `"measurePoints"` with `{"page": page_idx, "x1": x1, "y1": y1, "x2": x2, "y2": y2}` in page points.

use ecclesia_features::annotate::shapes;
use ecclesia_mupdf::PagePoint;

use super::PageCanvas;
use crate::Rect;
use crate::page::host::{Host, InkPixel, Wash};
use crate::page::placement::Placement;

/// Measurement line colour on light paper.
const LINE_LIGHT: u32 = 0x0284c7;
/// Measurement line colour on dark or CAD blueprint paper.
const LINE_DARK: u32 = 0x38bdf8;
/// Pill badge background colour.
const PILL_BG: u32 = 0x0f172a;
/// Pill badge text colour.
const PILL_TEXT: u32 = 0xf8fafc;
/// Minimum drag distance in page points before emitting `"measurePoints"`.
const MIN_MEASURE_PT: f32 = 0.5;

/// Live distance measurement drag in page points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MeasureDrag {
    page: usize,
    from: PagePoint,
    to: PagePoint,
}

/// Interactive measurement tool state.
#[derive(Debug, Default)]
pub(super) struct Measure {
    enabled: bool,
    drag: Option<MeasureDrag>,
}

impl<H: Host> PageCanvas<H> {
    /// Enables or disables interactive measurement mode (the `measureMode` prop).
    pub(crate) fn set_measure_mode(&mut self, enabled: bool) {
        if self.measure.enabled != enabled {
            self.measure.enabled = enabled;
            if !enabled && self.measure.drag.take().is_some() {
                self.invalidate();
            }
        }
    }

    /// Whether interactive measurement mode is currently active.
    pub(super) fn measure_mode_on(&self) -> bool {
        self.measure.enabled
    }

    /// Starts a measurement drag on the page at client pixel `(x, y)`.
    pub(super) fn measure_down(&mut self, x: i32, y: i32) -> bool {
        if !self.measure.enabled {
            return false;
        }
        let Some((page, from)) = self.page_point(x, y) else {
            return false;
        };
        self.measure.drag = Some(MeasureDrag {
            page,
            from,
            to: from,
        });
        self.invalidate();
        true
    }

    /// Updates an in-progress measurement drag as the pointer moves.
    pub(super) fn measure_moved(&mut self, at: Option<(i32, i32)>) -> bool {
        let Some(drag) = self.measure.drag else {
            return false;
        };
        if let Some((x, y)) = at
            && let Some(mut to) = self.point_on(drag.page, x, y)
        {
            if self.host.shift_down() {
                to = shapes::snap(drag.from, to);
            }
            if to != drag.to {
                self.measure.drag = Some(MeasureDrag { to, ..drag });
                self.invalidate();
            }
        }
        true
    }

    /// Completes a measurement drag on mouse-up and emits `"measurePoints"`.
    pub(super) fn measure_up(&mut self, x: i32, y: i32) -> bool {
        let Some(drag) = self.measure.drag.take() else {
            return false;
        };
        let mut to = self.point_on(drag.page, x, y).unwrap_or(drag.to);
        if self.host.shift_down() {
            to = shapes::snap(drag.from, to);
        }
        let dist = (to.x - drag.from.x).hypot(to.y - drag.from.y);
        if dist >= MIN_MEASURE_PT {
            self.emit(
                "measurePoints",
                serde_json::json!({
                    "page": drag.page,
                    "x1": drag.from.x,
                    "y1": drag.from.y,
                    "x2": to.x,
                    "y2": to.y,
                }),
            );
        }
        self.invalidate();
        true
    }

    /// Cancels an active measurement drag when mouse capture is lost or document closes.
    pub(super) fn measure_cancel(&mut self) {
        if self.measure.drag.take().is_some() {
            self.invalidate();
        }
    }

    /// Draws the active measurement line, perpendicular endpoint ticks, and distance pill badge.
    pub(super) fn draw_measure(&mut self) -> Result<(), H::Error> {
        let Some(drag) = self.measure.drag else {
            return Ok(());
        };
        let Some(placement) =
            Placement::of_page(&self.layout, &self.bounds, self.view.rotation, drag.page)
        else {
            return Ok(());
        };
        let to_screen = |pt: PagePoint| {
            let (lx, ly) = placement.to_layout(pt);
            self.viewport.to_screen_point(lx, ly)
        };
        let (ax, ay) = to_screen(drag.from);
        let (bx, by) = to_screen(drag.to);
        let scale = self.dpi_scale().max(1.0);
        let line_color = if self.wash() == Wash::Translucent {
            LINE_DARK
        } else {
            LINE_LIGHT
        };
        let stroke_w = 2.0 * scale;

        // Main measurement line.
        self.host
            .polyline(&[(ax, ay, stroke_w), (bx, by, stroke_w)], line_color)?;

        // Perpendicular endpoint ticks and crisp endpoint dots.
        let (dx, dy) = (bx - ax, by - ay);
        let len = dx.hypot(dy);
        let (nx, ny) = if len > 0.01 {
            (-dy / len, dx / len)
        } else {
            (0.0, 1.0)
        };
        let half_tick = 6.5 * scale;
        for (px, py) in [(ax, ay), (bx, by)] {
            self.host.polyline(
                &[
                    (px - nx * half_tick, py - ny * half_tick, stroke_w),
                    (px + nx * half_tick, py + ny * half_tick, stroke_w),
                ],
                line_color,
            )?;
            self.host.polyline(&[(px, py, 5.0 * scale)], line_color)?;
        }

        // Distance pill badge in page points.
        let dist_pt = (drag.to.x - drag.from.x).hypot(drag.to.y - drag.from.y);
        let label = format!("{dist_pt:.1} pt");
        let char_w = 6.2 * scale;
        let char_h = 9.5 * scale;
        let char_gap = 2.2 * scale;
        let pad_x = 8.5 * scale;
        let pad_y = 5.0 * scale;
        let text_w = label_width(&label, char_w, char_gap);
        let pill_w = text_w + 2.0 * pad_x;
        let pill_h = char_h + 2.0 * pad_y;

        let mx = (ax + bx) * 0.5;
        let my = (ay + by) * 0.5;
        let (view_w, view_h) = (self.viewport.width(), self.viewport.height());
        let margin = 6.0 * scale;
        let pill_x = (mx - pill_w * 0.5).clamp(margin, (view_w - pill_w - margin).max(margin));
        let preferred_y = my - pill_h - 10.0 * scale;
        let pill_y = if preferred_y >= margin {
            preferred_y
        } else {
            (my + 10.0 * scale).clamp(margin, (view_h - pill_h - margin).max(margin))
        };
        let pill = Rect::new(pill_x, pill_y, pill_w, pill_h);
        let radius = pill_h * 0.5;

        // Soft shadow, pill body, crisp accent border, and vector distance label.
        self.host.band(
            &Rect::new(pill.x0, pill.y0 + 2.0 * scale, pill_w, pill_h),
            radius,
            0x000000,
            Wash::Translucent,
        )?;
        self.host.fill_rounded_rect(&pill, radius, PILL_BG)?;
        self.host
            .stroke_rounded_rect(&pill, radius, (1.25 * scale).max(1.0), line_color)?;
        draw_label(
            &mut self.host,
            &label,
            pill.x0 + pad_x,
            pill.y0 + pad_y,
            char_w,
            char_h,
            char_gap,
            (1.4 * scale).max(1.0),
            PILL_TEXT,
        )?;
        Ok(())
    }
}

/// Computes the horizontal advance width of `label` in pixels.
fn label_width(label: &str, char_w: f32, char_gap: f32) -> f32 {
    let mut width = 0.0;
    for (index, ch) in label.chars().enumerate() {
        if index > 0 {
            width += char_gap;
        }
        width += glyph_advance(ch, char_w);
    }
    width
}

fn glyph_advance(ch: char, char_w: f32) -> f32 {
    match ch {
        '.' => char_w * 0.35,
        ' ' => char_w * 0.45,
        '1' | 't' => char_w * 0.72,
        _ => char_w,
    }
}

/// Draws crisp antialiased vector stroke glyphs for digits `0-9`, `.`, ` `, `p`, and `t`.
#[expect(clippy::too_many_arguments)]
fn draw_label<H: Host>(
    host: &mut H,
    label: &str,
    mut x: f32,
    y: f32,
    char_w: f32,
    char_h: f32,
    char_gap: f32,
    stroke_w: f32,
    rgb: u32,
) -> Result<(), H::Error> {
    for ch in label.chars() {
        let adv = glyph_advance(ch, char_w);
        draw_glyph(host, ch, x, y, adv, char_h, stroke_w, rgb)?;
        x += adv + char_gap;
    }
    Ok(())
}

/// Normalized (`0..=1`, `0..=1`) stroke paths for measurement badge characters.
#[expect(clippy::too_many_arguments)]
fn draw_glyph<H: Host>(
    host: &mut H,
    ch: char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    stroke_w: f32,
    rgb: u32,
) -> Result<(), H::Error> {
    let strokes: &[&[(f32, f32)]] = match ch {
        '0' => &[&[
            (0.2, 0.05),
            (0.8, 0.05),
            (0.95, 0.25),
            (0.95, 0.75),
            (0.8, 0.95),
            (0.2, 0.95),
            (0.05, 0.75),
            (0.05, 0.25),
            (0.2, 0.05),
        ]],
        '1' => &[
            &[(0.2, 0.22), (0.55, 0.05), (0.55, 0.95)],
            &[(0.2, 0.95), (0.9, 0.95)],
        ],
        '2' => &[&[
            (0.1, 0.25),
            (0.25, 0.05),
            (0.75, 0.05),
            (0.92, 0.22),
            (0.92, 0.38),
            (0.1, 0.95),
            (0.95, 0.95),
        ]],
        '3' => &[&[
            (0.12, 0.15),
            (0.3, 0.05),
            (0.78, 0.05),
            (0.92, 0.22),
            (0.78, 0.45),
            (0.4, 0.48),
            (0.82, 0.55),
            (0.95, 0.75),
            (0.78, 0.95),
            (0.25, 0.95),
            (0.1, 0.85),
        ]],
        '4' => &[&[(0.72, 0.95), (0.72, 0.05), (0.08, 0.68), (0.95, 0.68)]],
        '5' => &[&[
            (0.88, 0.05),
            (0.15, 0.05),
            (0.12, 0.45),
            (0.72, 0.45),
            (0.92, 0.6),
            (0.92, 0.8),
            (0.75, 0.95),
            (0.22, 0.95),
            (0.08, 0.82),
        ]],
        '6' => &[&[
            (0.82, 0.1),
            (0.35, 0.05),
            (0.1, 0.3),
            (0.1, 0.8),
            (0.28, 0.95),
            (0.75, 0.95),
            (0.92, 0.78),
            (0.92, 0.58),
            (0.75, 0.45),
            (0.12, 0.45),
        ]],
        '7' => &[&[(0.08, 0.05), (0.92, 0.05), (0.38, 0.95)]],
        '8' => &[
            &[
                (0.25, 0.47),
                (0.12, 0.35),
                (0.12, 0.18),
                (0.28, 0.05),
                (0.72, 0.05),
                (0.88, 0.18),
                (0.88, 0.35),
                (0.75, 0.47),
                (0.25, 0.47),
            ],
            &[
                (0.25, 0.47),
                (0.08, 0.62),
                (0.08, 0.8),
                (0.25, 0.95),
                (0.75, 0.95),
                (0.92, 0.8),
                (0.92, 0.62),
                (0.75, 0.47),
            ],
        ],
        '9' => &[&[
            (0.88, 0.52),
            (0.25, 0.52),
            (0.08, 0.38),
            (0.08, 0.2),
            (0.25, 0.05),
            (0.72, 0.05),
            (0.9, 0.2),
            (0.9, 0.72),
            (0.68, 0.95),
            (0.22, 0.92),
        ]],
        '.' => {
            return host.polyline(&[(x + w * 0.5, y + h * 0.9, stroke_w * 1.3)], rgb);
        }
        'p' => &[
            &[(0.15, 0.3), (0.15, 1.05)],
            &[
                (0.15, 0.42),
                (0.32, 0.3),
                (0.72, 0.3),
                (0.9, 0.45),
                (0.9, 0.72),
                (0.72, 0.88),
                (0.32, 0.88),
                (0.15, 0.75),
            ],
        ],
        't' => &[
            &[(0.45, 0.12), (0.45, 0.82), (0.62, 0.95), (0.85, 0.92)],
            &[(0.12, 0.34), (0.82, 0.34)],
        ],
        _ => return Ok(()),
    };

    for path in strokes {
        let pixels: Vec<InkPixel> = path
            .iter()
            .map(|&(nx, ny)| (x + nx * w, y + ny * h, stroke_w))
            .collect();
        host.polyline(&pixels, rgb)?;
    }
    Ok(())
}
