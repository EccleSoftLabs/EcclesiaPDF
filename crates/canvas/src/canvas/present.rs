//! Presentation mode overlays, live tools, whiteboard, curtain, blank screen, and CAD blueprint
//! colors on the canvas:
//! - `presentTool`: `"laser" | "spotlight" | "magnifier" | "fadingInk"`
//! - `laserConfig`: `{ mode, color, widthPx, disappearAfterSecs }`
//! - `presentBlank`: `"black" | "white"`
//! - `presentCurtain`: `"top:<f>" | "bottom:<f>" | "left:<f>" | "right:<f>"`
//! - `presentWhiteboard`: `"white" | "grid" | "ruled" | "dotted" | "blackboard"`
//! - `presentCad`: `bool` (architectural blueprint color scheme)
//! - Commands: `"clearSlideInk"`, `"clearWhiteboard"`

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use ecclesia_core::darkmode::{PageColors, Pictures};
use ecclesia_core::transform::Rotation;
use ecclesia_ink::pens::Blend;
use ecclesia_mupdf::PagePoint;

use super::{PageCanvas, Waker, segment_quads, union_opt_rects};
use crate::Rect;
use crate::page::host::{Host, InkPixel, LaserCursorStyle, LaserStrokeStyle};
use crate::page::laser::{
    LASER_STROKE_ALPHA, LASER_TRAIL_MAX_POINTS, LaserConfig, LaserMode, hollow_rim_px,
    laser_cursor_bounds, laser_cursor_radii, laser_stroke_bounds,
};
use crate::page::placement::Placement;
use crate::tiles::{self, TileKey};

/// Minimum distance in device pixels between consecutive recorded laser polyline points.
const LASER_MIN_POINT_STEP_PX: f32 = 1.0;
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

/// Shared state for the zero-idle-spin laser stroke disappearance timer.
struct LaserTimerInner {
    deadline: Option<Instant>,
    shutdown: bool,
    running: bool,
}

/// Lightweight on-demand wake timer that sleeps in the OS until the earliest finished laser
/// stroke expires, then invokes the canvas [`Waker`] without spinning idle frames.
pub(super) struct LaserExpiryTimer {
    shared: Arc<(Mutex<LaserTimerInner>, Condvar)>,
}

impl Default for LaserExpiryTimer {
    fn default() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(LaserTimerInner {
                    deadline: None,
                    shutdown: false,
                    running: false,
                }),
                Condvar::new(),
            )),
        }
    }
}

impl fmt::Debug for LaserExpiryTimer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaserExpiryTimer").finish_non_exhaustive()
    }
}

impl LaserExpiryTimer {
    /// Schedules a single wakeup at or after `deadline`, reusing an existing sleeper if running.
    fn arm(&self, deadline: Instant, waker: &Arc<Waker>) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().expect("laser timer lock poisoned");
        guard.deadline = Some(deadline);
        if guard.running {
            cvar.notify_one();
            return;
        }
        guard.running = true;
        drop(guard);

        let shared = Arc::clone(&self.shared);
        let wake = Arc::clone(waker);
        if std::thread::Builder::new()
            .name("laser-expiry-timer".into())
            .spawn(move || {
                let (lock, cvar) = &*shared;
                let mut guard = lock.lock().expect("laser timer lock poisoned");
                loop {
                    if guard.shutdown {
                        guard.running = false;
                        return;
                    }
                    let Some(target) = guard.deadline else {
                        guard.running = false;
                        return;
                    };
                    let now = Instant::now();
                    if now >= target {
                        guard.deadline = None;
                        drop(guard);
                        wake.wake();
                        guard = lock.lock().expect("laser timer lock poisoned");
                        if guard.shutdown || guard.deadline.is_none() {
                            guard.running = false;
                            return;
                        }
                        continue;
                    }
                    let wait = target.saturating_duration_since(now);
                    let (next_guard, _) = cvar
                        .wait_timeout(guard, wait)
                        .expect("laser timer lock poisoned");
                    guard = next_guard;
                }
            })
            .is_err()
        {
            let mut guard = lock.lock().expect("laser timer lock poisoned");
            guard.running = false;
            drop(guard);
            waker.wake();
        }
    }

    /// Clears any pending disappearance wakeup so the timer thread exits immediately.
    fn clear(&self) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().expect("laser timer lock poisoned");
        guard.deadline = None;
        cvar.notify_one();
    }
}

