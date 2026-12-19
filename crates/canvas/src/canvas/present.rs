//! Presentation mode overlays, live tools, whiteboard, curtain, blank screen, and CAD blueprint
//! colors on the canvas:
//! - `presentTool`: `"laser" | "spotlight" | "magnifier" | "fadingInk"`
//! - `presentBlank`: `"black" | "white"`
//! - `presentCurtain`: `"top:<f>" | "bottom:<f>" | "left:<f>" | "right:<f>"`
//! - `presentWhiteboard`: `"white" | "grid" | "ruled" | "dotted" | "blackboard"`
//! - `presentCad`: `bool` (architectural blueprint color scheme)
//! - Commands: `"clearSlideInk"`, `"clearWhiteboard"`

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ecclesia_core::darkmode::{PageColors, Pictures};
use ecclesia_ink::pens::Blend;
use ecclesia_mupdf::PagePoint;

use super::{PageCanvas, segment_quads};
use crate::Rect;
use crate::page::host::{Host, InkPixel};
use crate::page::placement::Placement;
use crate::tiles::{self, TileKey};

/// How long laser trail samples stay visible before pruning.
const LASER_TRAIL_TTL: Duration = Duration::from_millis(600);
/// Laser dot core radius (at 96 dpi).
const LASER_CORE_RADIUS: f32 = 5.5;
/// Laser outer glow halo radius (at 96 dpi).
const LASER_HALO_RADIUS: f32 = 14.0;
/// Laser primary red colour.
const LASER_COLOR: u32 = 0xff1e1e;
/// Spotlight circular cutout radius (at 96 dpi).
const SPOTLIGHT_RADIUS: f32 = 115.0;
/// Spotlight surround dimming opacity.
const SPOTLIGHT_DIM_ALPHA: f32 = 0.68;
/// Spotlight warm white-amber border ring colour.
const SPOTLIGHT_RING_COLOR: u32 = 0xfde68a;
/// Magnifier lens radius (at 96 dpi).
const MAGNIFIER_RADIUS: f32 = 95.0;
/// Magnifier zoom multiplier.
const MAGNIFIER_ZOOM: f32 = 2.2;
/// Magnifier crisp white outer border colour.
const MAGNIFIER_RING_OUTER: u32 = 0xffffff;
/// Magnifier accent inner ring colour.
const MAGNIFIER_RING_ACCENT: u32 = 0x3b82f6;
/// How long fading slide ink stays at full opacity after release.
const FADING_INK_HOLD_SECS: f32 = 3.0;
/// How long fading slide ink fades out after the hold window (total 4.5s).
const FADING_INK_FADE_SECS: f32 = 1.5;
/// Total lifetime of a finished fading slide ink stroke.
const FADING_INK_TOTAL_SECS: f32 = FADING_INK_HOLD_SECS + FADING_INK_FADE_SECS;
/// Vibrant fading slide ink colour.
const FADING_INK_COLOR: u32 = 0xff2d55;
/// Curtain opaque dark slate colour.
const CURTAIN_COLOR: u32 = 0x111827;
/// Curtain reveal edge accent handle colour.
const CURTAIN_HANDLE_COLOR: u32 = 0x38bdf8;
/// Whiteboard background colours.
const WHITEBOARD_LIGHT_BG: u32 = 0xffffff;
const WHITEBOARD_BLACKBOARD_BG: u32 = 0x163a2a;
const WHITEBOARD_GRID_LINE: u32 = 0xe2e8f0;
const WHITEBOARD_RULED_LINE: u32 = 0xdbeafe;
const WHITEBOARD_MARGIN_LINE: u32 = 0xfecaca;
const WHITEBOARD_DOT_COLOR: u32 = 0xcbd5e1;
/// Whiteboard freehand stroke colours.
const WHITEBOARD_DARK_INK: u32 = 0x1e293b;
const WHITEBOARD_CHALK_INK: u32 = 0xf8fafc;

/// Architectural CAD blueprint page colour scheme (`#0b1f3a` navy background, `#e6f4ff` cyan-white lines).
pub(super) const CAD_PAGE_COLORS: PageColors = PageColors {
    ink: [0xe6, 0xf4, 0xff],
    paper: [0x0b, 0x1f, 0x3a],
    link: Some([0x7d, 0xd3, 0xfc]),
    pictures: Pictures::Recolor,
};

/// Active live presentation pointer / ink tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PresentTool {
    Laser,
    Spotlight,
    Magnifier,
    FadingInk,
}

impl PresentTool {
    pub(super) fn parse(name: &str) -> Option<Self> {
        match name {
            "laser" => Some(Self::Laser),
            "spotlight" => Some(Self::Spotlight),
            "magnifier" => Some(Self::Magnifier),
            "fadingInk" => Some(Self::FadingInk),
            _ => None,
        }
    }
}

/// Blank-screen cover colour during a presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PresentBlank {
    Black,
    White,
}

impl PresentBlank {
    pub(super) fn parse(name: &str) -> Option<Self> {
        match name {
            "black" => Some(Self::Black),
            "white" => Some(Self::White),
            _ => None,
        }
    }

    fn rgb(self) -> u32 {
        match self {
            Self::Black => 0x000000,
            Self::White => 0xffffff,
        }
    }
}

/// Which side of the viewport the reveal curtain opens from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CurtainSide {
    Top,
    Bottom,
    Left,
    Right,
}

/// Presentation reveal curtain state (`revealed` in `0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PresentCurtain {
    pub(super) side: CurtainSide,
    pub(super) revealed: f32,
}

impl PresentCurtain {
    /// Parses `"top:<f>" | "bottom:<f>" | "left:<f>" | "right:<f>"`.
    pub(super) fn parse(spec: &str) -> Option<Self> {
        let (side_str, frac_str) = spec.split_once(':')?;
        let side = match side_str {
            "top" => CurtainSide::Top,
            "bottom" => CurtainSide::Bottom,
            "left" => CurtainSide::Left,
            "right" => CurtainSide::Right,
            _ => return None,
        };
        let revealed = frac_str
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?
            .clamp(0.0, 1.0);
        Some(Self { side, revealed })
    }
}

/// Presentation whiteboard surface style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WhiteboardKind {
    White,
    Grid,
    Ruled,
    Dotted,
    Blackboard,
}

impl WhiteboardKind {
    pub(super) fn parse(name: &str) -> Option<Self> {
        match name {
            "white" => Some(Self::White),
            "grid" => Some(Self::Grid),
            "ruled" => Some(Self::Ruled),
            "dotted" => Some(Self::Dotted),
            "blackboard" => Some(Self::Blackboard),
            _ => None,
        }
    }

    fn stroke_color(self) -> u32 {
        match self {
            Self::Blackboard => WHITEBOARD_CHALK_INK,
            Self::White | Self::Grid | Self::Ruled | Self::Dotted => WHITEBOARD_DARK_INK,
        }
    }
}

/// A fading presentation ink stroke drawn in viewport pixels.
#[derive(Debug, Clone)]
pub(super) struct SlideStroke {
    points: Vec<(f32, f32)>,
    created: Instant,
    active: bool,
    color: u32,
    width: f32,
}

impl SlideStroke {
    fn alpha(&self, now: Instant) -> f32 {
        if self.active {
            return 1.0;
        }
        let elapsed = now.saturating_duration_since(self.created).as_secs_f32();
        if elapsed <= FADING_INK_HOLD_SECS {
            1.0
        } else {
            (1.0 - (elapsed - FADING_INK_HOLD_SECS) / FADING_INK_FADE_SECS).clamp(0.0, 1.0)
        }
    }

    fn expired(&self, now: Instant) -> bool {
        !self.active
            && now.saturating_duration_since(self.created).as_secs_f32() >= FADING_INK_TOTAL_SECS
    }
}

/// A persistent freehand stroke drawn on the presentation whiteboard, in viewport pixels.
#[derive(Debug, Clone)]
struct WhiteboardStroke {
    points: Vec<(f32, f32)>,
    color: u32,
    width: f32,
}

/// All presentation-mode canvas state.
#[derive(Debug, Default)]
pub(super) struct PresentState {
    pub(super) tool: Option<PresentTool>,
    pub(super) blank: Option<PresentBlank>,
    pub(super) curtain: Option<PresentCurtain>,
    pub(super) whiteboard: Option<WhiteboardKind>,
    pub(super) cad: bool,
    /// Live pointer position in viewport pixels (tracked even without mouse button pressed).
    pub(super) hover_pos: Option<(f32, f32)>,
    /// Last known pointer position, used as fallback center when spotlight/magnifier turns on.
    last_hover_pos: Option<(f32, f32)>,
    /// Laser pointer fading trail samples `(x, y, timestamp)`.
    laser_trail: VecDeque<(f32, f32, Instant)>,
    /// Fading slide ink strokes.
    slide_ink: Vec<SlideStroke>,
    /// Whether a fading slide ink drag is in progress.
    active_slide_stroke: bool,
    /// Persistent whiteboard strokes.
    whiteboard_strokes: Vec<WhiteboardStroke>,
    /// Whether a whiteboard drag is in progress.
    active_whiteboard_stroke: bool,
}