impl Drop for LaserExpiryTimer {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().expect("laser timer lock poisoned");
        guard.shutdown = true;
        guard.deadline = None;
        cvar.notify_one();
    }
}

/// Snapshot of viewport transform used to detect zoom, scroll, resize, rotation, or page-layout
/// changes that invalidate screen-space laser strokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LaserViewSignature {
    visible_x0_bits: u32,
    visible_y0_bits: u32,
    scale_bits: u32,
    width_bits: u32,
    height_bits: u32,
    rotation: Rotation,
    page_count: usize,
}

/// One screen-space optical laser stroke recorded during press-and-drag.
#[derive(Debug, Clone)]
pub(super) struct CanvasLaserStroke {
    /// Mode captured when this stroke began so switching modes lets existing strokes expire naturally.
    pub(super) mode: LaserMode,
    /// Laser RGB color (`0xRRGGBB`) captured for this stroke.
    pub(super) color_rgb: u32,
    /// Logical stroke diameter at 96 DPI captured for this stroke.
    pub(super) width_px: f32,
    /// Recorded screen-space coordinates `(x, y)` in canvas device pixels.
    pub(super) points: Vec<(f32, f32)>,
    /// Pointer release timestamp (`None` while held down; countdown begins strictly on lift).
    pub(super) finished_at: Option<Instant>,
}

impl CanvasLaserStroke {
    fn is_expired(&self, now: Instant, lifetime: std::time::Duration) -> bool {
        self.finished_at
            .is_some_and(|finished| now.saturating_duration_since(finished) >= lifetime)
    }

    fn expiry_at(&self, lifetime: std::time::Duration) -> Option<Instant> {
        self.finished_at.map(|finished| finished + lifetime)
    }
}

/// All presentation-mode canvas state.
#[derive(Debug, Default)]
pub(super) struct PresentState {
    pub(super) tool: Option<PresentTool>,
    pub(super) blank: Option<PresentBlank>,
    pub(super) curtain: Option<PresentCurtain>,
    pub(super) whiteboard: Option<WhiteboardKind>,
    pub(super) cad: bool,
    /// Configured optical laser pointer style, color, diameter, and post-lift disappearance delay.
    pub(super) laser_config: LaserConfig,
    /// Live pointer position in viewport pixels (tracked even without mouse button pressed).
    pub(super) hover_pos: Option<(f32, f32)>,
    /// Last known pointer position, used as fallback center when spotlight/magnifier turns on.
    last_hover_pos: Option<(f32, f32)>,
    /// Active and post-lift waiting optical laser strokes.
    pub(super) laser_strokes: VecDeque<CanvasLaserStroke>,
    /// Whether the pointer is currently held down recording a laser stroke.
    pub(super) laser_drawing: bool,
    /// Viewport snapshot when the stored laser strokes were recorded.
    laser_view_sig: Option<LaserViewSignature>,
    /// Zero-idle-spin timer that wakes the canvas right when the earliest finished stroke expires.
    laser_timer: LaserExpiryTimer,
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

    /// Whether a hover-following visual overlay (other than the dirty-rect laser cursor) needs
    /// a full canvas repaint on hover move.
    fn tracks_full_hover(&self) -> bool {
        matches!(
            self.tool,
            Some(PresentTool::Spotlight | PresentTool::Magnifier)
        )
    }