impl PresentState {
    /// Whether the active presentation mode should show a crosshair cursor.
    pub(super) fn uses_crosshair(&self) -> bool {
        self.tool == Some(PresentTool::FadingInk) || self.whiteboard.is_some()
    }

    /// Whether a hover-following visual tool is active and needs repaint on every hover move.
    fn tracks_hover(&self) -> bool {
        matches!(
            self.tool,
            Some(PresentTool::Laser | PresentTool::Spotlight | PresentTool::Magnifier)
        )
    }

    /// Whether time-based presentation animations (laser trail decay or fading ink) require another frame.
    pub(super) fn is_animating(&self) -> bool {
        !self.laser_trail.is_empty() || self.slide_ink.iter().any(|s| !s.active)
    }
}

impl<H: Host> PageCanvas<H> {
    /// Sets the active presentation tool (`"laser" | "spotlight" | "magnifier" | "fadingInk"` or none).
    pub(crate) fn set_present_tool(&mut self, kind: Option<&str>) {
        let next = kind.and_then(PresentTool::parse);
        if self.present.tool != next {
            self.present.tool = next;
            if next != Some(PresentTool::Laser) {
                self.present.laser_trail.clear();
            }
            if next != Some(PresentTool::FadingInk) && self.present.active_slide_stroke {
                self.finish_slide_stroke();
            }
            self.invalidate();
        }
    }

    /// Sets the presentation blank-screen overlay (`"black" | "white"` or none).
    pub(crate) fn set_present_blank(&mut self, kind: Option<&str>) {
        let next = kind.and_then(PresentBlank::parse);
        if self.present.blank != next {
            self.present.blank = next;
            self.invalidate();
        }
    }

    /// Sets the presentation reveal curtain (`"top:<f>" | "bottom:<f>" | "left:<f>" | "right:<f>"` or none).
    pub(crate) fn set_present_curtain(&mut self, spec: Option<&str>) {
        let next = spec.and_then(PresentCurtain::parse);
        if self.present.curtain != next {
            self.present.curtain = next;
            self.invalidate();
        }
    }

    /// Sets the presentation whiteboard surface (`"white" | "grid" | "ruled" | "dotted" | "blackboard"` or none).
    pub(crate) fn set_present_whiteboard(&mut self, kind: Option<&str>) {
        let next = kind.and_then(WhiteboardKind::parse);
        if self.present.whiteboard != next {
            self.present.whiteboard = next;
            if next.is_none() {
                self.present.active_whiteboard_stroke = false;
            }
            self.invalidate();
        }
    }

    /// Enables or disables architectural CAD blueprint rendering (`presentCad` prop).
    pub(crate) fn set_present_cad(&mut self, on: bool) {
        if self.present.cad != on {
            let before = self.effective_page_colors();
            self.present.cad = on;
            if self.effective_page_colors() != before {
                self.tiles.clear();
            }
            self.invalidate();
        }
    }

    /// Clears all fading slide ink strokes immediately (`clearSlideInk` command).
    pub(crate) fn clear_slide_ink(&mut self) {
        self.present.active_slide_stroke = false;
        if !self.present.slide_ink.is_empty() {
            self.present.slide_ink.clear();
            self.invalidate();
        }
    }

    /// Clears all persistent whiteboard strokes immediately (`clearWhiteboard` command).
    pub(crate) fn clear_whiteboard(&mut self) {
        self.present.active_whiteboard_stroke = false;
        if !self.present.whiteboard_strokes.is_empty() {
            self.present.whiteboard_strokes.clear();
            self.invalidate();
        }
    }

    /// Effective page colours taking `presentCad` into account.
    pub(super) fn effective_page_colors(&self) -> Option<PageColors> {
        if self.present.cad {
            Some(CAD_PAGE_COLORS)
        } else {
            self.page_colors
        }
    }

    /// Whether presentation animations (laser trail / fading ink) need another repaint frame.
    pub(super) fn present_animating(&self) -> bool {
        self.present.is_animating()
    }

    /// Tracks live pointer hover position and updates active laser/fadingInk/whiteboard interactions.
    /// Returns `true` when an active presentation drag consumed the move.
    pub(super) fn present_mouse_moved(&mut self, at: Option<(i32, i32)>) -> bool {
        let pos = at.map(|(x, y)| (x as f32, y as f32));
        self.present.hover_pos = pos;
        if let Some(p) = pos {
            self.present.last_hover_pos = Some(p);
        }

        if self.present.tool == Some(PresentTool::Laser) {
            let now = Instant::now();
            self.prune_laser(now);
            if let Some((x, y)) = pos {
                self.present.laser_trail.push_back((x, y, now));
            }
            self.invalidate();
        } else if self.present.tracks_hover() {
            self.invalidate();
        }

        if self.present.active_slide_stroke {
            if let Some(p) = pos
                && let Some(stroke) = self.present.slide_ink.last_mut()
                && stroke.active
            {
                let should_push = stroke
                    .points
                    .last()
                    .is_none_or(|&(lx, ly)| (lx - p.0).hypot(ly - p.1) >= 1.5);
                if should_push {
                    stroke.points.push(p);
                    self.invalidate();
                }
            }
            return true;
        }

        if self.present.active_whiteboard_stroke {
            if let Some(p) = pos
                && let Some(stroke) = self.present.whiteboard_strokes.last_mut()
            {
                let should_push = stroke
                    .points
                    .last()
                    .is_none_or(|&(lx, ly)| (lx - p.0).hypot(ly - p.1) >= 1.5);
                if should_push {
                    stroke.points.push(p);
                    self.invalidate();
                }
            }
            return true;
        }

        false
    }

    /// Handles left-button down for fading slide ink and whiteboard freehand drawing.
    pub(super) fn present_down(&mut self, x: i32, y: i32) -> bool {
        if self.present.blank.is_some() {
            return false;
        }
        let pt = (x as f32, y as f32);
        self.present.hover_pos = Some(pt);
        self.present.last_hover_pos = Some(pt);

        if self.present.tool == Some(PresentTool::FadingInk) {
            let scale = self.dpi_scale().max(1.0);
            self.present.slide_ink.push(SlideStroke {
                points: vec![pt],
                created: Instant::now(),
                active: true,
                color: FADING_INK_COLOR,
                width: 4.0 * scale,
            });
            self.present.active_slide_stroke = true;
            self.invalidate();
            return true;
        }

        if let Some(kind) = self.present.whiteboard {
            let scale = self.dpi_scale().max(1.0);
            self.present.whiteboard_strokes.push(WhiteboardStroke {
                points: vec![pt],
                color: kind.stroke_color(),
                width: 3.0 * scale,
            });
            self.present.active_whiteboard_stroke = true;
            self.invalidate();
            return true;
        }

        false
    }

    /// Handles left-button up for fading slide ink and whiteboard drawing.
    pub(super) fn present_up(&mut self, x: i32, y: i32) -> bool {
        let pt = (x as f32, y as f32);
        if self.present.active_slide_stroke {
            if let Some(stroke) = self.present.slide_ink.last_mut()
                && stroke.active
                && stroke
                    .points
                    .last()
                    .is_none_or(|&(lx, ly)| (lx - pt.0).hypot(ly - pt.1) >= 1.0)
            {
                stroke.points.push(pt);
            }
            self.finish_slide_stroke();
            self.invalidate();
            return true;
        }
        if self.present.active_whiteboard_stroke {
            if let Some(stroke) = self.present.whiteboard_strokes.last_mut()
                && stroke
                    .points
                    .last()
                    .is_none_or(|&(lx, ly)| (lx - pt.0).hypot(ly - pt.1) >= 1.0)
            {
                stroke.points.push(pt);
            }
            self.present.active_whiteboard_stroke = false;
            self.invalidate();
            return true;
        }
        false
    }

    /// Cancels in-progress presentation strokes when mouse capture is lost.
    pub(super) fn present_cancel(&mut self) {
        if self.present.active_slide_stroke {
            self.finish_slide_stroke();
            self.invalidate();
        }
        if self.present.active_whiteboard_stroke {
            self.present.active_whiteboard_stroke = false;
            self.invalidate();
        }
    }