    /// Whether continuous frame-by-frame presentation animations (fading slide ink) require another
    /// frame immediately. Finished laser strokes wake on demand via [`LaserExpiryTimer`] instead
    /// of spinning idle frames.
    pub(super) fn is_animating(&self) -> bool {
        self.slide_ink.iter().any(|s| !s.active)
    }
}

impl<H: Host> PageCanvas<H> {
    /// Sets the active presentation tool (`"laser" | "spotlight" | "magnifier" | "fadingInk"` or none).
    pub(crate) fn set_present_tool(&mut self, kind: Option<&str>) {
        let next = kind.and_then(PresentTool::parse);
        if self.present.tool != next {
            let old_laser_rect = self.laser_cursor_rect_if_visible();
            if self.present.tool == Some(PresentTool::Laser)
                && next != Some(PresentTool::Laser)
                && self.present.laser_drawing
            {
                self.finish_laser_stroke_at(Instant::now());
            }
            self.present.tool = next;
            if next != Some(PresentTool::FadingInk) && self.present.active_slide_stroke {
                self.finish_slide_stroke();
            }
            if next == Some(PresentTool::Laser) {
                self.over_text = false;
                self.clear_link_hover();
                let new_laser_rect = self.laser_cursor_rect_if_visible();
                if let Some(dirty) = union_opt_rects(old_laser_rect, new_laser_rect) {
                    self.host.invalidate_rect(dirty);
                } else {
                    self.invalidate();
                }
            } else if let Some(dirty) = old_laser_rect {
                self.host.invalidate_rect(dirty);
            } else {
                self.invalidate();
            }
        }
    }

    /// Updates the optical laser pointer configuration (`laserConfig` prop).
    ///
    /// Changing the laser color clears active and waiting strokes cleanly; switching laser mode
    /// allows existing strokes to finish expiring naturally; shortening the disappearance delay
    /// immediately prunes newly expired strokes and reschedules the wake timer.
    pub fn set_laser_config(&mut self, config: LaserConfig) {
        let config = LaserConfig::new(
            config.mode,
            config.color_rgb,
            config.width_px,
            config.disappear_after_secs,
        );
        if self.present.laser_config == config {
            return;
        }
        let color_changed = self.present.laser_config.color_rgb != config.color_rgb;
        let disappear_changed =
            (self.present.laser_config.disappear_after_secs - config.disappear_after_secs).abs()
                > f32::EPSILON;
        let old_rect = self.laser_cursor_rect_if_visible();
        self.present.laser_config = config;

        let mut full_repaint = false;
        if color_changed && (!self.present.laser_strokes.is_empty() || self.present.laser_drawing) {
            self.present.laser_strokes.clear();
            self.present.laser_drawing = false;
            self.present.laser_view_sig = None;
            self.present.laser_timer.clear();
            full_repaint = true;
        } else if disappear_changed {
            if self.prune_expired_laser_strokes(Instant::now()) {
                full_repaint = true;
            } else {
                self.sync_laser_timer();
            }
        }

        if full_repaint {
            self.invalidate();
        } else {
            let new_rect = self.laser_cursor_rect_if_visible();
            if let Some(dirty) = union_opt_rects(old_rect, new_rect) {
                self.host.invalidate_rect(dirty);
            }
        }
    }

    /// Whether the optical laser pointer is currently armed and should hide the OS cursor over the
    /// document canvas (suppressed on blank screens and during middle-click panning).
    #[must_use]
    pub(super) fn is_laser_cursor_armed(&self) -> bool {
        self.present.tool == Some(PresentTool::Laser)
            && self.present.blank.is_none()
            && !self.reading.is_panning()
    }

    /// Whether the GPU optical laser cursor should render at the live pointer position.
    #[must_use]
    pub(super) fn should_show_laser_cursor(&self) -> bool {
        self.is_laser_cursor_armed()
            && self
                .present
                .hover_pos
                .is_some_and(|(x, y)| !self.pointer_over_canvas_chrome(x, y))
    }