    fn finish_slide_stroke(&mut self) {
        self.present.active_slide_stroke = false;
        let now = Instant::now();
        for stroke in &mut self.present.slide_ink {
            if stroke.active {
                stroke.active = false;
                stroke.created = now;
            }
        }
    }

    fn prune_laser(&mut self, now: Instant) {
        while let Some(&(_, _, ts)) = self.present.laser_trail.front() {
            if now.saturating_duration_since(ts) > LASER_TRAIL_TTL {
                self.present.laser_trail.pop_front();
            } else {
                break;
            }
        }
    }

    /// Paints all active presentation layers (whiteboard, curtain, fading ink, live pointer tools,
    /// and blank screen) on top of the pages and annotations.
    pub(super) fn draw_present_overlay(&mut self, needed: &[TileKey]) -> Result<(), H::Error> {
        let now = Instant::now();
        self.prune_laser(now);
        self.present.slide_ink.retain(|s| !s.expired(now));

        let screen = self.screen();
        let scale = self.dpi_scale().max(1.0);

        // 1. Blank screen covers 100% of the canvas cleanly; skip everything beneath when active.
        if let Some(blank) = self.present.blank {
            self.host.fill(&screen, blank.rgb())?;
            return Ok(());
        }

        // 2. Whiteboard background + grid/ruled/dots + persistent freehand strokes.
        if let Some(kind) = self.present.whiteboard {
            self.draw_whiteboard(&screen, scale, kind)?;
        }

        // 3. Reveal curtain over unrevealed portion of viewport.
        if let Some(curtain) = self.present.curtain {
            self.draw_curtain(&screen, scale, curtain)?;
        }

        // 4. Fading slide ink strokes (continues fading smoothly even if tool switched).
        if !self.present.slide_ink.is_empty() {
            let strokes: Vec<(Vec<InkPixel>, u32, f32)> = self
                .present
                .slide_ink
                .iter()
                .filter_map(|stroke| {
                    let alpha = stroke.alpha(now);
                    if alpha <= 0.01 || stroke.points.is_empty() {
                        return None;
                    }
                    let pts = stroke
                        .points
                        .iter()
                        .map(|&(x, y)| (x, y, stroke.width))
                        .collect();
                    Some((pts, stroke.color, alpha))
                })
                .collect();
            for (pts, rgb, alpha) in &strokes {
                self.host.smooth_polyline_alpha(pts, *rgb, *alpha)?;
            }
        }

        // 5. Active live pointer tool (spotlight, magnifier, laser).
        match self.present.tool {
            Some(PresentTool::Spotlight) => self.draw_spotlight(&screen, scale)?,
            Some(PresentTool::Magnifier) => self.draw_magnifier(needed, scale)?,
            Some(PresentTool::Laser) => self.draw_laser(now, scale)?,
            Some(PresentTool::FadingInk) | None => {}
        }

        Ok(())
    }