    /// Whether a laser press-and-drag stroke is currently active (used by platform hosts to drain
    /// coalesced high-frequency stylus motion samples).
    #[must_use]
    pub fn is_laser_drawing(&self) -> bool {
        self.present.laser_drawing
    }

    /// Conservative device-pixel dirty rectangle for the optical laser cursor when visible.
    fn laser_cursor_rect_if_visible(&self) -> Option<Rect> {
        self.should_show_laser_cursor()
            .then_some(())
            .and(self.present.hover_pos)
            .map(|pos| laser_cursor_bounds(pos, self.present.laser_config, self.dpi_scale()))
    }

    /// Captures the current viewport signature to detect scroll, zoom, resize, rotation, or page
    /// changes that invalidate screen-space laser strokes.
    fn current_laser_view_sig(&self) -> LaserViewSignature {
        let visible = self.viewport.visible();
        LaserViewSignature {
            visible_x0_bits: visible.x0.to_bits(),
            visible_y0_bits: visible.y0.to_bits(),
            scale_bits: self.viewport.scale().to_bits(),
            width_bits: self.viewport.width().to_bits(),
            height_bits: self.viewport.height().to_bits(),
            rotation: self.view.rotation,
            page_count: self.layout.len(),
        }
    }

    /// Clears all screen-space laser strokes cleanly (on zoom, scroll, resize, page, or document
    /// change) and disarms the disappearance timer.
    pub(super) fn clear_laser_strokes(&mut self) {
        if !self.present.laser_strokes.is_empty() || self.present.laser_drawing {
            self.present.laser_strokes.clear();
            self.present.laser_drawing = false;
            self.present.laser_view_sig = None;
            self.present.laser_timer.clear();
            self.invalidate();
        }
    }

    /// Cancels an active in-progress laser stroke cleanly (e.g. when pressing `Escape`), returning
    /// `true` if a stroke was cancelled.
    pub(super) fn cancel_active_laser_stroke(&mut self) -> bool {
        if !self.present.laser_drawing {
            return false;
        }
        self.present.laser_drawing = false;
        self.present
            .laser_strokes
            .retain(|stroke| stroke.finished_at.is_some());
        if self.present.laser_strokes.is_empty() {
            self.present.laser_view_sig = None;
        }
        self.sync_laser_timer();
        self.invalidate();
        true
    }

    /// Prunes every finished laser stroke whose post-lift disappearance delay has elapsed by `now`
    /// and re-arms or clears [`LaserExpiryTimer`] accordingly. Returns `true` if any stroke was
    /// removed.
    pub(super) fn prune_expired_laser_strokes(&mut self, now: Instant) -> bool {
        if self.present.laser_strokes.is_empty() {
            self.present.laser_timer.clear();
            return false;
        }
        let lifetime = self.present.laser_config.disappear_duration();
        let before = self.present.laser_strokes.len();
        self.present
            .laser_strokes
            .retain(|stroke| !stroke.is_expired(now, lifetime));
        let removed = self.present.laser_strokes.len() != before;
        if self.present.laser_strokes.is_empty() {
            self.present.laser_view_sig = None;
        }
        self.sync_laser_timer();
        removed
    }

    /// Schedules [`LaserExpiryTimer`] for the earliest finished stroke expiry, or clears it when
    /// no finished strokes are waiting.
    fn sync_laser_timer(&self) {
        let lifetime = self.present.laser_config.disappear_duration();
        let earliest = self
            .present
            .laser_strokes
            .iter()
            .filter_map(|stroke| stroke.expiry_at(lifetime))
            .min();
        match earliest {
            Some(deadline) => self.present.laser_timer.arm(deadline, &self.waker),
            None => self.present.laser_timer.clear(),
        }
    }

    /// Marks the currently held laser stroke as finished at `now`, starting its disappearance
    /// countdown strictly on lift.
    fn finish_laser_stroke_at(&mut self, now: Instant) {
        self.present.laser_drawing = false;
        for stroke in &mut self.present.laser_strokes {
            if stroke.finished_at.is_none() {
                stroke.finished_at = Some(now);
            }
        }
        self.sync_laser_timer();
    }

    /// Enforces [`LASER_TRAIL_MAX_POINTS`] across all stored strokes by evicting oldest points
    /// first.
    fn enforce_laser_point_cap(&mut self) {
        let mut total: usize = self
            .present
            .laser_strokes
            .iter()
            .map(|s| s.points.len())
            .sum();
        while total > LASER_TRAIL_MAX_POINTS {
            if self.present.laser_strokes.len() > 1 {
                if let Some(evicted) = self.present.laser_strokes.pop_front() {
                    total = total.saturating_sub(evicted.points.len());
                } else {
                    break;
                }
            } else if let Some(only) = self.present.laser_strokes.front_mut() {
                let excess = total.saturating_sub(LASER_TRAIL_MAX_POINTS);
                let drop_count = excess.min(only.points.len().saturating_sub(1));
                if drop_count == 0 {
                    break;
                }
                only.points.drain(..drop_count);
                total = total.saturating_sub(drop_count);
            } else {
                break;
            }
        }
    }