    fn draw_whiteboard(
        &mut self,
        screen: &Rect,
        scale: f32,
        kind: WhiteboardKind,
    ) -> Result<(), H::Error> {
        let bg = match kind {
            WhiteboardKind::Blackboard => WHITEBOARD_BLACKBOARD_BG,
            WhiteboardKind::White
            | WhiteboardKind::Grid
            | WhiteboardKind::Ruled
            | WhiteboardKind::Dotted => WHITEBOARD_LIGHT_BG,
        };
        self.host.fill(screen, bg)?;
        let line_w = (1.0 * scale).max(1.0);
        match kind {
            WhiteboardKind::White | WhiteboardKind::Blackboard => {}
            WhiteboardKind::Grid => {
                let step = (28.0 * scale).max(8.0);
                let mut x = step;
                while x < screen.x1 {
                    self.host
                        .fill(&Rect::new(x, 0.0, line_w, screen.y1), WHITEBOARD_GRID_LINE)?;
                    x += step;
                }
                let mut y = step;
                while y < screen.y1 {
                    self.host
                        .fill(&Rect::new(0.0, y, screen.x1, line_w), WHITEBOARD_GRID_LINE)?;
                    y += step;
                }
            }
            WhiteboardKind::Ruled => {
                let step = (32.0 * scale).max(10.0);
                let mut y = step;
                while y < screen.y1 {
                    self.host
                        .fill(&Rect::new(0.0, y, screen.x1, line_w), WHITEBOARD_RULED_LINE)?;
                    y += step;
                }
                let margin_x = (72.0 * scale).min(screen.x1 * 0.25);
                if margin_x > 4.0 {
                    self.host.fill(
                        &Rect::new(margin_x, 0.0, line_w, screen.y1),
                        WHITEBOARD_MARGIN_LINE,
                    )?;
                }
            }
            WhiteboardKind::Dotted => {
                let step = (24.0 * scale).max(8.0);
                let dot = (2.0 * scale).max(1.5);
                let mut y = step;
                while y < screen.y1 {
                    let mut x = step;
                    while x < screen.x1 {
                        self.host
                            .fill(&Rect::new(x, y, dot, dot), WHITEBOARD_DOT_COLOR)?;
                        x += step;
                    }
                    y += step;
                }
            }
        }
        let strokes: Vec<(Vec<InkPixel>, u32)> = self
            .present
            .whiteboard_strokes
            .iter()
            .filter(|s| !s.points.is_empty())
            .map(|s| {
                let pts = s.points.iter().map(|&(x, y)| (x, y, s.width)).collect();
                (pts, s.color)
            })
            .collect();
        for (pts, rgb) in &strokes {
            self.host.smooth_polyline_alpha(pts, *rgb, 1.0)?;
        }
        Ok(())
    }

    fn draw_curtain(
        &mut self,
        screen: &Rect,
        scale: f32,
        curtain: PresentCurtain,
    ) -> Result<(), H::Error> {
        let w = screen.width();
        let h = screen.height();
        let f = curtain.revealed.clamp(0.0, 1.0);
        let handle = (3.0 * scale).max(2.0);
        let (cover, edge) = match curtain.side {
            CurtainSide::Top => {
                let split = (h * f).clamp(0.0, h);
                (
                    Rect::new(0.0, split, w, (h - split).max(0.0)),
                    Rect::new(
                        0.0,
                        (split - handle * 0.5).clamp(0.0, (h - handle).max(0.0)),
                        w,
                        handle,
                    ),
                )
            }
            CurtainSide::Bottom => {
                let split = (h * (1.0 - f)).clamp(0.0, h);
                (
                    Rect::new(0.0, 0.0, w, split),
                    Rect::new(
                        0.0,
                        (split - handle * 0.5).clamp(0.0, (h - handle).max(0.0)),
                        w,
                        handle,
                    ),
                )
            }
            CurtainSide::Left => {
                let split = (w * f).clamp(0.0, w);
                (
                    Rect::new(split, 0.0, (w - split).max(0.0), h),
                    Rect::new(
                        (split - handle * 0.5).clamp(0.0, (w - handle).max(0.0)),
                        0.0,
                        handle,
                        h,
                    ),
                )
            }
            CurtainSide::Right => {
                let split = (w * (1.0 - f)).clamp(0.0, w);
                (
                    Rect::new(0.0, 0.0, split, h),
                    Rect::new(
                        (split - handle * 0.5).clamp(0.0, (w - handle).max(0.0)),
                        0.0,
                        handle,
                        h,
                    ),
                )
            }
        };
        if cover.width() > 0.0 && cover.height() > 0.0 {
            self.host.fill(&cover, CURTAIN_COLOR)?;
        }
        if f < 1.0 {
            self.host.fill(&edge, CURTAIN_HANDLE_COLOR)?;
        }
        Ok(())
    }

    fn draw_spotlight(&mut self, screen: &Rect, scale: f32) -> Result<(), H::Error> {
        let (cx, cy) = self
            .present
            .hover_pos
            .or(self.present.last_hover_pos)
            .unwrap_or((screen.width() * 0.5, screen.height() * 0.5));
        let r = SPOTLIGHT_RADIUS * scale;
        let hole = Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r);
        self.host
            .dim_outside(screen, &hole, r, 0x000000, SPOTLIGHT_DIM_ALPHA)?;
        self.host
            .stroke_rounded_rect(&hole, r, 2.0 * scale, SPOTLIGHT_RING_COLOR)?;
        Ok(())
    }

    fn draw_magnifier(&mut self, needed: &[TileKey], scale: f32) -> Result<(), H::Error> {
        let screen = self.screen();
        let (cx, cy) = self
            .present
            .hover_pos
            .or(self.present.last_hover_pos)
            .unwrap_or((screen.width() * 0.5, screen.height() * 0.5));
        let r = MAGNIFIER_RADIUS * scale;
        let lens = Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r);

        // Subtle drop shadow behind the circular lens.
        self.host.polyline_alpha(
            &[(cx + 2.0 * scale, cy + 4.0 * scale, (r + 3.0 * scale) * 2.0)],
            0x000000,
            0.28,
        )?;

        let mag_rect = |rect: &Rect| Rect {
            x0: cx + (rect.x0 - cx) * MAGNIFIER_ZOOM,
            y0: cy + (rect.y0 - cy) * MAGNIFIER_ZOOM,
            x1: cx + (rect.x1 - cx) * MAGNIFIER_ZOOM,
            y1: cy + (rect.y1 - cy) * MAGNIFIER_ZOOM,
        };

        let clipped = self.host.push_circle_clip(cx, cy, r)?;
        if clipped {
            let paper = self.paper();
            let wash = self.wash();
            let visible = self.viewport.visible();
            let page_scale = self.viewport.scale();
            let draw_result: Result<(), H::Error> = (|| {
                self.host.fill(&lens, self.background)?;
                for (index, page) in self.layout.pages_in(&visible) {
                    let on_screen = self.viewport.to_screen(&page);
                    let mag_page = mag_rect(&on_screen);
                    if mag_page.intersect(&lens).is_none() {
                        continue;
                    }
                    self.host.fill(&mag_page, paper)?;
                    let page_tiles = needed.iter().filter(|k| k.page == index);
                    let complete = page_tiles.clone().all(|k| self.tiles.ready(k).is_some());
                    if !complete {
                        for key in self
                            .tiles
                            .others_of_page(index, tiles::bucket(self.viewport.scale()))
                        {
                            let Some(dest) = key.on_screen(&self.layout, &self.viewport) else {
                                continue;
                            };
                            let mag_dest = mag_rect(&dest);
                            if mag_dest.intersect(&lens).is_none() {
                                continue;
                            }
                            if let Some(image) = self.tiles.ready(&key) {
                                self.host.image(image, &mag_dest);
                            }
                        }
                    }
                    for key in page_tiles {
                        let Some(dest) = key.on_screen(&self.layout, &self.viewport) else {
                            continue;
                        };
                        let mag_dest = mag_rect(&dest);
                        if mag_dest.intersect(&lens).is_none() {
                            continue;
                        }
                        if let Some(image) = self.tiles.ready(key) {
                            self.host.image(image, &mag_dest);
                        }
                    }
                }
                // Magnify live and finished ink strokes inside the lens too.
                let strokes = self
                    .ink
                    .iter()
                    .map(|ink| (ink.page, &ink.stroke, ink.with))
                    .chain(
                        self.pen
                            .as_ref()
                            .map(|pen| (pen.page, &pen.stroke, pen.with)),
                    );
                for (page, stroke, with) in strokes {
                    let Some(placement) =
                        Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page)
                    else {
                        continue;
                    };
                    let points: Vec<InkPixel> = stroke
                        .points()
                        .iter()
                        .map(|p| {
                            let (lx, ly) = placement.to_layout(PagePoint { x: p.x, y: p.y });
                            let (sx, sy) = self.viewport.to_screen_point(lx, ly);
                            (
                                cx + (sx - cx) * MAGNIFIER_ZOOM,
                                cy + (sy - cy) * MAGNIFIER_ZOOM,
                                p.width * page_scale * MAGNIFIER_ZOOM,
                            )
                        })
                        .collect();
                    match with.blend {
                        Blend::Normal if with.effect.is_effect() => {
                            self.host.smooth_polyline_effect(
                                &points,
                                with.color,
                                with.opacity,
                                with.effect,
                            )?;
                        }
                        Blend::Normal => {
                            self.host
                                .smooth_polyline_alpha(&points, with.color, with.opacity)?;
                        }
                        Blend::Multiply => {
                            self.host
                                .highlight(&segment_quads(&points), with.color, wash)?;
                        }
                    }
                }
                Ok(())
            })();
            self.host.pop_clip();
            draw_result?;
        }

        // Crisp 2.5px white outer border ring + subtle accent inner ring.
        self.host
            .stroke_rounded_rect(&lens, r, 2.5 * scale, MAGNIFIER_RING_OUTER)?;
        let inner_r = (r - 2.0 * scale).max(1.0);
        let inner = Rect::new(cx - inner_r, cy - inner_r, 2.0 * inner_r, 2.0 * inner_r);
        self.host
            .stroke_rounded_rect(&inner, inner_r, 1.2 * scale, MAGNIFIER_RING_ACCENT)?;
        Ok(())
    }

    fn draw_laser(&mut self, now: Instant, scale: f32) -> Result<(), H::Error> {
        let ttl_ms = LASER_TRAIL_TTL.as_secs_f32() * 1000.0;
        let trail: Vec<(f32, f32, f32)> = self
            .present
            .laser_trail
            .iter()
            .filter_map(|&(x, y, ts)| {
                let age_ms = now.saturating_duration_since(ts).as_secs_f32() * 1000.0;
                let life = (1.0 - age_ms / ttl_ms).clamp(0.0, 1.0);
                (life > 0.01).then_some((x, y, life))
            })
            .collect();

        // Fading red trail tapering in width and alpha.
        for pair in trail.windows(2) {
            let (x0, y0, l0) = pair[0];
            let (x1, y1, l1) = pair[1];
            let life = (l0 + l1) * 0.5;
            let w0 = (1.2 + 5.8 * l0) * scale;
            let w1 = (1.2 + 5.8 * l1) * scale;
            let alpha = life * life * 0.65;
            self.host
                .polyline_alpha(&[(x0, y0, w0), (x1, y1, w1)], LASER_COLOR, alpha)?;
        }

        // Live laser pointer core + soft outer glow halo.
        if let Some((cx, cy)) = self.present.hover_pos {
            self.host.polyline_alpha(
                &[(cx, cy, LASER_HALO_RADIUS * 2.0 * scale)],
                LASER_COLOR,
                0.28,
            )?;
            self.host.polyline_alpha(
                &[(cx, cy, (LASER_CORE_RADIUS + 3.5) * 2.0 * scale)],
                LASER_COLOR,
                0.45,
            )?;
            self.host
                .polyline(&[(cx, cy, LASER_CORE_RADIUS * 2.0 * scale)], LASER_COLOR)?;
            self.host
                .polyline_alpha(&[(cx, cy, 4.0 * scale)], 0xffffff, 0.9)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_present_props() {
        assert_eq!(PresentTool::parse("laser"), Some(PresentTool::Laser));
        assert_eq!(
            PresentTool::parse("spotlight"),
            Some(PresentTool::Spotlight)
        );
        assert_eq!(
            PresentTool::parse("magnifier"),
            Some(PresentTool::Magnifier)
        );
        assert_eq!(
            PresentTool::parse("fadingInk"),
            Some(PresentTool::FadingInk)
        );
        assert_eq!(PresentTool::parse("unknown"), None);

        assert_eq!(PresentBlank::parse("black"), Some(PresentBlank::Black));
        assert_eq!(PresentBlank::parse("white"), Some(PresentBlank::White));
        assert_eq!(PresentBlank::parse("blue"), None);

        assert_eq!(
            PresentCurtain::parse("top:0.35"),
            Some(PresentCurtain {
                side: CurtainSide::Top,
                revealed: 0.35
            })
        );
        assert_eq!(
            PresentCurtain::parse("right:1.5"),
            Some(PresentCurtain {
                side: CurtainSide::Right,
                revealed: 1.0
            })
        );
        assert_eq!(
            PresentCurtain::parse("left:-0.2"),
            Some(PresentCurtain {
                side: CurtainSide::Left,
                revealed: 0.0
            })
        );
        assert_eq!(PresentCurtain::parse("invalid"), None);
        assert_eq!(PresentCurtain::parse("top:NaN"), None);

        assert_eq!(WhiteboardKind::parse("white"), Some(WhiteboardKind::White));
        assert_eq!(WhiteboardKind::parse("grid"), Some(WhiteboardKind::Grid));
        assert_eq!(WhiteboardKind::parse("ruled"), Some(WhiteboardKind::Ruled));
        assert_eq!(
            WhiteboardKind::parse("dotted"),
            Some(WhiteboardKind::Dotted)
        );
        assert_eq!(
            WhiteboardKind::parse("blackboard"),
            Some(WhiteboardKind::Blackboard)
        );
        assert_eq!(WhiteboardKind::parse("chalk"), None);
    }
}