    /// Sets the presentation blank-screen overlay (`"black" | "white"` or none).
    pub(crate) fn set_present_blank(&mut self, kind: Option<&str>) {
        let next = kind.and_then(PresentBlank::parse);
        if self.present.blank != next {
            if next.is_some() && self.present.laser_drawing {
                self.finish_laser_stroke_at(Instant::now());
            }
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

    /// Whether presentation animations (fading slide ink) need another repaint frame immediately.
    pub(super) fn present_animating(&self) -> bool {
        self.present.is_animating()
    }

    /// Tracks live pointer hover position and updates active laser/fadingInk/whiteboard interactions.
    /// Returns `true` when an active presentation drag consumed the move.
    pub(super) fn present_mouse_moved(
        &mut self,
        at: Option<(i32, i32)>,
        exact: Option<(f32, f32)>,
    ) -> bool {
        let pos = exact
            .or_else(|| at.map(|(x, y)| (x as f32, y as f32)))
            .filter(|(x, y)| x.is_finite() && y.is_finite());

        if self.present.tool == Some(PresentTool::Laser) {
            let old_cursor_rect = self.laser_cursor_rect_if_visible();
            self.present.hover_pos = pos;
            if let Some(p) = pos {
                self.present.last_hover_pos = Some(p);
            }
            let new_cursor_rect = self.laser_cursor_rect_if_visible();

            if self.present.laser_drawing {
                let mut stroke_dirty = None;
                if let Some(p) = pos {
                    let scale = self.dpi_scale();
                    if let Some(stroke) = self.present.laser_strokes.back_mut()
                        && stroke.finished_at.is_none()
                    {
                        match stroke.mode {
                            LaserMode::Dot => {
                                let prev_bounds =
                                    laser_stroke_bounds(&stroke.points, stroke.width_px, scale);
                                stroke.points.clear();
                                stroke.points.push(p);
                                let next_bounds =
                                    laser_stroke_bounds(&stroke.points, stroke.width_px, scale);
                                stroke_dirty = union_opt_rects(prev_bounds, next_bounds);
                            }
                            LaserMode::Solid | LaserMode::Hollow => {
                                let should_push = stroke.points.last().is_none_or(|&(lx, ly)| {
                                    (lx - p.0).hypot(ly - p.1) >= LASER_MIN_POINT_STEP_PX
                                });
                                if should_push {
                                    let prev_pt = stroke.points.last().copied();
                                    let prev_bounds = (stroke.mode == LaserMode::Hollow)
                                        .then(|| {
                                            laser_stroke_bounds(
                                                &stroke.points,
                                                stroke.width_px,
                                                scale,
                                            )
                                        })
                                        .flatten();
                                    stroke.points.push(p);
                                    stroke_dirty = if stroke.mode == LaserMode::Hollow {
                                        let full_bounds = laser_stroke_bounds(
                                            &stroke.points,
                                            stroke.width_px,
                                            scale,
                                        );
                                        union_opt_rects(prev_bounds, full_bounds)
                                    } else {
                                        match prev_pt {
                                            Some(prev) => laser_stroke_bounds(
                                                &[prev, p],
                                                stroke.width_px,
                                                scale,
                                            ),
                                            None => {
                                                laser_stroke_bounds(&[p], stroke.width_px, scale)
                                            }
                                        }
                                    };
                                }
                            }
                        }
                    }
                    self.enforce_laser_point_cap();
                }
                let cursor_dirty = union_opt_rects(old_cursor_rect, new_cursor_rect);
                if let Some(dirty) = union_opt_rects(cursor_dirty, stroke_dirty) {
                    self.host.invalidate_rect(dirty);
                }
                return true;
            }

            if let Some(dirty) = union_opt_rects(old_cursor_rect, new_cursor_rect) {
                self.host.invalidate_rect(dirty);
            }
            return false;
        }

        self.present.hover_pos = pos;
        if let Some(p) = pos {
            self.present.last_hover_pos = Some(p);
        }

        if self.present.tracks_full_hover() {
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

    /// Handles left-button or stylus press for optical laser pointer, fading slide ink, and
    /// whiteboard freehand drawing.
    pub(super) fn present_down_f32(&mut self, fx: f32, fy: f32) -> bool {
        if self.present.blank.is_some() || !fx.is_finite() || !fy.is_finite() {
            return false;
        }
        let pt = (fx, fy);

        if self.present.tool == Some(PresentTool::Laser) {
            let (ix, iy) = (fx.round() as i32, fy.round() as i32);
            if self.over_minimap(ix, iy) || self.over_hscroll(ix, iy) {
                return false;
            }
            let old_cursor = self.laser_cursor_rect_if_visible();
            self.present.hover_pos = Some(pt);
            self.present.last_hover_pos = Some(pt);
            let cfg = self.present.laser_config;
            self.present.laser_view_sig = Some(self.current_laser_view_sig());
            self.present.laser_strokes.push_back(CanvasLaserStroke {
                mode: cfg.mode,
                color_rgb: cfg.color_rgb,
                width_px: cfg.width_px,
                points: vec![pt],
                finished_at: None,
            });
            self.present.laser_drawing = true;
            self.enforce_laser_point_cap();
            let scale = self.dpi_scale();
            let stroke_rect = laser_stroke_bounds(&[pt], cfg.width_px, scale);
            let new_cursor = self.laser_cursor_rect_if_visible();
            if let Some(dirty) =
                union_opt_rects(union_opt_rects(old_cursor, new_cursor), stroke_rect)
            {
                self.host.invalidate_rect(dirty);
            } else {
                self.invalidate();
            }
            return true;
        }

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

    /// Handles left-button or stylus release for optical laser pointer, fading slide ink, and
    /// whiteboard drawing.
    pub(super) fn present_up_f32(&mut self, fx: f32, fy: f32) -> bool {
        let pt = (fx, fy);
        if self.present.laser_drawing {
            let mut dirty = self.laser_cursor_rect_if_visible();
            if fx.is_finite() && fy.is_finite() {
                let scale = self.dpi_scale();
                self.present.hover_pos = Some(pt);
                self.present.last_hover_pos = Some(pt);
                if let Some(stroke) = self.present.laser_strokes.back_mut()
                    && stroke.finished_at.is_none()
                {
                    let prev_bounds = laser_stroke_bounds(&stroke.points, stroke.width_px, scale);
                    match stroke.mode {
                        LaserMode::Dot => {
                            stroke.points.clear();
                            stroke.points.push(pt);
                        }
                        LaserMode::Solid | LaserMode::Hollow => {
                            if stroke
                                .points
                                .last()
                                .is_none_or(|&(lx, ly)| (lx - pt.0).hypot(ly - pt.1) >= 0.5)
                            {
                                stroke.points.push(pt);
                            }
                        }
                    }
                    let next_bounds = laser_stroke_bounds(&stroke.points, stroke.width_px, scale);
                    dirty = union_opt_rects(dirty, union_opt_rects(prev_bounds, next_bounds));
                }
                self.enforce_laser_point_cap();
            }
            self.finish_laser_stroke_at(Instant::now());
            dirty = union_opt_rects(dirty, self.laser_cursor_rect_if_visible());
            if let Some(rect) = dirty {
                self.host.invalidate_rect(rect);
            } else {
                self.invalidate();
            }
            return true;
        }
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

    /// Finishes in-progress presentation strokes cleanly when mouse capture is lost.
    pub(super) fn present_cancel(&mut self) {
        if self.present.laser_drawing {
            self.finish_laser_stroke_at(Instant::now());
            self.invalidate();
        }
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

    /// Paints all active presentation layers (whiteboard, curtain, fading ink, live pointer tools,
    /// optical laser strokes/cursor, and blank screen) on top of the pages and annotations.
    pub(super) fn draw_present_overlay(&mut self, needed: &[TileKey]) -> Result<(), H::Error> {
        let now = Instant::now();
        if !self.present.laser_strokes.is_empty()
            && self.present.laser_view_sig != Some(self.current_laser_view_sig())
        {
            self.present.laser_strokes.clear();
            self.present.laser_drawing = false;
            self.present.laser_view_sig = None;
            self.present.laser_timer.clear();
        }
        let _ = self.prune_expired_laser_strokes(now);
        self.present.slide_ink.retain(|s| !s.expired(now));

        let screen = self.screen();
        let dpi = self.dpi_scale();
        let scale = dpi.max(1.0);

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

        // 5. Waiting and active optical laser strokes (continue expiring naturally after mode/tool switch).
        if !self.present.laser_strokes.is_empty() {
            self.draw_laser_strokes(dpi)?;
        }

        // 6. Active live pointer tool (spotlight, magnifier, optical laser cursor).
        match self.present.tool {
            Some(PresentTool::Spotlight) => self.draw_spotlight(&screen, scale)?,
            Some(PresentTool::Magnifier) => self.draw_magnifier(needed, scale)?,
            Some(PresentTool::Laser) => self.draw_laser_cursor(dpi)?,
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

    fn draw_laser_strokes(&mut self, dpi: f32) -> Result<(), H::Error> {
        let scale = dpi.clamp(0.5, 4.0);
        for stroke in &self.present.laser_strokes {
            if stroke.points.is_empty() {
                continue;
            }
            let diameter_px = stroke.width_px * scale;
            let style = LaserStrokeStyle {
                mode: stroke.mode,
                rgb: stroke.color_rgb,
                alpha: LASER_STROKE_ALPHA,
                diameter_px,
                hollow_rim_px: hollow_rim_px(diameter_px, scale),
            };
            self.host.draw_laser_stroke(&stroke.points, style)?;
        }
        Ok(())
    }

    fn draw_laser_cursor(&mut self, dpi: f32) -> Result<(), H::Error> {
        if !self.should_show_laser_cursor() {
            return Ok(());
        }
        let Some(center) = self.present.hover_pos else {
            return Ok(());
        };
        let cfg = self.present.laser_config;
        let (core_radius_px, glow_radius_px) = laser_cursor_radii(cfg.width_px, dpi);
        self.host.draw_laser_cursor(LaserCursorStyle {
            center,
            mode: cfg.mode,
            rgb: cfg.color_rgb,
            core_radius_px,
            glow_radius_px,
        })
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
