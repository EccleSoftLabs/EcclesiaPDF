//! Citation and equation hover on the canvas (plan R.25): hold the pointer on a link inside the document, or on a
//! citation in plain text such as `[12]` or `(Smith, 2020)`, and a popover shows the entry, equation or figure it
//! points at, drawn from the page itself. The model is `ecclesia-features`' `read::refhover`.
//!
//! One thread per canvas does the waiting and the work: it holds each request for the hover delay, dropping it for a
//! newer one, then finds the target (walking the document's text when there is no link), picks the region and
//! renders it on the render pool. The canvas only asks, and draws what comes back.
//!
//! Key popover behaviors:
//! - Configurable maximum initial width as a percentage of page width (`40%..=90%`, default `90%`),
//!   centered horizontally on the document page.
//! - Vivid red `0.7 pt` anti-aliased rounded bounding box (`#FF3030`) with rounded corners.
//! - Interactive edge & corner drag resizing (which can expand past `90%` up to the viewport
//!   margins) with live flicker-free re-rendering.
//! - Mouse-wheel scrolling (with continuous page rollover) and `Ctrl+wheel` zooming inside the popover.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use ecclesia_core::darkmode::PageColors;
use ecclesia_core::document::{Document, SharedMupdf};
use ecclesia_core::render::{Priority, Recolor};
use ecclesia_core::shared::pool;
use ecclesia_core::transform::{Rotation, Transform};
use ecclesia_features::read::refhover::resolve::{
    self, Lookups, Pages, Place, Room, Shown, Size as PixelSize,
};
use ecclesia_features::read::refhover::{PageText, RectF};
use ecclesia_mupdf::{DeviceRect, DisplayList, Link, PagePoint, PageRect, Pixmap};
use ecclesia_text::{Granularity, PageText as SelectPageText, Selection, TextPos};

use super::{Cursor, PageCanvas, SELECTION, Waker};
use crate::Rect;
use crate::page::clicks::ClickLimits;
use crate::page::host::{Host, PopoverWheel, Quad as ScreenQuad, Wash};

/// How long the pointer rests before a popover shows.
pub(crate) const DEFAULT_DELAY: Duration = Duration::from_millis(300);
/// Default maximum popover width as a percentage of the page width.
pub(crate) const DEFAULT_MAX_WIDTH_PCT: f32 = resolve::DEFAULT_MAX_WIDTH_PCT;
/// How long a popover stays after the pointer leaves, so it can cross the gap onto the popover.
const LINGER: Duration = Duration::from_millis(250);
/// Pages of text the hover thread keeps between requests.
const TEXT_CACHE: usize = 256;
/// Vivid red bounding-box color (`RGB(255, 48, 48)`).
const POPOVER_BORDER: u32 = 0xFF_3030;
/// Bounding-box stroke thickness in typographical points (`1 pt = 1/72 in`).
const POPOVER_BORDER_PT: f32 = 0.7;
/// The popover's outer corner radius, in layout pixels at 96 dpi.
const RADIUS: f32 = 6.0;
/// Minimum padding between the red border and rendered slices, in layout pixels at 96 dpi.
const SLICE_PAD: f32 = 2.0;
/// The popover's shadow offset, in layout pixels at 96 dpi.
const SHADOW: f32 = 3.0;
/// Grab band thickness inside the popover's edges/corners, in layout pixels at 96 dpi.
const RESIZE_GRIP_IN: f32 = 8.0;
/// Extra grab band tolerance outside the popover border, in layout pixels at 96 dpi.
const RESIZE_GRIP_OUT: f32 = 2.0;
/// Minimum popover width while resizing, in layout pixels at 96 dpi.
const MIN_POPOVER_WIDTH: f32 = 160.0;
/// Minimum popover height while resizing, in layout pixels at 96 dpi.
const MIN_POPOVER_HEIGHT: f32 = 100.0;
/// Margin kept from the viewport edges when clamping popup size, in layout pixels at 96 dpi.
const VIEWPORT_MARGIN: f32 = 8.0;
/// Minimum interval between live re-render requests while actively dragging a resize edge.
const RESIZE_RENDER_THROTTLE: Duration = Duration::from_millis(45);
/// Minimum pointer drag distance in layout pixels (96 dpi) before an interior press becomes a
/// text-selection drag rather than a plain click-to-jump.
const SELECT_DRAG_THRESHOLD: f32 = 4.0;

/// Physical-pixel geometry of the popover's rounded `0.7 pt` red bounding box and inner surface.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PopoverFrame {
    /// Exact `0.7 pt` border thickness in physical pixels (`0.7 * 96.0 * dpi_scale / 72.0`).
    border_px: f32,
    /// Outer corner radius in physical pixels (`6.0 * dpi_scale`).
    outer_radius: f32,
    /// Inner paper corner radius in physical pixels (`(outer_radius - border_px).max(0.0)`).
    inner_radius: f32,
    /// Inset from the outer frame to rendered PDF slices so corners never bleed over the border.
    content_inset: f32,
}

impl PopoverFrame {
    /// Computes popover frame geometry at `dpi_scale` (1.0 at 96 dpi).
    fn at_scale(dpi_scale: f32) -> Self {
        let scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            dpi_scale
        } else {
            1.0
        };
        let border_px = POPOVER_BORDER_PT * (96.0 * scale) / 72.0;
        let outer_radius = RADIUS * scale;
        let inner_radius = (outer_radius - border_px).max(0.0);
        let content_inset = (border_px + SLICE_PAD * scale).max(resolve::size::BORDER * scale);
        Self {
            border_px,
            outer_radius,
            inner_radius,
            content_inset,
        }
    }
}

/// Which edge or corner of the popover the pointer is grabbing or hovering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    /// Left edge (`ew-resize`).
    Left,
    /// Right edge (`ew-resize`).
    Right,
    /// Top edge (`ns-resize`).
    Top,
    /// Bottom edge (`ns-resize`).
    Bottom,
    /// Top-left corner (`nwse-resize`).
    TopLeft,
    /// Top-right corner (`nesw-resize`).
    TopRight,
    /// Bottom-left corner (`nesw-resize`).
    BottomLeft,
    /// Bottom-right corner (`nwse-resize`).
    BottomRight,
}

impl ResizeEdge {
    /// The pointer cursor shape for this resize edge or corner.
    const fn cursor(self) -> Cursor {
        match self {
            Self::Left | Self::Right => Cursor::ResizeEw,
            Self::Top | Self::Bottom => Cursor::ResizeNs,
            Self::TopLeft | Self::BottomRight => Cursor::ResizeNwse,
            Self::TopRight | Self::BottomLeft => Cursor::ResizeNesw,
        }
    }
}

/// Result of hit-testing a client-pixel point against an open popover frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PopoverHit {
    /// Pointer is outside the popover and its outer resize grab band.
    #[default]
    Outside,
    /// Pointer is strictly inside the popover content area (clicking navigates to the target).
    Interior,
    /// Pointer is over one of the 8 edge/corner resize bands.
    Edge(ResizeEdge),
}

/// Outcome of a left mouse press tested against the popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PopoverPress {
    /// Press landed outside the popover; continue normal canvas handling.
    Ignored,
    /// Press grabbed a resize edge or corner; host should capture the mouse.
    StartedResize,
    /// Press landed inside the popover to start a text-selection drag or click-to-jump;
    /// host should capture the mouse until release.
    StartedSelect,
}

/// Active mouse drag resizing the popover frame.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ResizeDrag {
    edge: ResizeEdge,
    start_point: (f32, f32),
    start_frame: Rect,
    start_region: PageRect,
    last_render: Option<Instant>,
}

/// Pending interior click or active text-selection drag inside an open popover.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PopoverSelectDrag {
    start_point: (f32, f32),
    anchor: Option<TextPos>,
    granularity: Granularity,
    moved: bool,
    had_selection: bool,
}

/// Pure geometry of a single rendered slice inside a popover, independent of GPU textures.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SliceMetrics {
    width: f32,
    height: f32,
    page: usize,
    region: PageRect,
}

/// Screen-pixel destination rectangle and exact PDF mapping for one visible popover slice.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SliceLayout {
    dest: Rect,
    page: usize,
    region: PageRect,
}

impl SliceLayout {
    /// Maps a client-pixel point `(sx, sy)` inside `self.dest` to PDF page points.
    fn screen_to_page(&self, sx: f32, sy: f32) -> PagePoint {
        let u = (sx - self.dest.x0) / self.dest.width();
        let v = (sy - self.dest.y0) / self.dest.height();
        PagePoint {
            x: self.region.x0 + u * self.region.width(),
            y: self.region.y0 + v * self.region.height(),
        }
    }

    /// Maps a PDF page-point `p` to client pixels relative to `self.dest`.
    fn page_to_screen(&self, p: PagePoint) -> (f32, f32) {
        let u = (p.x - self.region.x0) / self.region.width();
        let v = (p.y - self.region.y0) / self.region.height();
        (
            self.dest.x0 + u * self.dest.width(),
            self.dest.y0 + v * self.dest.height(),
        )
    }
}

/// Saved open-popover geometry preserved across an in-place document reload so the preview
/// re-renders without flickering closed.
pub(super) struct ReloadedPopover {
    frame: Rect,
    target: (usize, PagePoint),
    page: usize,
    region: PageRect,
    continuation: Option<PageRect>,
    base_zoom: f32,
    user_zoom: f32,
    page_screen_rect: Option<Rect>,
    user_resized: bool,
    pinned: bool,
}

/// Whether a rendered result places a fresh popover or swaps slices inside the open frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlacementMode {
    /// Place a freshly opened popover relative to the pointer.
    Auto,
    /// Keep the open popover's frame intact (resize, wheel scroll, or wheel zoom).
    KeepFrame,
}

/// What the pointer rests on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    /// A link to `target`, at `rect` on page `page`.
    Link {
        page: usize,
        rect: PageRect,
        target: ecclesia_mupdf::Target,
    },
    /// Text at `point` on page `page`, which may be a citation.
    Text { page: usize, point: PagePoint },
}

/// What the hover thread is asked to perform.
#[derive(Debug, Clone, Copy)]
enum AskKind {
    /// Resolve and render a hovered link or plain-text citation after `delay`.
    Resolve(Source),
    /// Re-render an already-open popover's region immediately (resize, wheel scroll, zoom, or edit).
    Rerender {
        page: usize,
        region: PageRect,
        continuation: Option<PageRect>,
        base_zoom: f32,
        user_zoom: f32,
    },
    /// The pointer left: dismiss the popover after [`LINGER`].
    Dismiss,
}

/// What the canvas last asked about, to ask again only when it changes: the link, or the character under the
/// pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Asked {
    Link(usize, PageRect),
    Char(usize, usize),
    /// The popover itself.
    Popover,
    Nothing,
}

/// A request to the hover thread.
struct Ask {
    generation: u64,
    kind: AskKind,
    delay: Duration,
    document: Arc<Document>,
    mupdf: SharedMupdf,
    bounds: Arc<Vec<PageRect>>,
    page_zoom: f32,
    room: Room,
    colors: Option<PageColors>,
    /// The pointer, in view pixels.
    at: (f32, f32),
}

/// The hover thread's answer to the newest [`Ask`].
struct Answer {
    generation: u64,
    /// `None`: nothing to show.
    shown: Option<Rendered>,
}

/// One rendered pixmap slice and the exact PDF page/region/revision it came from.
struct RenderedSlice {
    pixmap: Pixmap,
    page: usize,
    region: PageRect,
    revision: u64,
}

/// A popover's slices, rendered, and where it goes.
struct Rendered {
    slices: Vec<RenderedSlice>,
    /// The pointer it was asked for, in view pixels.
    at: (f32, f32),
    /// The target, for an interior click on the popover to go to.
    target: (usize, PagePoint),
    /// Currently rendered destination page (0-based).
    page: usize,
    /// Currently rendered primary region, in page points.
    region: PageRect,
    /// Optional second column/continuation slice on the destination page, in page points.
    continuation: Option<PageRect>,
    /// Base zoom (device pixels per PDF point) chosen when opened.
    base_zoom: f32,
    /// User zoom multiplier (1.0 initially, adjusted via Ctrl+wheel).
    user_zoom: f32,
    /// Source document page (0-based) that triggered this popover, when freshly resolved.
    src_page: Option<usize>,
    /// Laid-out screen rectangle of the source document page when asked, in view pixels.
    page_screen_rect: Option<Rect>,
    /// Whether this result places a fresh popover or refreshes the open frame in place.
    placement: PlacementMode,
    /// Selection-ready page text for the rendered destination page(s).
    texts: Vec<(usize, Arc<SelectPageText>)>,
}

/// One uploaded slice displayed inside an open popover.
struct PopoverSlice<I> {
    image: I,
    width: f32,
    height: f32,
    page: usize,
    region: PageRect,
    revision: u64,
}

impl<I> PopoverSlice<I> {
    fn metrics(&self) -> SliceMetrics {
        SliceMetrics {
            width: self.width,
            height: self.height,
            page: self.page,
            region: self.region,
        }
    }
}

/// A popover on screen.
pub(super) struct Popover<I> {
    slices: Vec<PopoverSlice<I>>,
    /// Its frame, in view pixels.
    frame: Rect,
    target: (usize, PagePoint),
    /// The layout on screen when it showed: scrolling or zooming takes it down.
    visible: Rect,
    /// Currently displayed destination page (0-based).
    page: usize,
    /// Currently displayed primary PDF region, in page points.
    region: PageRect,
    /// Optional continuation slice on `page` (two-column wrap), preserved on in-place re-renders.
    continuation: Option<PageRect>,
    /// Base zoom (device pixels per PDF point) when opened.
    base_zoom: f32,
    /// User zoom multiplier adjusted by Ctrl+wheel inside the popover.
    user_zoom: f32,
    /// Laid-out screen rectangle of the source document page when opened, for centering and initial width capping.
    page_screen_rect: Option<Rect>,
    /// Whether the user has manually resized this popover with the mouse after it opened.
    user_resized: bool,
    /// Cached selection-ready text layouts for the destination page(s) shown in this popover.
    texts: HashMap<usize, Arc<SelectPageText>>,
    /// Active text selection inside the popover, in destination-page text coordinates.
    selection: Option<Selection>,
    /// Keeps the popover pinned open after interactive selection/highlighting until dismissed by
    /// clicking outside, pressing Escape, or scrolling/zooming the main document.
    pinned: bool,
}

/// The canvas's hover state.
pub(super) struct RefHover<I> {
    /// `None`: hover is off.
    delay: Option<Duration>,
    /// Maximum initial popover width as a percentage of page width (`40.0..=90.0`, default `90.0`).
    max_width_pct: f32,
    asks: Option<Sender<Ask>>,
    answers: Option<Receiver<Answer>>,
    asked: Asked,
    generation: u64,
    /// Answered but not shown yet: its slices upload on the canvas's thread.
    ready: Option<Rendered>,
    shown: Option<Popover<I>>,
    /// Active edge/corner resize drag, if any.
    resizing: Option<ResizeDrag>,
    /// Pending interior click or active text-selection drag inside the popover, if any.
    selecting: Option<PopoverSelectDrag>,
    /// Last hit-test result over the open popover, used by [`PageCanvas::cursor`].
    hovered_hit: PopoverHit,
    /// Whether the last hovered interior point was over selectable text.
    hovered_over_text: bool,
}

impl<I> Default for RefHover<I> {
    fn default() -> Self {
        Self {
            delay: Some(DEFAULT_DELAY),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            asks: None,
            answers: None,
            asked: Asked::Nothing,
            generation: 0,
            ready: None,
            shown: None,
            resizing: None,
            selecting: None,
            hovered_hit: PopoverHit::Outside,
            hovered_over_text: false,
        }
    }
}

impl<I> RefHover<I> {
    /// Forgets the popover and what was asked: the pages changed. The thread's caches go with the document.
    pub(super) fn forget(&mut self) {
        self.generation += 1;
        self.asked = Asked::Nothing;
        self.ready = None;
        self.shown = None;
        self.resizing = None;
        self.selecting = None;
        self.hovered_hit = PopoverHit::Outside;
        self.hovered_over_text = false;
    }
}

impl<H: Host> PageCanvas<H> {
    /// How long the pointer rests on a link or citation before its popover shows (R.25); `None` turns it off.
    pub fn set_hover_delay(&mut self, delay: Option<Duration>) {
        self.refhover.delay = delay;
        if delay.is_none() && self.refhover.shown.is_some() {
            self.dismiss_popover();
        }
    }

    /// Sets the maximum initial reference preview width as a percentage of the page width
    /// (`40.0..=90.0`, default `90.0`).
    pub fn set_hover_max_width_pct(&mut self, pct: f32) {
        let clamped = if pct.is_finite() {
            pct.clamp(resolve::MIN_MAX_WIDTH_PCT, resolve::MAX_MAX_WIDTH_PCT)
        } else {
            DEFAULT_MAX_WIDTH_PCT
        };
        let changed = (self.refhover.max_width_pct - clamped).abs() >= f32::EPSILON;
        self.refhover.max_width_pct = clamped;
        if !changed {
            return;
        }
        let Some((page_screen_rect, user_resized)) = self
            .refhover
            .shown
            .as_ref()
            .map(|p| (p.page_screen_rect, p.user_resized))
        else {
            return;
        };
        if user_resized {
            return;
        }
        let scale = self.dpi_scale();
        let (view_w, _) = self.viewport_size();
        let max_w = initial_max_popover_width(view_w, page_screen_rect, clamped, scale);
        let cap_w = pixel_width_cap(max_w);
        let border_geom = PopoverFrame::at_scale(scale);
        let rerender = if let Some(popover) = &mut self.refhover.shown
            && popover.frame.width() > cap_w
        {
            let left = centered_popover_left(view_w, page_screen_rect, cap_w, scale);
            popover.frame.x0 = left;
            popover.frame.x1 = left + cap_w;
            let zoom = popover.base_zoom * popover.user_zoom;
            let content = PixelSize::new(
                (popover.frame.width() - 2.0 * border_geom.content_inset).max(1.0),
                (popover.frame.height() - 2.0 * border_geom.content_inset).max(1.0),
            );
            self.bounds.get(popover.page).copied().map(|bounds| {
                let region = resolve::resized_region(popover.region, zoom, content, bounds);
                popover.region = region;
                popover.continuation = None;
                (popover.page, region, popover.base_zoom, popover.user_zoom)
            })
        } else {
            None
        };
        if let Some((page, region, base_zoom, user_zoom)) = rerender {
            self.request_popover_rerender(page, region, None, base_zoom, user_zoom);
            self.invalidate();
        }
    }

    /// Whether client pixel (`x`, `y`) is over the popover or its edge/corner resize grab band.
    pub(super) fn over_popover(&self, x: i32, y: i32) -> bool {
        if self.refhover.resizing.is_some() || self.refhover.selecting.is_some() {
            return true;
        }
        self.refhover.shown.as_ref().is_some_and(|p| {
            hit_test_popover(&p.frame, x as f32, y as f32, self.dpi_scale()) != PopoverHit::Outside
        })
    }

    /// Pointer cursor override while hovering, selecting text in, or resizing the open popover.
    pub(super) fn popover_cursor(&self) -> Option<Cursor> {
        if let Some(drag) = self.refhover.resizing {
            return Some(drag.edge.cursor());
        }
        if self.refhover.selecting.is_some() {
            return Some(Cursor::Text);
        }
        self.refhover.shown.as_ref()?;
        match self.refhover.hovered_hit {
            PopoverHit::Edge(edge) => Some(edge.cursor()),
            PopoverHit::Interior => Some(if self.refhover.hovered_over_text {
                Cursor::Text
            } else {
                Cursor::Hand
            }),
            PopoverHit::Outside => None,
        }
    }

    /// Pointer cursor override evaluated live at client pixel (`x`, `y`).
    pub(super) fn popover_cursor_at(&self, x: i32, y: i32) -> Option<Cursor> {
        if let Some(drag) = self.refhover.resizing {
            return Some(drag.edge.cursor());
        }
        if self.refhover.selecting.is_some() {
            return Some(Cursor::Text);
        }
        let popover = self.refhover.shown.as_ref()?;
        match hit_test_popover(&popover.frame, x as f32, y as f32, self.dpi_scale()) {
            PopoverHit::Edge(edge) => Some(edge.cursor()),
            PopoverHit::Interior => Some(if self.popover_is_over_text(x as f32, y as f32) {
                Cursor::Text
            } else {
                Cursor::Hand
            }),
            PopoverHit::Outside => None,
        }
    }

    /// Returns cached selection-ready text for destination `page` shown in the popover, falling
    /// back to the main canvas's nearby text cache when available.
    pub(super) fn popover_text(&self, page: usize) -> Option<&SelectPageText> {
        self.refhover
            .shown
            .as_ref()
            .and_then(|p| p.texts.get(&page).map(Arc::as_ref))
            .or_else(|| self.texts.get(page))
    }

    /// Computes screen-pixel slice layouts for `popover` at the current DPI scale.
    fn popover_slice_layouts(&self, popover: &Popover<H::Image>) -> Vec<SliceLayout> {
        let border_geom = PopoverFrame::at_scale(self.dpi_scale());
        let metrics: Vec<SliceMetrics> = popover.slices.iter().map(PopoverSlice::metrics).collect();
        layout_popover_slices(popover.frame, border_geom, &metrics)
    }

    /// Whether client pixel (`x`, `y`) lies over selectable text inside the open popover.
    fn popover_is_over_text(&self, x: f32, y: f32) -> bool {
        let Some(popover) = &self.refhover.shown else {
            return false;
        };
        let layouts = self.popover_slice_layouts(popover);
        let Some((page, point)) = screen_to_page_strict(&layouts, x, y) else {
            return false;
        };
        self.popover_text(page)
            .is_some_and(|text| text.is_over_text(point))
    }

    /// Maps client pixel (`x`, `y`) to a [`TextPos`] inside the open popover (strictly within
    /// a visible slice when `clamped` is `false`, or clamped to the nearest slice during drags).
    fn popover_text_pos(
        &self,
        x: f32,
        y: f32,
        granularity: Granularity,
        clamped: bool,
    ) -> Option<TextPos> {
        let popover = self.refhover.shown.as_ref()?;
        let layouts = self.popover_slice_layouts(popover);
        let (page, point) = if clamped {
            screen_to_page_clamped(&layouts, x, y)?
        } else {
            screen_to_page_strict(&layouts, x, y)?
        };
        let text = self.popover_text(page)?;
        let index = match granularity {
            Granularity::Char => text.caret(point)?,
            _ => text.nearest_char(point)?,
        };
        Some(TextPos { page, index })
    }

    /// Active finalized (non-collapsed) text selection inside the open popover, if any.
    pub(super) fn popover_selection(&self) -> Option<Selection> {
        if self.refhover.selecting.is_some() {
            return None;
        }
        let selection = self.refhover.shown.as_ref()?.selection?;
        (!selection.is_collapsed()).then_some(selection)
    }

    /// Whether the open popover currently has a non-collapsed text selection.
    pub(super) fn has_popover_selection(&self) -> bool {
        self.refhover
            .shown
            .as_ref()
            .and_then(|p| p.selection)
            .is_some_and(|s| !s.is_collapsed())
    }

    /// Whether the open popover is actively pinned (an active text selection or post-highlight
    /// pin prevents `LINGER` hover-leave dismissal).
    fn is_popover_pinned(&self) -> bool {
        self.refhover
            .shown
            .as_ref()
            .is_some_and(|p| p.pinned || p.selection.is_some_and(|s| !s.is_collapsed()))
    }

    /// Returns the active UTF-8 text selected inside the open popover, if any.
    pub(super) fn popover_selected_text(&self) -> Option<String> {
        let selection = self.refhover.shown.as_ref()?.selection?;
        if selection.is_collapsed() {
            return None;
        }
        let text = selection.text(|page| self.popover_text(page));
        (!text.is_empty()).then_some(text)
    }

    /// Screen-pixel quads of the active text selection inside the open popover, clipped strictly
    /// to each slice's content rectangle.
    pub(super) fn popover_selection_quads(&self) -> Vec<ScreenQuad> {
        let Some(popover) = &self.refhover.shown else {
            return Vec::new();
        };
        let Some(selection) = popover.selection.filter(|s| !s.is_collapsed()) else {
            return Vec::new();
        };
        let layouts = self.popover_slice_layouts(popover);
        let mut out = Vec::new();
        for layout in &layouts {
            let Some(text) = self.popover_text(layout.page) else {
                continue;
            };
            let Some(range) = selection.range_on(layout.page, text) else {
                continue;
            };
            for quad in text.highlight(range) {
                if let Some(clipped) = clip_quad_to_slice(layout, &quad) {
                    out.push(clipped);
                }
            }
        }
        out
    }

    /// Screen-pixel anchor `(center_x, top_y, bottom_y)` for the floating selection popup when the
    /// open popover has a finalized non-empty text selection.
    pub(super) fn popover_selection_screen_bounds(&self) -> Option<(f32, f32, f32)> {
        self.popover_selection()?;
        let quads = self.popover_selection_quads();
        let (Some(first), Some(last)) = (quads.first(), quads.last()) else {
            return None;
        };
        let center_x = first.iter().map(|p| p.0).sum::<f32>() / 4.0;
        let top_y = first.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        let bottom_y = last.iter().map(|p| p.1).fold(f32::MIN, f32::max);
        Some((center_x, top_y, bottom_y))
    }

    /// Destination `(page, top_left, selected_text)` when the open popover has an active text
    /// selection, so Bookmark actions target the referenced passage directly.
    pub(super) fn popover_reader_place(&self) -> Option<(usize, PagePoint, Option<String>)> {
        let selection = self.popover_selection()?;
        let (page, top) = selection.pages().find_map(|page| {
            let text = self.popover_text(page)?;
            let range = selection.range_on(page, text)?;
            Some((page, text.highlight(range).first()?.ul))
        })?;
        let text = selection.text(|page| self.popover_text(page));
        Some((page, top, (!text.is_empty()).then_some(text)))
    }

    /// Clears the popover's text selection after applying a markup/annotation and keeps the
    /// popover pinned so the live re-rendered highlight stays visible in place.
    pub(super) fn finish_popover_markup(&mut self) {
        self.refhover.selecting = None;
        if let Some(popover) = &mut self.refhover.shown {
            popover.selection = None;
            popover.pinned = true;
        }
        self.refhover.generation += 1;
        self.refhover.asked = Asked::Popover;
    }

    /// Dismisses any open popover and clears its selection and external popup cleanly.
    pub(super) fn dismiss_popover(&mut self) -> bool {
        let had = self.refhover.shown.is_some()
            || self.refhover.resizing.is_some()
            || self.refhover.selecting.is_some();
        if !had {
            return false;
        }
        let had_selection = self.has_popover_selection();
        self.refhover.forget();
        if had_selection {
            self.clear_external_popup();
            self.host.selection_changed();
        }
        self.invalidate();
        true
    }

    /// Re-renders the open popover in place using the document's latest display list and page
    /// colours while preserving its frame, zoom, scroll position, and pinned state.
    pub(super) fn rerender_open_popover(&mut self) {
        let Some((page, region, continuation, base_zoom, user_zoom)) = self
            .refhover
            .shown
            .as_ref()
            .map(|p| (p.page, p.region, p.continuation, p.base_zoom, p.user_zoom))
        else {
            return;
        };
        self.request_popover_rerender(page, region, continuation, base_zoom, user_zoom);
    }

    /// Re-renders an open popover in place when an annotation edit, undo, or redo modified any of
    /// the page(s) it currently displays.
    pub(super) fn refresh_popover_after_edit(&mut self, document: &Document) {
        let stale = self.refhover.shown.as_ref().is_some_and(|popover| {
            popover.slices.is_empty()
                || popover
                    .slices
                    .iter()
                    .any(|slice| slice.revision != document.revision(slice.page))
        });
        if stale {
            self.rerender_open_popover();
        }
    }

    /// Snapshots an open popover's geometry before `take_reloaded` resets per-page caches.
    pub(super) fn take_popover_for_reload(&mut self) -> Option<ReloadedPopover> {
        let popover = self.refhover.shown.as_ref()?;
        Some(ReloadedPopover {
            frame: popover.frame,
            target: popover.target,
            page: popover.page,
            region: popover.region,
            continuation: popover.continuation,
            base_zoom: popover.base_zoom,
            user_zoom: popover.user_zoom,
            page_screen_rect: popover.page_screen_rect,
            user_resized: popover.user_resized,
            pinned: popover.pinned,
        })
    }

    /// Restores a previously open popover after an in-place document reload and immediately
    /// schedules a live re-render against the updated document.
    pub(super) fn restore_popover_after_reload(&mut self, saved: Option<ReloadedPopover>) {
        let Some(saved) = saved else {
            return;
        };
        if saved.page >= self.bounds.len() {
            return;
        }
        self.refhover.shown = Some(Popover {
            slices: Vec::new(),
            frame: saved.frame,
            target: saved.target,
            visible: self.viewport.visible(),
            page: saved.page,
            region: saved.region,
            continuation: saved.continuation,
            base_zoom: saved.base_zoom,
            user_zoom: saved.user_zoom,
            page_screen_rect: saved.page_screen_rect,
            user_resized: saved.user_resized,
            texts: HashMap::new(),
            selection: None,
            pinned: saved.pinned,
        });
        self.refhover.asked = Asked::Popover;
        self.rerender_open_popover();
    }

    /// Tracks pointer hover over the popover and drives an active edge/corner resize drag or
    /// interior text-selection drag.
    ///
    /// Returns `true` while an active resize or text-selection drag consumes the move event.
    pub(super) fn popover_moved(&mut self, at: Option<(i32, i32)>) -> bool {
        if let Some(mut drag) = self.refhover.resizing {
            if let Some((x, y)) = at {
                let scale = self.dpi_scale();
                let border_geom = PopoverFrame::at_scale(scale);
                let (view_w, view_h) = self.viewport_size();
                let bounds = manual_resize_bounds(view_w, view_h, scale);
                let dx = x as f32 - drag.start_point.0;
                let dy = y as f32 - drag.start_point.1;
                let new_frame = resize_frame(drag.start_frame, drag.edge, dx, dy, bounds);
                let rerender = if let Some(popover) = &mut self.refhover.shown {
                    if new_frame != popover.frame {
                        popover.user_resized = true;
                    }
                    popover.frame = new_frame;
                    let zoom = popover.base_zoom * popover.user_zoom;
                    let due = drag
                        .last_render
                        .is_none_or(|last| last.elapsed() >= RESIZE_RENDER_THROTTLE);
                    if due && let Some(bounds) = self.bounds.get(popover.page).copied() {
                        let new_region = region_for_resize(
                            drag.start_region,
                            drag.start_frame,
                            new_frame,
                            zoom,
                            border_geom.content_inset,
                            bounds,
                        );
                        if !is_empty_page_rect(new_region) && new_region != popover.region {
                            drag.last_render = Some(Instant::now());
                            popover.region = new_region;
                            popover.continuation = None;
                            popover.target = (
                                popover.page,
                                PagePoint {
                                    x: new_region.x0,
                                    y: new_region.y0,
                                },
                            );
                            Some((
                                popover.page,
                                new_region,
                                popover.base_zoom,
                                popover.user_zoom,
                            ))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.refhover.resizing = Some(drag);
                if let Some((page, region, base_zoom, user_zoom)) = rerender {
                    self.request_popover_rerender(page, region, None, base_zoom, user_zoom);
                }
                self.invalidate();
            }
            return true;
        }
        if let Some(mut drag) = self.refhover.selecting {
            if let Some((x, y)) = at {
                let threshold = SELECT_DRAG_THRESHOLD * self.dpi_scale();
                let dist = (x as f32 - drag.start_point.0).hypot(y as f32 - drag.start_point.1);
                if !drag.moved && dist >= threshold {
                    drag.moved = true;
                    if drag.anchor.is_none() {
                        drag.anchor = self.popover_text_pos(
                            drag.start_point.0,
                            drag.start_point.1,
                            drag.granularity,
                            true,
                        );
                    }
                }
                if drag.moved {
                    let focus = self.popover_text_pos(x as f32, y as f32, drag.granularity, true);
                    if let (Some(anchor), Some(focus)) = (drag.anchor, focus)
                        && let Some(popover) = &mut self.refhover.shown
                    {
                        let next = Selection {
                            anchor,
                            focus,
                            granularity: drag.granularity,
                        };
                        if popover.selection != Some(next) {
                            popover.selection = Some(next);
                            self.invalidate();
                        }
                    }
                }
            }
            self.refhover.selecting = Some(drag);
            return true;
        }
        match (at, self.refhover.shown.as_ref()) {
            (Some((x, y)), Some(popover)) => {
                let hit = hit_test_popover(&popover.frame, x as f32, y as f32, self.dpi_scale());
                self.refhover.hovered_hit = hit;
                self.refhover.hovered_over_text =
                    hit == PopoverHit::Interior && self.popover_is_over_text(x as f32, y as f32);
            }
            _ => {
                self.refhover.hovered_hit = PopoverHit::Outside;
                self.refhover.hovered_over_text = false;
            }
        }
        false
    }

    /// Finishes an active resize drag or interior text-selection drag / click-to-jump on mouse-up.
    /// Returns whether the popover handled the release.
    pub(super) fn popover_up(&mut self, x: i32, y: i32) -> bool {
        if self.finish_popover_resize() {
            return true;
        }
        let Some(mut drag) = self.refhover.selecting.take() else {
            return false;
        };
        let threshold = SELECT_DRAG_THRESHOLD * self.dpi_scale();
        drag.moved |=
            (x as f32 - drag.start_point.0).hypot(y as f32 - drag.start_point.1) >= threshold;
        if drag.moved {
            if drag.anchor.is_none() {
                drag.anchor = self.popover_text_pos(
                    drag.start_point.0,
                    drag.start_point.1,
                    drag.granularity,
                    true,
                );
            }
            let focus = self.popover_text_pos(x as f32, y as f32, drag.granularity, true);
            if let (Some(anchor), Some(focus)) = (drag.anchor, focus)
                && let Some(popover) = &mut self.refhover.shown
            {
                popover.selection = Some(Selection {
                    anchor,
                    focus,
                    granularity: drag.granularity,
                });
            }
            let has_text = self
                .popover_selected_text()
                .is_some_and(|t| !t.trim().is_empty());
            if has_text {
                self.refhover.generation += 1;
                self.refhover.asked = Asked::Popover;
                if let Some(tool) = self.sticky_markup
                    && self.can_mark()
                {
                    self.use_tool(tool);
                    self.host.selection_changed();
                    return true;
                }
                if self.external_markbar_enabled() {
                    self.update_external_popup();
                }
                self.host.selection_changed();
                self.invalidate();
            } else {
                if let Some(popover) = &mut self.refhover.shown {
                    popover.selection = None;
                }
                if self.external_markbar_enabled() {
                    self.update_external_popup();
                }
                self.invalidate();
            }
            return true;
        }
        // Plain click without dragging: if a selection was active, clear it without jumping;
        // otherwise navigate directly to the previewed target as before.
        if drag.had_selection {
            if let Some(popover) = &mut self.refhover.shown {
                popover.selection = None;
                popover.pinned = false;
            }
            if self.external_markbar_enabled() {
                self.update_external_popup();
            }
            self.host.selection_changed();
            self.invalidate();
            return true;
        }
        if let Some(target) = self.refhover.shown.as_ref().map(|p| p.target) {
            self.refhover.forget();
            self.go_to_point(target.0, target.1, None);
        }
        true
    }

    /// Finishes an active resize or text-selection drag cleanly when capture is lost.
    pub(super) fn popover_cancel(&mut self) {
        let _ = self.finish_popover_resize();
        if self.refhover.selecting.take().is_some() {
            if let Some(popover) = &mut self.refhover.shown
                && popover.selection.is_some_and(|s| s.is_collapsed())
            {
                popover.selection = None;
            }
            self.invalidate();
        }
    }

    /// Ends a resize drag and schedules one settled high-res re-render if needed.
    fn finish_popover_resize(&mut self) -> bool {
        let Some(drag) = self.refhover.resizing.take() else {
            return false;
        };
        let border_geom = PopoverFrame::at_scale(self.dpi_scale());
        let rerender = if let Some(popover) = &mut self.refhover.shown {
            let zoom = popover.base_zoom * popover.user_zoom;
            self.bounds.get(popover.page).copied().and_then(|bounds| {
                let settled = region_for_resize(
                    drag.start_region,
                    drag.start_frame,
                    popover.frame,
                    zoom,
                    border_geom.content_inset,
                    bounds,
                );
                if is_empty_page_rect(settled) {
                    return None;
                }
                popover.region = settled;
                popover.continuation = None;
                popover.target = (
                    popover.page,
                    PagePoint {
                        x: settled.x0,
                        y: settled.y0,
                    },
                );
                Some((popover.page, settled, popover.base_zoom, popover.user_zoom))
            })
        } else {
            None
        };
        if let Some((page, region, base_zoom, user_zoom)) = rerender {
            self.request_popover_rerender(page, region, None, base_zoom, user_zoom);
        }
        self.invalidate();
        true
    }

    /// Handles mouse-wheel scroll or `Ctrl+wheel` zoom when the pointer at device pixel (`x`, `y`)
    /// is over an open reference hover popover.
    ///
    /// Returns `true` when the popover absorbed the event so the main document does not scroll.
    pub fn popover_wheel(&mut self, x: f32, y: f32, action: PopoverWheel) -> bool {
        let scale = self.dpi_scale();
        let Some(hit) = self
            .refhover
            .shown
            .as_ref()
            .map(|p| hit_test_popover(&p.frame, x, y, scale))
        else {
            return false;
        };
        if hit == PopoverHit::Outside {
            return false;
        }
        // Keep the popover pinned open while the user scrolls or zooms inside it.
        self.refhover.generation += 1;
        self.refhover.asked = Asked::Popover;
        let border_geom = PopoverFrame::at_scale(scale);

        let rerender = match action {
            PopoverWheel::Zoom { notches } => {
                if !notches.is_finite() || notches.abs() < 1e-5 {
                    return true;
                }
                let Some(popover) = &mut self.refhover.shown else {
                    return true;
                };
                let next_user = (popover.user_zoom * resolve::size::ZOOM_STEP.powf(notches))
                    .clamp(resolve::size::MIN_ZOOM, resolve::size::MAX_ZOOM);
                if (next_user - popover.user_zoom).abs() < 1e-5 {
                    return true;
                }
                let Some(bounds) = self.bounds.get(popover.page).copied() else {
                    return true;
                };
                let content = PixelSize::new(
                    (popover.frame.width() - 2.0 * border_geom.content_inset).max(1.0),
                    (popover.frame.height() - 2.0 * border_geom.content_inset).max(1.0),
                );
                let next_region = resolve::resized_region(
                    popover.region,
                    popover.base_zoom * next_user,
                    content,
                    bounds,
                );
                if is_empty_page_rect(next_region) {
                    return true;
                }
                popover.user_zoom = next_user;
                popover.region = next_region;
                popover.continuation = None;
                popover.target = (
                    popover.page,
                    PagePoint {
                        x: next_region.x0,
                        y: next_region.y0,
                    },
                );
                Some((
                    popover.page,
                    next_region,
                    popover.base_zoom,
                    popover.user_zoom,
                ))
            }
            PopoverWheel::Scroll { delta_y } => {
                if !delta_y.is_finite() || delta_y.abs() < 1e-3 {
                    return true;
                }
                let page_count = self.bounds.len();
                let Some(popover) = &mut self.refhover.shown else {
                    return true;
                };
                let zoom = popover.base_zoom * popover.user_zoom;
                if zoom <= 0.0 || !zoom.is_finite() || page_count == 0 {
                    return true;
                }
                let Some(mut bounds) = self.bounds.get(popover.page).copied() else {
                    return true;
                };
                let region_w = (popover.region.x1 - popover.region.x0).max(1.0);
                let region_h = (popover.region.y1 - popover.region.y0).max(1.0);
                let scroll_pt = delta_y / zoom;
                let mut page = popover.page;
                let mut new_y0 = popover.region.y0 + scroll_pt;

                if new_y0 < bounds.y0 {
                    if page > 0 {
                        let overflow = bounds.y0 - new_y0;
                        page -= 1;
                        if let Some(prev) = self.bounds.get(page).copied() {
                            bounds = prev;
                            new_y0 = (bounds.y1 - region_h - overflow).max(bounds.y0);
                        } else {
                            page = popover.page;
                            new_y0 = bounds.y0;
                        }
                    } else {
                        new_y0 = bounds.y0;
                    }
                } else if new_y0 + region_h > bounds.y1 {
                    if page + 1 < page_count {
                        let overflow = (new_y0 + region_h) - bounds.y1;
                        page += 1;
                        if let Some(next) = self.bounds.get(page).copied() {
                            bounds = next;
                            new_y0 = (bounds.y0 + overflow)
                                .min((bounds.y1 - region_h).max(bounds.y0))
                                .max(bounds.y0);
                        } else {
                            page = popover.page;
                            new_y0 = (bounds.y1 - region_h).max(bounds.y0);
                        }
                    } else {
                        new_y0 = (bounds.y1 - region_h).max(bounds.y0);
                    }
                }

                let clamped_h = region_h.min((bounds.y1 - bounds.y0).max(1.0));
                let mut new_x0 = popover.region.x0;
                let mut clamped_w = region_w;
                if new_x0 + clamped_w > bounds.x1 {
                    new_x0 = (bounds.x1 - clamped_w).max(bounds.x0);
                    clamped_w = clamped_w.min((bounds.x1 - new_x0).max(1.0));
                }
                new_x0 = new_x0.max(bounds.x0);
                let next_region = PageRect {
                    x0: new_x0,
                    y0: new_y0,
                    x1: (new_x0 + clamped_w).min(bounds.x1),
                    y1: (new_y0 + clamped_h).min(bounds.y1),
                };
                if page == popover.page && next_region == popover.region {
                    return true;
                }
                if page != popover.page {
                    popover.selection = None;
                }
                popover.page = page;
                popover.region = next_region;
                popover.continuation = None;
                popover.target = (
                    page,
                    PagePoint {
                        x: next_region.x0,
                        y: next_region.y0,
                    },
                );
                Some((page, next_region, popover.base_zoom, popover.user_zoom))
            }
        };

        if let Some((page, region, base_zoom, user_zoom)) = rerender {
            self.request_popover_rerender(page, region, None, base_zoom, user_zoom);
        }
        true
    }

    /// The pointer moved to client pixel `at` (`None`: off the canvas), over `link` if any: asks the hover thread
    /// about what is under it when that changed. Over the popover or its resize border, or while a popover text
    /// selection / highlight is pinned, it stays open.
    pub(super) fn hover_moved(&mut self, at: Option<(i32, i32)>, link: Option<&Link>) {
        if self.refhover.resizing.is_some()
            || self.refhover.selecting.is_some()
            || self.is_popover_pinned()
        {
            return;
        }
        let Some(delay) = self.refhover.delay else {
            return;
        };
        if at.is_some_and(|(x, y)| self.over_popover(x, y)) {
            // Holding it: a take-down on its way is void, and leaving it counts as a change.
            self.refhover.generation += 1;
            self.refhover.asked = Asked::Popover;
            return;
        }
        let (asked, source) = match at {
            Some((x, y)) => self.hover_source(x, y, link),
            None => (Asked::Nothing, None),
        };
        if asked == self.refhover.asked {
            return;
        }
        self.refhover.asked = asked;
        self.refhover.generation += 1;
        self.refhover.ready = None;
        if source.is_none() && self.refhover.shown.is_none() {
            // Nothing shown, nothing to wait for; the thread drops what it holds when the next request comes.
            return;
        }
        let kind = match source {
            Some(src) => AskKind::Resolve(src),
            None => AskKind::Dismiss,
        };
        let Some(ask) = self.ask(kind, delay, at.unwrap_or_default()) else {
            return;
        };
        self.send_ask(ask);
    }

    /// Schedules an immediate worker re-render of the open popover's current region and zoom.
    fn request_popover_rerender(
        &mut self,
        page: usize,
        region: PageRect,
        continuation: Option<PageRect>,
        base_zoom: f32,
        user_zoom: f32,
    ) {
        self.refhover.generation += 1;
        self.refhover.ready = None;
        let kind = AskKind::Rerender {
            page,
            region,
            continuation,
            base_zoom,
            user_zoom,
        };
        let Some(ask) = self.ask(kind, Duration::ZERO, (0, 0)) else {
            return;
        };
        self.send_ask(ask);
    }

    /// What is under client pixel (`x`, `y`): a link into this document, or text.
    fn hover_source(&self, x: i32, y: i32, link: Option<&Link>) -> (Asked, Option<Source>) {
        let Some((page, point)) = self.page_point(x, y) else {
            return (Asked::Nothing, None);
        };
        if let Some(link) = link {
            return match link.target {
                Some(target) => (
                    Asked::Link(page, link.rect),
                    Some(Source::Link {
                        page,
                        rect: link.rect,
                        target,
                    }),
                ),
                None => (Asked::Nothing, None),
            };
        }
        let Some(text) = self.texts.get(page).filter(|text| text.is_over_text(point)) else {
            return (Asked::Nothing, None);
        };
        match text.nearest_char(point) {
            Some(index) => (Asked::Char(page, index), Some(Source::Text { page, point })),
            None => (Asked::Nothing, None),
        }
    }

    /// The request for `kind`, with what the thread needs to answer it.
    fn ask(&self, kind: AskKind, delay: Duration, (x, y): (i32, i32)) -> Option<Ask> {
        let document = self.document.clone()?;
        let mupdf = document
            .mupdf()
            .inspect_err(|err| log::warn!("cannot open the document for a hover preview: {err}"))
            .ok()?;
        let src_page = match &kind {
            AskKind::Resolve(Source::Link { page, .. } | Source::Text { page, .. }) => Some(*page),
            AskKind::Rerender { .. } | AskKind::Dismiss => None,
        };
        let page_rect = src_page
            .and_then(|page| self.layout.page(page))
            .map(|page| self.viewport.to_screen(&page))
            .map_or(RectF::default(), |r| {
                RectF::new(r.x0, r.y0, r.width(), r.height())
            });
        let (width, _) = self.viewport_size();
        let wait = match &kind {
            AskKind::Resolve(_) => delay,
            AskKind::Rerender { .. } => Duration::ZERO,
            AskKind::Dismiss => LINGER,
        };
        Some(Ask {
            generation: self.refhover.generation,
            kind,
            delay: wait,
            document,
            mupdf,
            bounds: Arc::new(self.bounds.clone()),
            page_zoom: self.viewport.scale(),
            room: Room {
                screen_width: width,
                page: page_rect,
                pointer_y: y as f32,
                scale: self.dpi_scale(),
                max_width_pct: self.refhover.max_width_pct,
            },
            colors: self.page_colors,
            at: (x as f32, y as f32),
        })
    }

    /// Sends `ask` to the hover thread, starting (or cleanly restarting) it when needed.
    fn send_ask(&mut self, mut ask: Ask) {
        if self.refhover.asks.is_none() && !self.spawn_hover_thread() {
            return;
        }
        if let Some(asks) = &self.refhover.asks {
            match asks.send(ask) {
                Ok(()) => return,
                Err(mpsc::SendError(unsent)) => {
                    log::warn!("hover preview thread stopped unexpectedly; restarting");
                    self.refhover.asks = None;
                    self.refhover.answers = None;
                    ask = unsent;
                }
            }
        }
        if self.spawn_hover_thread()
            && let Some(asks) = &self.refhover.asks
            && asks.send(ask).is_err()
        {
            log::error!("the hover preview thread stopped again; dropping request");
            self.refhover.asks = None;
            self.refhover.answers = None;
        }
    }

    /// Spawns the background citation/reference hover thread.
    fn spawn_hover_thread(&mut self) -> bool {
        let (asks, inbox) = mpsc::channel();
        let (outbox, answers) = mpsc::channel();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("refhover".to_owned())
            .spawn(move || serve(&inbox, &outbox, &waker));
        match spawned {
            Ok(_) => {
                self.refhover.asks = Some(asks);
                self.refhover.answers = Some(answers);
                true
            }
            Err(err) => {
                log::error!("cannot start the hover preview thread: {err}");
                false
            }
        }
    }

    /// Takes the hover thread's answers: the newest one shows its popover, or takes it down. Returns whether the
    /// frame changed.
    pub(super) fn take_hover(&mut self) -> bool {
        let Some(answers) = &self.refhover.answers else {
            return false;
        };
        let mut changed = false;
        while let Ok(answer) = answers.try_recv() {
            if answer.generation != self.refhover.generation {
                continue;
            }
            match answer.shown {
                Some(rendered) => self.refhover.ready = Some(rendered),
                None => {
                    self.refhover.ready = None;
                    if self.refhover.resizing.is_none()
                        && self.refhover.selecting.is_none()
                        && !self.is_popover_pinned()
                    {
                        self.refhover.hovered_hit = PopoverHit::Outside;
                        self.refhover.hovered_over_text = false;
                        changed |= self.refhover.shown.take().is_some();
                    }
                }
            }
        }
        changed | self.upload_popover()
    }

    /// Uploads a rendered popover's slices and either places a fresh popover (clamped to the
    /// configured max width percentage of the page and within the viewport) or swaps slices into
    /// the open frame in place during resize, wheel, or post-edit updates.
    pub(super) fn upload_popover(&mut self) -> bool {
        if self.refhover.ready.is_none() || !self.host.can_upload() {
            return false;
        }
        let Some(rendered) = self.refhover.ready.take() else {
            return false;
        };
        let mut slices = Vec::with_capacity(rendered.slices.len());
        for slice in &rendered.slices {
            let Some((image, _)) = self.host.upload(&slice.pixmap) else {
                return false;
            };
            slices.push(PopoverSlice {
                image,
                width: slice.pixmap.width() as f32,
                height: slice.pixmap.height() as f32,
                page: slice.page,
                region: slice.region,
                revision: slice.revision,
            });
        }

        if rendered.placement == PlacementMode::KeepFrame {
            let Some(popover) = &mut self.refhover.shown else {
                return false;
            };
            popover.slices = slices;
            popover.page = rendered.page;
            popover.region = rendered.region;
            popover.continuation = rendered.continuation;
            popover.target = rendered.target;
            popover.base_zoom = rendered.base_zoom;
            popover.user_zoom = rendered.user_zoom;
            popover.texts.extend(rendered.texts);
            return true;
        }

        let scale = self.dpi_scale();
        let border_geom = PopoverFrame::at_scale(scale);
        let inset = border_geom.content_inset;
        let (view_w, view_h) = self.viewport_size();
        let raw_w = slices.iter().map(|s| s.width).fold(0.0, f32::max) + 2.0 * inset;
        let raw_h = slices.iter().map(|s| s.height).sum::<f32>() + 2.0 * inset;
        let page_screen_rect = rendered
            .src_page
            .and_then(|page| self.layout.page(page))
            .map(|page| self.viewport.to_screen(&page))
            .filter(|r| r.x0.is_finite() && r.x1.is_finite() && r.width() > 0.0)
            .or(rendered.page_screen_rect);
        let frame = initial_popover_frame(InitialPopoverLayout {
            raw_size: (raw_w, raw_h),
            pointer: rendered.at,
            page_rect: page_screen_rect,
            viewport: (view_w, view_h),
            max_width_pct: self.refhover.max_width_pct,
            dpi_scale: scale,
        });
        self.refhover.shown = Some(Popover {
            slices,
            frame,
            target: rendered.target,
            visible: self.viewport.visible(),
            page: rendered.page,
            region: rendered.region,
            continuation: rendered.continuation,
            base_zoom: rendered.base_zoom,
            user_zoom: rendered.user_zoom,
            page_screen_rect,
            user_resized: false,
            texts: rendered.texts.into_iter().collect(),
            selection: None,
            pinned: false,
        });
        self.refhover.resizing = None;
        self.refhover.selecting = None;
        true
    }

    /// Draws the popover over everything: a soft drop shadow, opaque rounded paper surface, the
    /// rendered slices inset cleanly inside the corners, any active text selection clipped strictly
    /// to the content area, and a crisp `0.7 pt` vivid red rounded bounding box on top. Scrolling
    /// or zooming the main document takes it down instead.
    pub(super) fn draw_popover(&mut self) -> Result<(), H::Error> {
        if self.refhover.resizing.is_none()
            && self.refhover.selecting.is_none()
            && self
                .refhover
                .shown
                .as_ref()
                .is_some_and(|p| p.visible != self.viewport.visible())
        {
            let had_selection = self.has_popover_selection();
            self.refhover.forget();
            if had_selection {
                self.clear_external_popup();
                self.host.selection_changed();
            }
        }
        let Some(f) = self.refhover.shown.as_ref().map(|p| p.frame) else {
            return Ok(());
        };
        let scale = self.dpi_scale();
        let border_geom = PopoverFrame::at_scale(scale);
        let dark = luminance(self.background) < 0.5;
        let shadow = if dark { 0x00_0000 } else { 0x1a_1d23 };
        let paper = self.paper();
        let wash = self.wash();
        let selection_quads = self.popover_selection_quads();
        let Some(popover) = &self.refhover.shown else {
            return Ok(());
        };
        let metrics: Vec<SliceMetrics> = popover.slices.iter().map(PopoverSlice::metrics).collect();
        let layouts = layout_popover_slices(f, border_geom, &metrics);
        let host = &mut self.host;

        // 1. Soft rounded drop shadow behind the popup.
        let lift = SHADOW * scale;
        host.band(
            &Rect::new(f.x0 + lift / 2.0, f.y0 + lift, f.width(), f.height()),
            border_geom.outer_radius,
            shadow,
            Wash::Translucent,
        )?;

        // 2. Opaque rounded paper interior inset past the outer edge of the red stroke so paper
        //    never bleeds outside the border or leaves a seam on the inside at any DPI scale.
        let fill_inset = (border_geom.border_px * 0.5).max(0.501);
        let inner = Rect::new(
            f.x0 + fill_inset,
            f.y0 + fill_inset,
            (f.width() - 2.0 * fill_inset).max(0.0),
            (f.height() - 2.0 * fill_inset).max(0.0),
        );
        host.fill_rounded_rect(&inner, border_geom.inner_radius, paper)?;

        // 3. Rendered PDF slices inset cleanly inside the rounded paper rect.
        for (slice, layout) in popover.slices.iter().zip(&layouts) {
            host.image(&slice.image, &layout.dest);
        }

        // 3b. Active text selection highlight clipped strictly inside each slice's content rect.
        if !selection_quads.is_empty() {
            host.highlight(&selection_quads, SELECTION, wash)?;
        }

        // 4. Crisp 0.7 pt vivid red (#FF3030) rounded bounding box on top.
        host.stroke_rounded_rect(
            &f,
            border_geom.outer_radius,
            border_geom.border_px,
            POPOVER_BORDER,
        )?;
        Ok(())
    }

    /// The left button went down at client pixel (`x`, `y`): clicking outside dismisses any open
    /// popover; grabbing an edge/corner begins an interactive resize drag; pressing strictly inside
    /// starts a pending text-selection drag (or double/triple-click word/line selection) that
    /// disambiguates click-to-jump vs text selection on release.
    pub(super) fn popover_down(
        &mut self,
        x: i32,
        y: i32,
        time: u32,
        limits: ClickLimits,
    ) -> PopoverPress {
        let scale = self.dpi_scale();
        let Some((frame, region)) = self.refhover.shown.as_ref().map(|p| (p.frame, p.region))
        else {
            return PopoverPress::Ignored;
        };
        match hit_test_popover(&frame, x as f32, y as f32, scale) {
            PopoverHit::Outside => {
                self.dismiss_popover();
                PopoverPress::Ignored
            }
            PopoverHit::Edge(edge) => {
                self.refhover.generation += 1;
                self.refhover.asked = Asked::Popover;
                self.refhover.hovered_hit = PopoverHit::Edge(edge);
                self.refhover.resizing = Some(ResizeDrag {
                    edge,
                    start_point: (x as f32, y as f32),
                    start_frame: frame,
                    start_region: region,
                    last_render: None,
                });
                PopoverPress::StartedResize
            }
            PopoverHit::Interior => {
                let clicks = self.clicks.press(time, x, y, limits);
                let granularity = Granularity::from_clicks(clicks);
                let had_selection = self.has_popover_selection();
                self.refhover.generation += 1;
                self.refhover.asked = Asked::Popover;
                self.refhover.hovered_hit = PopoverHit::Interior;

                let mut moved = false;
                let anchor = if clicks > 1 {
                    let over = self.popover_is_over_text(x as f32, y as f32);
                    let pos = over
                        .then(|| self.popover_text_pos(x as f32, y as f32, granularity, false))
                        .flatten();
                    if let Some(pos) = pos {
                        moved = true;
                        if let Some(popover) = &mut self.refhover.shown {
                            popover.selection = Some(Selection::new(pos, granularity));
                        }
                    }
                    pos
                } else {
                    if had_selection {
                        if let Some(popover) = &mut self.refhover.shown {
                            popover.selection = None;
                        }
                        self.clear_external_popup();
                        self.host.selection_changed();
                    }
                    self.popover_text_pos(x as f32, y as f32, Granularity::Char, true)
                };

                self.refhover.selecting = Some(PopoverSelectDrag {
                    start_point: (x as f32, y as f32),
                    anchor,
                    granularity,
                    moved,
                    had_selection,
                });
                if had_selection || moved {
                    self.invalidate();
                }
                PopoverPress::StartedSelect
            }
        }
    }
}

/// Computes each visible slice's destination screen rectangle inside `frame` (respecting
/// `border_geom.content_inset`) paired with its destination PDF page and exact rasterized page region.
fn layout_popover_slices(
    frame: Rect,
    border_geom: PopoverFrame,
    slices: &[SliceMetrics],
) -> Vec<SliceLayout> {
    let inset = border_geom.content_inset;
    let content_x = frame.x0 + inset;
    let content_w = (frame.width() - 2.0 * inset).max(0.0);
    let content_bottom = frame.y1 - inset;
    let mut y = frame.y0 + inset;
    let mut out = Vec::with_capacity(slices.len());
    if content_w <= 0.0 {
        return out;
    }
    for slice in slices {
        if y >= content_bottom {
            break;
        }
        let draw_w = slice.width.min(content_w);
        let draw_h = slice.height.min(content_bottom - y);
        if draw_w > 0.0 && draw_h > 0.0 && slice.region.width() > 0.0 && slice.region.height() > 0.0
        {
            out.push(SliceLayout {
                dest: Rect::new(content_x, y, draw_w, draw_h),
                page: slice.page,
                region: slice.region,
            });
        }
        y += slice.height;
    }
    out
}

/// Maps client pixel `(sx, sy)` strictly inside one of `layouts` to `(pdf_page, PagePoint)`.
fn screen_to_page_strict(layouts: &[SliceLayout], sx: f32, sy: f32) -> Option<(usize, PagePoint)> {
    let layout = layouts
        .iter()
        .find(|l| sx >= l.dest.x0 && sx <= l.dest.x1 && sy >= l.dest.y0 && sy <= l.dest.y1)?;
    Some((layout.page, layout.screen_to_page(sx, sy)))
}

/// Maps client pixel `(sx, sy)` to `(pdf_page, PagePoint)`, clamping to the nearest slice edge
/// while a text-selection drag moves near or beyond the popover content bounds.
fn screen_to_page_clamped(layouts: &[SliceLayout], sx: f32, sy: f32) -> Option<(usize, PagePoint)> {
    let layout = layouts
        .iter()
        .find(|l| sy >= l.dest.y0 && sy <= l.dest.y1)
        .or_else(|| {
            let first = layouts.first()?;
            if sy < first.dest.y0 {
                Some(first)
            } else {
                layouts.last()
            }
        })?;
    let cx = sx.clamp(layout.dest.x0, layout.dest.x1);
    let cy = sy.clamp(layout.dest.y0, layout.dest.y1);
    Some((layout.page, layout.screen_to_page(cx, cy)))
}

/// Projects a PDF highlight `quad` into screen pixels for `layout` and clips it strictly inside
/// `layout.dest`; returns `None` when the quad does not intersect `layout.region`.
fn clip_quad_to_slice(layout: &SliceLayout, quad: &ecclesia_mupdf::Quad) -> Option<ScreenQuad> {
    let pts = [quad.ul, quad.ur, quad.lr, quad.ll];
    let min_x = pts.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let max_x = pts.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let min_y = pts.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let max_y = pts.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    if max_x <= layout.region.x0
        || min_x >= layout.region.x1
        || max_y <= layout.region.y0
        || min_y >= layout.region.y1
    {
        return None;
    }
    let clipped = pts.map(|p| {
        let (sx, sy) = layout.page_to_screen(p);
        (
            sx.clamp(layout.dest.x0, layout.dest.x1),
            sy.clamp(layout.dest.y0, layout.dest.y1),
        )
    });
    let s_min_x = clipped.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let s_max_x = clipped
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let s_min_y = clipped.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let s_max_y = clipped
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max);
    ((s_max_x - s_min_x) > 0.0 && (s_max_y - s_min_y) > 0.0).then_some(clipped)
}

/// Hit-tests client pixel (`x`, `y`) against the popover's `frame` at `dpi_scale`, classifying
/// the 8 resize edges/corners (including a small tolerance just outside the border), the clickable
/// interior, or outside.
fn hit_test_popover(frame: &Rect, x: f32, y: f32, dpi_scale: f32) -> PopoverHit {
    let scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale
    } else {
        1.0
    };
    let w = frame.width();
    let h = frame.height();
    if !(w > 0.0 && h > 0.0 && x.is_finite() && y.is_finite()) {
        return PopoverHit::Outside;
    }
    let out = RESIZE_GRIP_OUT * scale;
    if x < frame.x0 - out || x >= frame.x1 + out || y < frame.y0 - out || y >= frame.y1 + out {
        return PopoverHit::Outside;
    }
    let max_grip = (w.min(h) * 0.45).max(1.0);
    let grip = (RESIZE_GRIP_IN * scale).clamp(1.0, max_grip);
    let left = x < frame.x0 + grip;
    let right = x >= frame.x1 - grip;
    let top = y < frame.y0 + grip;
    let bottom = y >= frame.y1 - grip;
    let edge = match (top, bottom, left, right) {
        (true, _, true, _) => Some(ResizeEdge::TopLeft),
        (true, _, _, true) => Some(ResizeEdge::TopRight),
        (true, _, _, _) => Some(ResizeEdge::Top),
        (_, true, true, _) => Some(ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(ResizeEdge::BottomRight),
        (_, true, _, _) => Some(ResizeEdge::Bottom),
        (_, _, true, _) => Some(ResizeEdge::Left),
        (_, _, _, true) => Some(ResizeEdge::Right),
        _ => None,
    };
    match edge {
        Some(edge) => PopoverHit::Edge(edge),
        None => PopoverHit::Interior,
    }
}

/// Inputs for computing the initial screen frame of a freshly opened reference popover.
#[derive(Debug, Clone, Copy, PartialEq)]
struct InitialPopoverLayout {
    /// Natural outer `(width, height)` in device pixels (rendered slices + border padding).
    raw_size: (f32, f32),
    /// Hovered pointer position `(x, y)` in view device pixels.
    pointer: (f32, f32),
    /// Laid-out screen rectangle of the document page under the cursor, if known.
    page_rect: Option<Rect>,
    /// Canvas viewport `(width, height)` in device pixels.
    viewport: (f32, f32),
    /// Configured initial max-width percentage (clamped to `40.0..=90.0`).
    max_width_pct: f32,
    /// Display DPI scale factor (`1.0` at 96 dpi).
    dpi_scale: f32,
}

/// Returns a positive, finite DPI scale factor, defaulting to `1.0`.
fn sanitize_scale(dpi_scale: f32) -> f32 {
    if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale
    } else {
        1.0
    }
}

/// Converts a positive finite pixel limit into a whole-pixel cap that never rounds above `limit`.
fn pixel_width_cap(limit: f32) -> f32 {
    if !limit.is_finite() || limit <= 0.0 {
        return 0.0;
    }
    if limit >= 1.0 { limit.floor() } else { limit }
}

/// Maximum allowed initial popover outer width in device pixels.
///
/// Strictly `<= 90%` of the document page width (and `<= 90%` of the viewport width and
/// `<= view_w - 2 * margin`), even if a higher percentage is configured.
fn initial_max_popover_width(
    view_w: f32,
    page_rect: Option<Rect>,
    max_width_pct: f32,
    dpi_scale: f32,
) -> f32 {
    let scale = sanitize_scale(dpi_scale);
    let view_w = if view_w.is_finite() && view_w > 0.0 {
        view_w
    } else {
        0.0
    };
    let pct = if max_width_pct.is_finite() && max_width_pct > 0.0 {
        max_width_pct
    } else {
        DEFAULT_MAX_WIDTH_PCT
    };
    let frac = pct.clamp(resolve::MIN_MAX_WIDTH_PCT, resolve::MAX_MAX_WIDTH_PCT) / 100.0;
    let margin = VIEWPORT_MARGIN * scale;
    let view_margin_cap = (view_w - 2.0 * margin).max(1.0);
    let view_pct_cap = (view_w * frac).min(view_margin_cap);
    match page_rect
        .map(|r| r.width())
        .filter(|w| w.is_finite() && *w > 0.0)
    {
        Some(page_w) => (page_w * frac).min(view_pct_cap).max(0.0),
        None => view_pct_cap.max(0.0),
    }
}

/// Computes the horizontal left coordinate for a popover of outer `width` centered on the
/// document page (falling back to viewport center when `page_rect` is unavailable), clamped so
/// the popover stays inside the viewport margins.
fn centered_popover_left(view_w: f32, page_rect: Option<Rect>, width: f32, dpi_scale: f32) -> f32 {
    let scale = sanitize_scale(dpi_scale);
    let view_w = if view_w.is_finite() && view_w > 0.0 {
        view_w
    } else {
        0.0
    };
    let margin = VIEWPORT_MARGIN * scale;
    let center_x = page_rect
        .filter(|r| r.x0.is_finite() && r.x1.is_finite() && r.width() > 0.0)
        .map_or(view_w * 0.5, |r| 0.5 * (r.x0 + r.x1));
    let max_left = (view_w - margin - width).max(0.0);
    let min_left = margin.min(max_left);
    let hi_left = max_left.floor().max(0.0);
    let lo_left = min_left.ceil().min(hi_left);
    (center_x - width * 0.5).round().clamp(lo_left, hi_left)
}

/// Computes the initial screen frame of a freshly opened reference popover:
/// - Total outer width (including border and inset padding) never exceeds `90%` of the document
///   page width (or `90%` of the viewport width).
/// - Horizontally centered on the document page (clamped only to stay inside viewport margins).
/// - Vertically placed below or above the hovered pointer so it does not cover the reference link.
fn initial_popover_frame(layout: InitialPopoverLayout) -> Rect {
    let scale = sanitize_scale(layout.dpi_scale);
    let view_w = if layout.viewport.0.is_finite() && layout.viewport.0 > 0.0 {
        layout.viewport.0
    } else {
        0.0
    };
    let view_h = if layout.viewport.1.is_finite() && layout.viewport.1 > 0.0 {
        layout.viewport.1
    } else {
        0.0
    };
    let margin = VIEWPORT_MARGIN * scale;
    let max_w = initial_max_popover_width(view_w, layout.page_rect, layout.max_width_pct, scale);
    let cap_w = pixel_width_cap(max_w);
    let raw_w = if layout.raw_size.0.is_finite() && layout.raw_size.0 > 0.0 {
        layout.raw_size.0.ceil()
    } else {
        1.0
    };
    let width = raw_w.min(cap_w);

    let max_h = (view_h - 2.0 * margin).max(1.0);
    let cap_h = pixel_width_cap(max_h);
    let raw_h = if layout.raw_size.1.is_finite() && layout.raw_size.1 > 0.0 {
        layout.raw_size.1.ceil()
    } else {
        1.0
    };
    let height = raw_h.min(cap_h);

    let gap = resolve::size::POINTER_GAP * scale / 2.0;
    let y = if layout.pointer.1.is_finite() {
        layout.pointer.1
    } else {
        view_h * 0.5
    };
    let below = y + gap;
    let max_top = (view_h - margin - height).max(0.0);
    let min_top = margin.min(max_top);
    let hi_top = max_top.floor().max(0.0);
    let lo_top = min_top.ceil().min(hi_top);
    let top = if below + height <= view_h - margin || y - gap < view_h - below {
        below.round().clamp(lo_top, hi_top)
    } else {
        (y - gap - height).round().clamp(lo_top, hi_top)
    };

    let left = centered_popover_left(view_w, layout.page_rect, width, scale);
    Rect::new(left, top, width, height)
}

/// Computes viewport-bounded resize limits for interactive mouse-drag resizing after a popover is
/// open. Unlike initial placement (strictly capped at `<= 90%`), manual dragging can expand wider
/// than `90%` of the page width up to the viewport width minus margins.
fn manual_resize_bounds(view_w: f32, view_h: f32, dpi_scale: f32) -> ResizeBounds {
    let scale = sanitize_scale(dpi_scale);
    let view_w = if view_w.is_finite() && view_w > 0.0 {
        view_w
    } else {
        0.0
    };
    let view_h = if view_h.is_finite() && view_h > 0.0 {
        view_h
    } else {
        0.0
    };
    let margin = VIEWPORT_MARGIN * scale;
    let max_w = (view_w - 2.0 * margin).max(1.0);
    let min_w = (MIN_POPOVER_WIDTH * scale).min(max_w).max(1.0);
    let max_h = (view_h - 2.0 * margin).max(1.0);
    let min_h = (MIN_POPOVER_HEIGHT * scale).min(max_h).max(1.0);
    ResizeBounds {
        min_w,
        max_w,
        min_h,
        max_h,
        view_w,
        view_h,
        margin,
    }
}

/// Converts a `Room::page` rectangle into `Some(Rect)` when it describes a positive-width page.
fn screen_page_rect(page: RectF) -> Option<Rect> {
    (page.x.is_finite()
        && page.y.is_finite()
        && page.dx.is_finite()
        && page.dy.is_finite()
        && page.dx > 0.0)
        .then(|| Rect::new(page.x, page.y, page.dx, page.dy.max(0.0)))
}

/// Viewport and size limits applied while dragging a popover resize edge or corner.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ResizeBounds {
    min_w: f32,
    max_w: f32,
    min_h: f32,
    max_h: f32,
    view_w: f32,
    view_h: f32,
    margin: f32,
}

/// Computes the clamped popover frame during a drag of `edge` by (`dx`, `dy`) physical pixels.
fn resize_frame(start: Rect, edge: ResizeEdge, dx: f32, dy: f32, bounds: ResizeBounds) -> Rect {
    let eff_max_w = bounds.max_w.max(1.0);
    let eff_min_w = bounds.min_w.min(eff_max_w).max(1.0);
    let eff_max_h = bounds.max_h.max(1.0);
    let eff_min_h = bounds.min_h.min(eff_max_h).max(1.0);

    let (mut x0, mut y0, mut x1, mut y1) = (start.x0, start.y0, start.x1, start.y1);

    match edge {
        ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft => {
            let max_x0 = x1 - eff_min_w;
            let min_x0 = (x1 - eff_max_w).max(bounds.margin);
            x0 = (start.x0 + dx).clamp(min_x0.min(max_x0), max_x0);
        }
        ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight => {
            let min_x1 = x0 + eff_min_w;
            let max_x1 = (x0 + eff_max_w).min(bounds.view_w - bounds.margin);
            x1 = (start.x1 + dx).clamp(min_x1, max_x1.max(min_x1));
        }
        ResizeEdge::Top | ResizeEdge::Bottom => {}
    }

    match edge {
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight => {
            let max_y0 = y1 - eff_min_h;
            let min_y0 = (y1 - eff_max_h).max(bounds.margin);
            y0 = (start.y0 + dy).clamp(min_y0.min(max_y0), max_y0);
        }
        ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight => {
            let min_y1 = y0 + eff_min_h;
            let max_y1 = (y0 + eff_max_h).min(bounds.view_h - bounds.margin);
            y1 = (start.y1 + dy).clamp(min_y1, max_y1.max(min_y1));
        }
        ResizeEdge::Left | ResizeEdge::Right => {}
    }

    Rect {
        x0: x0.round(),
        y0: y0.round(),
        x1: x1.round(),
        y1: y1.round(),
    }
}

/// Maps a resized popover frame back into PDF page points, shifting the top-left origin when the
/// user drags the left or top edge and clamping through [`resolve::resized_region`].
fn region_for_resize(
    start_region: PageRect,
    start_frame: Rect,
    new_frame: Rect,
    zoom: f32,
    content_inset: f32,
    page_bounds: PageRect,
) -> PageRect {
    if !zoom.is_finite() || zoom <= 0.0 {
        return PageRect {
            x0: 0.0,
            y0: 0.0,
            x1: 0.0,
            y1: 0.0,
        };
    }
    let delta_left = (new_frame.x0 - start_frame.x0) / zoom;
    let delta_top = (new_frame.y0 - start_frame.y0) / zoom;
    let shifted_origin = PageRect {
        x0: start_region.x0 + delta_left,
        y0: start_region.y0 + delta_top,
        x1: start_region.x1,
        y1: start_region.y1,
    };
    let content_w = (new_frame.width() - 2.0 * content_inset).max(1.0);
    let content_h = (new_frame.height() - 2.0 * content_inset).max(1.0);
    resolve::resized_region(
        shifted_origin,
        zoom,
        PixelSize::new(content_w, content_h),
        page_bounds,
    )
}

/// Whether a `PageRect` has non-positive width or height.
fn is_empty_page_rect(r: PageRect) -> bool {
    r.x1 <= r.x0 || r.y1 <= r.y0
}

/// Converts a `resolve::RectF` (x, y, dx, dy) to a `PageRect` (x0, y0, x1, y1).
fn rectf_to_page_rect(r: RectF) -> PageRect {
    PageRect {
        x0: r.x,
        y0: r.y,
        x1: r.right(),
        y1: r.bottom(),
    }
}

/// Converts a `PageRect` (x0, y0, x1, y1) to a `resolve::RectF` (x, y, dx, dy).
fn page_rect_to_rectf(r: PageRect) -> RectF {
    RectF::new(r.x0, r.y0, (r.x1 - r.x0).max(0.0), (r.y1 - r.y0).max(0.0))
}

/// Relative brightness of `rgb`, 0 to 1, to tell a dark window frame from a light one.
pub(super) fn luminance(rgb: u32) -> f32 {
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// The hover thread: waits out each request's delay (a newer one replaces it), answers it, and wakes the canvas.
/// It ends when the canvas drops its side.
fn serve(inbox: &Receiver<Ask>, outbox: &Sender<Answer>, waker: &Waker) {
    let mut server = Server::default();
    while let Ok(mut ask) = inbox.recv() {
        loop {
            if ask.delay.is_zero() {
                match inbox.try_recv() {
                    Ok(newer) => ask = newer,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            } else {
                match inbox.recv_timeout(ask.delay) {
                    Ok(newer) => ask = newer,
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
        let shown = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            server.answer(&ask)
        })) {
            Ok(shown) => shown,
            Err(_) => {
                log::error!("hover preview worker panicked while resolving request; recovering");
                server = Server::default();
                None
            }
        };
        if outbox
            .send(Answer {
                generation: ask.generation,
                shown,
            })
            .is_err()
        {
            return;
        }
        waker.wake();
    }
}

/// What the hover thread keeps between requests for one document: its lookups and the text it read.
#[derive(Default)]
struct Server {
    /// The document they belong to, by address.
    document: usize,
    lookups: Lookups,
    texts: HashMap<usize, PageText>,
    /// Selection-ready page text cached alongside `texts` so dragging inside an open popover is
    /// instant and never locks MuPDF on the UI thread.
    select_texts: HashMap<usize, Arc<SelectPageText>>,
}

impl Server {
    /// Answers an [`Ask`]: resolves & renders a new hover target, re-renders an open popover in
    /// place, or returns `None` to dismiss.
    fn answer(&mut self, ask: &Ask) -> Option<Rendered> {
        let id = Arc::as_ptr(&ask.document) as usize;
        if self.document != id {
            *self = Self {
                document: id,
                ..Self::default()
            };
        }
        match ask.kind {
            AskKind::Dismiss => None,
            AskKind::Rerender {
                page,
                region,
                continuation,
                base_zoom,
                user_zoom,
            } => {
                let shown = Shown {
                    page,
                    region: page_rect_to_rectf(region),
                    continuation: continuation.map(page_rect_to_rectf),
                };
                let zoom = base_zoom * user_zoom;
                if !zoom.is_finite() || zoom <= 0.0 || shown.region.is_empty() {
                    return None;
                }
                let slices = render(ask, &shown, zoom)?;
                let texts = self.collect_slice_texts(ask, &slices);
                Some(Rendered {
                    slices,
                    at: ask.at,
                    target: (
                        page,
                        PagePoint {
                            x: region.x0,
                            y: region.y0,
                        },
                    ),
                    page,
                    region,
                    continuation,
                    base_zoom,
                    user_zoom,
                    src_page: None,
                    page_screen_rect: None,
                    placement: PlacementMode::KeepFrame,
                    texts,
                })
            }
            AskKind::Resolve(source) => self.resolve_and_render(ask, source),
        }
    }

    /// Resolves `source` and renders its initial popover slices.
    fn resolve_and_render(&mut self, ask: &Ask, source: Source) -> Option<Rendered> {
        if self.texts.len() > TEXT_CACHE || self.select_texts.len() > TEXT_CACHE {
            // shortcut: dropped wholesale, and kept through edits (which rarely change the text); key by revision if
            // a stale preview shows.
            self.texts.clear();
            self.select_texts.clear();
        }
        let mut pages = DocPages {
            mupdf: &ask.mupdf,
            bounds: &ask.bounds,
            texts: &mut self.texts,
            select_texts: &mut self.select_texts,
        };
        let (src_page, src_rect, target) = match source {
            Source::Link { page, rect, target } => {
                let place = target.point.map_or(
                    Place {
                        page: target.page,
                        x: 0.0,
                        y: -1.0,
                    },
                    |p| Place {
                        page: target.page,
                        x: p.x,
                        y: p.y,
                    },
                );
                (
                    page,
                    RectF::new(rect.x0, rect.y0, rect.width(), rect.height()),
                    place,
                )
            }
            Source::Text { page, point } => {
                let found = self
                    .lookups
                    .find(&mut pages, page, point.x as i32, point.y as i32)?;
                (page, found.source.into(), found.target)
            }
        };
        let shown = resolve::shown(&mut pages, src_page, src_rect, target)?;
        let zoom = resolve::zoom(&shown, ask.page_zoom, ask.room);
        let slices = render(ask, &shown, zoom)?;
        let texts = self.collect_slice_texts(ask, &slices);
        let region = rectf_to_page_rect(shown.region);
        let continuation = shown.continuation.map(rectf_to_page_rect);
        let target = (
            shown.page,
            PagePoint {
                x: shown.region.x,
                y: shown.region.y,
            },
        );
        Some(Rendered {
            slices,
            at: ask.at,
            target,
            page: shown.page,
            region,
            continuation,
            base_zoom: zoom,
            user_zoom: 1.0,
            src_page: Some(src_page),
            page_screen_rect: screen_page_rect(ask.room.page),
            placement: PlacementMode::Auto,
            texts,
        })
    }

    /// Collects selection-ready [`SelectPageText`] for every unique destination page present in
    /// `slices`, reusing cached worker text whenever possible.
    fn collect_slice_texts(
        &mut self,
        ask: &Ask,
        slices: &[RenderedSlice],
    ) -> Vec<(usize, Arc<SelectPageText>)> {
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for slice in slices {
            if seen.contains(&slice.page) {
                continue;
            }
            seen.push(slice.page);
            if let Some(text) = self.select_text(ask, slice.page) {
                out.push((slice.page, text));
            }
        }
        out
    }

    /// Returns cached selection-ready text for `page`, reading it on this worker thread if needed.
    fn select_text(&mut self, ask: &Ask, page: usize) -> Option<Arc<SelectPageText>> {
        if page >= ask.bounds.len() {
            return None;
        }
        if let Some(text) = self.select_texts.get(&page) {
            return Some(Arc::clone(text));
        }
        if self.texts.len() > TEXT_CACHE || self.select_texts.len() > TEXT_CACHE {
            self.texts.clear();
            self.select_texts.clear();
        }
        let layout = {
            let document = ask.mupdf.lock().expect("document lock poisoned");
            document
                .load_page(page)
                .and_then(|p| p.text(None))
                .map(|t| t.layout())
        };
        match layout {
            Ok(layout) => {
                let hover_text = PageText::from_layout(&layout);
                let select_text = Arc::new(SelectPageText::new(layout));
                self.texts.insert(page, hover_text);
                self.select_texts.insert(page, Arc::clone(&select_text));
                Some(select_text)
            }
            Err(err) => {
                log::debug!("cannot read page {page}'s text for popover selection: {err}");
                None
            }
        }
    }
}

/// Renders `shown`'s slices at `zoom`, upright, in the reader's page colours.
fn render(ask: &Ask, shown: &Shown, zoom: f32) -> Option<Vec<RenderedSlice>> {
    let bounds = ask.bounds.get(shown.page)?;
    let revision = ask.document.revision(shown.page);
    let list = display_list(ask, shown.page)?;
    let ctm = Transform {
        zoom,
        rotation: Rotation::Upright,
    }
    .matrix(bounds);
    let mut slices = Vec::with_capacity(2);
    for region in std::iter::once(shown.region).chain(shown.continuation) {
        let area = DeviceRect {
            x0: ((region.x - bounds.x0) * zoom).floor() as i32,
            y0: ((region.y - bounds.y0) * zoom).floor() as i32,
            x1: ((region.right() - bounds.x0) * zoom).ceil() as i32,
            y1: ((region.bottom() - bounds.y0) * zoom).ceil() as i32,
        };
        let recolor = ask.colors.map(|colors| Recolor {
            colors,
            images: Arc::default(),
        });
        let job = pool().render_tile(&list, ctm, area, Priority::Visible, recolor);
        match job.wait() {
            Ok(pixmap) => {
                let exact_region = PageRect {
                    x0: bounds.x0 + area.x0 as f32 / zoom,
                    y0: bounds.y0 + area.y0 as f32 / zoom,
                    x1: bounds.x0 + (area.x0 + pixmap.width() as i32) as f32 / zoom,
                    y1: bounds.y0 + (area.y0 + pixmap.height() as i32) as f32 / zoom,
                };
                slices.push(RenderedSlice {
                    pixmap,
                    page: shown.page,
                    region: exact_region,
                    revision,
                });
            }
            Err(err) => {
                log::warn!("cannot render a hover preview: {err}");
                return None;
            }
        }
    }
    Some(slices)
}

/// Page `page`'s display list: the one a view already recorded at the current revision, or a new one.
fn display_list(ask: &Ask, page: usize) -> Option<Arc<DisplayList>> {
    if let Some(list) = ask.document.display_list(page) {
        return Some(list);
    }
    let hidden = ask.document.hidden_annotations();
    let revision = ask.document.revision(page);
    let list = {
        let document = ask.mupdf.lock().expect("document lock poisoned");
        document
            .load_page(page)
            .and_then(|page| page.display_list_without(&hidden, None))
            .inspect_err(|err| log::warn!("cannot record page {page} for a hover preview: {err}"))
            .ok()
            .map(Arc::new)?
    };
    ask.document
        .keep_display_list(page, revision, Arc::clone(&list));
    Some(list)
}

/// The document's pages for the resolver: text read from MuPDF on this thread, boxes as the canvas lays them out.
struct DocPages<'a> {
    mupdf: &'a SharedMupdf,
    bounds: &'a [PageRect],
    texts: &'a mut HashMap<usize, PageText>,
    select_texts: &'a mut HashMap<usize, Arc<SelectPageText>>,
}

impl Pages for DocPages<'_> {
    fn count(&self) -> usize {
        self.bounds.len()
    }

    fn text(&mut self, page: usize) -> Option<PageText> {
        if page >= self.bounds.len() {
            return None;
        }
        if let Some(text) = self.texts.get(&page) {
            return Some(text.clone());
        }
        let layout = {
            let document = self.mupdf.lock().expect("document lock poisoned");
            document
                .load_page(page)
                .and_then(|p| p.text(None))
                .map(|t| t.layout())
        };
        match layout {
            Ok(layout) => {
                let text = PageText::from_layout(&layout);
                let select_text = Arc::new(SelectPageText::new(layout));
                self.texts.insert(page, text.clone());
                self.select_texts.insert(page, select_text);
                Some(text)
            }
            Err(err) => {
                log::debug!("cannot read page {page}'s text for a hover preview: {err}");
                None
            }
        }
    }

    fn mediabox(&mut self, page: usize) -> Option<RectF> {
        self.bounds
            .get(page)
            .map(|b| RectF::new(b.x0, b.y0, b.width(), b.height()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_covers_all_eight_edges_interior_and_outside() {
        let frame = Rect::new(100.0, 200.0, 300.0, 200.0); // x: 100..400, y: 200..400
        let scale = 1.0;

        // All 4 corners
        assert_eq!(
            hit_test_popover(&frame, 102.0, 202.0, scale),
            PopoverHit::Edge(ResizeEdge::TopLeft)
        );
        assert_eq!(
            hit_test_popover(&frame, 398.0, 202.0, scale),
            PopoverHit::Edge(ResizeEdge::TopRight)
        );
        assert_eq!(
            hit_test_popover(&frame, 102.0, 398.0, scale),
            PopoverHit::Edge(ResizeEdge::BottomLeft)
        );
        assert_eq!(
            hit_test_popover(&frame, 398.0, 398.0, scale),
            PopoverHit::Edge(ResizeEdge::BottomRight)
        );

        // All 4 straight edges (and outer 2 DIP tolerance)
        assert_eq!(
            hit_test_popover(&frame, 250.0, 202.0, scale),
            PopoverHit::Edge(ResizeEdge::Top)
        );
        assert_eq!(
            hit_test_popover(&frame, 250.0, 398.0, scale),
            PopoverHit::Edge(ResizeEdge::Bottom)
        );
        assert_eq!(
            hit_test_popover(&frame, 99.0, 300.0, scale),
            PopoverHit::Edge(ResizeEdge::Left)
        );
        assert_eq!(
            hit_test_popover(&frame, 401.0, 300.0, scale),
            PopoverHit::Edge(ResizeEdge::Right)
        );

        // Interior & strictly outside
        assert_eq!(
            hit_test_popover(&frame, 250.0, 300.0, scale),
            PopoverHit::Interior
        );
        assert_eq!(
            hit_test_popover(&frame, 90.0, 300.0, scale),
            PopoverHit::Outside
        );
        assert_eq!(
            hit_test_popover(&frame, 250.0, 410.0, scale),
            PopoverHit::Outside
        );

        // Cursor mapping for all 8 edges
        assert_eq!(ResizeEdge::Left.cursor(), Cursor::ResizeEw);
        assert_eq!(ResizeEdge::Right.cursor(), Cursor::ResizeEw);
        assert_eq!(ResizeEdge::Top.cursor(), Cursor::ResizeNs);
        assert_eq!(ResizeEdge::Bottom.cursor(), Cursor::ResizeNs);
        assert_eq!(ResizeEdge::TopLeft.cursor(), Cursor::ResizeNwse);
        assert_eq!(ResizeEdge::BottomRight.cursor(), Cursor::ResizeNwse);
        assert_eq!(ResizeEdge::TopRight.cursor(), Cursor::ResizeNesw);
        assert_eq!(ResizeEdge::BottomLeft.cursor(), Cursor::ResizeNesw);
    }

    #[test]
    fn resize_frame_clamps_width_and_height_to_limits() {
        let start = Rect::new(200.0, 200.0, 300.0, 200.0); // x: 200..500, y: 200..400
        let bounds = ResizeBounds {
            min_w: 160.0,
            max_w: 600.0,
            min_h: 100.0,
            max_h: 500.0,
            view_w: 1200.0,
            view_h: 900.0,
            margin: 8.0,
        };

        // Pulling right edge far past max_w clamps to max_w while keeping x0 fixed.
        let wide = resize_frame(start, ResizeEdge::Right, 900.0, 0.0, bounds);
        assert_eq!(wide.x0, 200.0);
        assert_eq!(wide.width(), bounds.max_w);

        // Pulling right edge far left clamps to min_w while keeping x0 fixed.
        let narrow = resize_frame(start, ResizeEdge::Right, -250.0, 0.0, bounds);
        assert_eq!(narrow.x0, 200.0);
        assert_eq!(narrow.width(), bounds.min_w);

        // Pulling left edge far left respects viewport margin and pins x1.
        let left_clamped = resize_frame(start, ResizeEdge::Left, -500.0, 0.0, bounds);
        assert_eq!(left_clamped.x1, 500.0);
        assert_eq!(left_clamped.x0, bounds.margin);

        // Pulling bottom-right corner clamps both axes simultaneously.
        let corner = resize_frame(start, ResizeEdge::BottomRight, -400.0, 800.0, bounds);
        assert_eq!(corner.x0, 200.0);
        assert_eq!(corner.y0, 200.0);
        assert_eq!(corner.width(), bounds.min_w);
        assert_eq!(corner.height(), bounds.max_h);
    }

    #[test]
    fn red_border_frame_geometry_is_exact_0_7pt_across_dpis() {
        assert_eq!(POPOVER_BORDER, 0xFF_3030);

        let at_100 = PopoverFrame::at_scale(1.0);
        assert!((at_100.border_px - (0.7 * 96.0 / 72.0)).abs() < 1e-5);
        assert!((at_100.outer_radius - 6.0).abs() < 1e-5);
        assert!((at_100.inner_radius - (6.0 - at_100.border_px)).abs() < 1e-5);
        assert!(at_100.content_inset >= at_100.border_px + 2.0);

        let at_150 = PopoverFrame::at_scale(1.5);
        assert!((at_150.border_px - 1.4).abs() < 1e-5);
        assert!((at_150.outer_radius - 9.0).abs() < 1e-5);
        assert!((at_150.inner_radius - 7.6).abs() < 1e-5);

        let at_200 = PopoverFrame::at_scale(2.0);
        assert!((at_200.border_px - (0.7 * 192.0 / 72.0)).abs() < 1e-5);
        assert!((at_200.outer_radius - 12.0).abs() < 1e-5);
    }

    #[test]
    fn initial_popover_centers_horizontally_on_document_page_regardless_of_link_x() {
        let page = Rect::new(200.0, 40.0, 800.0, 1000.0); // x: 200..1000, center = 600
        let page_center_x = 0.5 * (page.x0 + page.x1);

        // Hovering near far-left margin of the page (x = 212) still centers popup on the page.
        let left_link = initial_popover_frame(InitialPopoverLayout {
            raw_size: (480.0, 180.0),
            pointer: (212.0, 260.0),
            page_rect: Some(page),
            viewport: (1200.0, 900.0),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            dpi_scale: 1.0,
        });
        assert_eq!(left_link.width(), 480.0);
        assert_eq!(0.5 * (left_link.x0 + left_link.x1), page_center_x);
        assert_eq!(left_link.x0, 360.0);
        assert_eq!(left_link.x1, 840.0);
        // Smart vertical placement: below pointer without covering the hovered link.
        assert!(left_link.y0 >= 260.0 + 15.0);

        // Hovering near far-right margin of the page (x = 988) produces identical horizontal centering.
        let right_link = initial_popover_frame(InitialPopoverLayout {
            raw_size: (480.0, 180.0),
            pointer: (988.0, 820.0),
            page_rect: Some(page),
            viewport: (1200.0, 900.0),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            dpi_scale: 1.0,
        });
        assert_eq!(right_link.x0, left_link.x0);
        assert_eq!(right_link.x1, left_link.x1);
        assert_eq!(0.5 * (right_link.x0 + right_link.x1), page_center_x);
        // Near bottom of viewport: flips above pointer so it does not cover the hovered link.
        assert!(right_link.y1 <= 820.0 - 15.0);

        // Two-page facing spread: centers on whichever page contains the hovered link.
        let right_spread_page = Rect::new(720.0, 40.0, 580.0, 800.0); // x: 720..1300, center = 1010
        let spread = initial_popover_frame(InitialPopoverLayout {
            raw_size: (400.0, 160.0),
            pointer: (1285.0, 300.0),
            page_rect: Some(right_spread_page),
            viewport: (1400.0, 900.0),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            dpi_scale: 1.0,
        });
        assert_eq!(spread.x0, 810.0);
        assert_eq!(spread.x1, 1210.0);
        assert_eq!(0.5 * (spread.x0 + spread.x1), 1010.0);

        // Fallback when page rect is unavailable: centers horizontally on the viewport.
        let fallback = initial_popover_frame(InitialPopoverLayout {
            raw_size: (400.0, 160.0),
            pointer: (60.0, 300.0),
            page_rect: None,
            viewport: (1200.0, 900.0),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            dpi_scale: 1.0,
        });
        assert_eq!(fallback.x0, 400.0);
        assert_eq!(fallback.x1, 800.0);
        assert_eq!(0.5 * (fallback.x0 + fallback.x1), 600.0);
    }

    #[test]
    fn initial_popover_width_never_exceeds_90_percent_of_document_page() {
        let page = Rect::new(200.0, 40.0, 800.0, 1000.0); // 90% = 720.0

        // Wide destination crop with default 90% setting is strictly capped at 720px and centered.
        let wide_default = initial_popover_frame(InitialPopoverLayout {
            raw_size: (1100.0, 220.0),
            pointer: (220.0, 300.0),
            page_rect: Some(page),
            viewport: (1200.0, 900.0),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            dpi_scale: 1.0,
        });
        assert!(wide_default.width() <= page.width() * 0.90);
        assert_eq!(wide_default.width(), 720.0);
        assert_eq!(wide_default.x0, 240.0);
        assert_eq!(wide_default.x1, 960.0);

        // Even when >90% (100% or 150%) is requested, initial popup NEVER exceeds 90%.
        for requested in [95.0_f32, 100.0, 150.0] {
            let capped = initial_popover_frame(InitialPopoverLayout {
                raw_size: (1100.0, 220.0),
                pointer: (950.0, 300.0),
                page_rect: Some(page),
                viewport: (1200.0, 900.0),
                max_width_pct: requested,
                dpi_scale: 1.0,
            });
            assert!(
                capped.width() <= page.width() * 0.90,
                "requested {requested}% produced width {} > 90% of {}",
                capped.width(),
                page.width()
            );
            assert_eq!(capped.width(), 720.0);
        }

        // Fractional 90% limit (795 * 0.90 = 715.5) floors to 715px so rounding never exceeds 90%.
        let odd_page = Rect::new(100.0, 40.0, 795.0, 1000.0);
        let odd_frame = initial_popover_frame(InitialPopoverLayout {
            raw_size: (900.0, 200.0),
            pointer: (150.0, 250.0),
            page_rect: Some(odd_page),
            viewport: (1200.0, 900.0),
            max_width_pct: 100.0,
            dpi_scale: 1.0,
        });
        assert!(odd_frame.width() <= odd_page.width() * 0.90);
        assert_eq!(odd_frame.width(), 715.0);

        // Zoomed-in page wider than viewport is also capped at <= 90% of viewport width.
        let zoomed_page = Rect::new(-400.0, 0.0, 1800.0, 2200.0);
        let zoomed_frame = initial_popover_frame(InitialPopoverLayout {
            raw_size: (1600.0, 200.0),
            pointer: (200.0, 250.0),
            page_rect: Some(zoomed_page),
            viewport: (1000.0, 800.0),
            max_width_pct: 90.0,
            dpi_scale: 1.0,
        });
        assert!(zoomed_frame.width() <= 1000.0 * 0.90);
        assert_eq!(zoomed_frame.width(), 900.0);
        assert!(zoomed_frame.x0 >= VIEWPORT_MARGIN);
        assert!(zoomed_frame.x1 <= 1000.0 - VIEWPORT_MARGIN);
    }

    #[test]
    fn manual_mouse_resize_can_expand_popover_beyond_90_percent_and_reopen_resets() {
        let page = Rect::new(200.0, 40.0, 800.0, 1000.0); // 90% = 720.0
        let view_w = 1200.0;
        let view_h = 900.0;

        // Opens centered at the 90% initial cap (x: 240..960, width = 720).
        let initial = initial_popover_frame(InitialPopoverLayout {
            raw_size: (1000.0, 220.0),
            pointer: (250.0, 250.0),
            page_rect: Some(page),
            viewport: (view_w, view_h),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            dpi_scale: 1.0,
        });
        assert_eq!(initial.width(), 720.0);

        // Dragging the right edge with the mouse expands past 90% (and even past 100% of page width)
        // up to the viewport margin.
        let bounds = manual_resize_bounds(view_w, view_h, 1.0);
        let expanded_right = resize_frame(initial, ResizeEdge::Right, 220.0, 0.0, bounds);
        assert!(expanded_right.width() > page.width() * 0.90);
        assert_eq!(expanded_right.x0, 240.0);
        assert_eq!(expanded_right.x1, 1180.0);
        assert_eq!(expanded_right.width(), 940.0);

        // Dragging the left edge further expands up to the full viewport width minus margins.
        let expanded_both = resize_frame(expanded_right, ResizeEdge::Left, -500.0, 0.0, bounds);
        assert_eq!(expanded_both.x0, VIEWPORT_MARGIN);
        assert_eq!(expanded_both.x1, 1180.0);
        assert_eq!(expanded_both.width(), 1172.0);
        assert!(expanded_both.width() <= view_w - 2.0 * VIEWPORT_MARGIN);

        // Reopening a fresh popup resets cleanly back to centered and <= 90%.
        let reopened = initial_popover_frame(InitialPopoverLayout {
            raw_size: (1000.0, 220.0),
            pointer: (950.0, 250.0),
            page_rect: Some(page),
            viewport: (view_w, view_h),
            max_width_pct: DEFAULT_MAX_WIDTH_PCT,
            dpi_scale: 1.0,
        });
        assert_eq!(reopened.width(), 720.0);
        assert_eq!(reopened.x0, 240.0);
        assert_eq!(reopened.x1, 960.0);
    }

    /// Minimal test host recording emitted events and drawn highlight quads for popover tests.
    struct PopoverTestHost {
        size: (f32, f32),
        wake_tx: mpsc::Sender<()>,
        events: std::cell::RefCell<Vec<(String, nsh_core::JsonValue)>>,
        highlights: Vec<(Vec<ScreenQuad>, u32, Wash)>,
    }

    impl PopoverTestHost {
        fn new(width: f32, height: f32) -> (Self, mpsc::Receiver<()>) {
            let (wake_tx, wake_rx) = mpsc::channel();
            (
                Self {
                    size: (width, height),
                    wake_tx,
                    events: std::cell::RefCell::new(Vec::new()),
                    highlights: Vec::new(),
                },
                wake_rx,
            )
        }

        fn take_events(&self) -> Vec<(String, nsh_core::JsonValue)> {
            std::mem::take(&mut *self.events.borrow_mut())
        }
    }

    impl Host for PopoverTestHost {
        type Image = ();
        type Error = &'static str;

        fn size(&self) -> (f32, f32) {
            self.size
        }

        fn invalidate(&self) {}

        fn emit(&self, name: &str, data: nsh_core::JsonValue) {
            self.events.borrow_mut().push((name.to_owned(), data));
        }

        fn waker(&self) -> crate::page::host::Wake {
            let tx = self.wake_tx.clone();
            Box::new(move || {
                let _ = tx.send(());
            })
        }

        fn upload(&mut self, pixmap: &Pixmap) -> Option<(Self::Image, usize)> {
            Some(((), (pixmap.width() * pixmap.height() * 4) as usize))
        }

        fn begin(&mut self, _width: f32, _height: f32) -> Result<(), Self::Error> {
            self.highlights.clear();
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
            quads: &[ScreenQuad],
            rgb: u32,
            wash: Wash,
        ) -> Result<(), Self::Error> {
            self.highlights.push((quads.to_vec(), rgb, wash));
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

        fn polyline(
            &mut self,
            _points: &[crate::page::host::InkPixel],
            _rgb: u32,
        ) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    /// Builds a synthetic horizontal `SelectPageText` with fixed-width 10 pt glyphs starting at
    /// `(origin_x, origin_y)` with 12 pt line height and 18 pt line spacing.
    fn synthetic_page_text(lines: &[&str], origin_x: f32, origin_y: f32) -> SelectPageText {
        use ecclesia_mupdf::{Quad as PageQuad, TextBlock, TextChar, TextLayout, TextLine};

        let mut chars = Vec::new();
        let mut text_lines = Vec::new();
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for (line_idx, text) in lines.iter().enumerate() {
            let start = chars.len();
            let y0 = origin_y + line_idx as f32 * 18.0;
            let y1 = y0 + 12.0;
            for (col, ch) in text.chars().enumerate() {
                let x0 = origin_x + col as f32 * 10.0;
                let x1 = x0 + 10.0;
                min_x = min_x.min(x0);
                max_x = max_x.max(x1);
                min_y = min_y.min(y0);
                max_y = max_y.max(y1);
                chars.push(TextChar {
                    c: ch,
                    quad: PageQuad {
                        ul: PagePoint { x: x0, y: y0 },
                        ur: PagePoint { x: x1, y: y0 },
                        ll: PagePoint { x: x0, y: y1 },
                        lr: PagePoint { x: x1, y: y1 },
                    },
                    size: 12.0,
                });
            }
            let end = chars.len();
            let line_x1 = origin_x + text.chars().count() as f32 * 10.0;
            text_lines.push(TextLine {
                bbox: PageRect {
                    x0: origin_x,
                    y0,
                    x1: line_x1,
                    y1,
                },
                dir: PagePoint { x: 1.0, y: 0.0 },
                vertical: false,
                joined: false,
                block: 0,
                chars: start..end,
            });
        }
        let block = TextBlock {
            bbox: PageRect {
                x0: min_x,
                y0: min_y,
                x1: max_x,
                y1: max_y,
            },
            lines: 0..text_lines.len(),
        };
        SelectPageText::new(TextLayout {
            blocks: vec![block],
            lines: text_lines,
            chars,
        })
    }

    fn test_canvas(
        width: f32,
        height: f32,
        dpi_scale: f32,
        pages: usize,
    ) -> (PageCanvas<PopoverTestHost>, mpsc::Receiver<()>) {
        use crate::layout::{Layout, PageSize, Spec};

        let (host, wake_rx) = PopoverTestHost::new(width, height);
        let ppp = (96.0 * dpi_scale) / 72.0;
        let mut canvas = PageCanvas::new(host, ppp);
        let page_rect = PageRect {
            x0: 0.0,
            y0: 0.0,
            x1: 600.0,
            y1: 800.0,
        };
        canvas.bounds = vec![page_rect; pages];
        canvas.layout = Layout::new(
            &vec![
                PageSize {
                    width: 600.0,
                    height: 800.0,
                };
                pages
            ],
            Spec::default(),
        );
        canvas.viewport.resize(width, height, &canvas.layout);
        canvas.viewport.set_zoom(1.0, &canvas.layout);
        (canvas, wake_rx)
    }

    fn install_test_popover(
        canvas: &mut PageCanvas<PopoverTestHost>,
        page: usize,
        region: PageRect,
        frame: Rect,
        base_zoom: f32,
        user_zoom: f32,
        text: SelectPageText,
    ) {
        let zoom = base_zoom * user_zoom;
        let slice_w = region.width() * zoom;
        let slice_h = region.height() * zoom;
        let mut texts = HashMap::new();
        texts.insert(page, Arc::new(text));
        canvas.refhover.shown = Some(Popover {
            slices: vec![PopoverSlice {
                image: (),
                width: slice_w,
                height: slice_h,
                page,
                region,
                revision: 0,
            }],
            frame,
            target: (
                page,
                PagePoint {
                    x: region.x0,
                    y: region.y0,
                },
            ),
            visible: canvas.viewport.visible(),
            page,
            region,
            continuation: None,
            base_zoom,
            user_zoom,
            page_screen_rect: None,
            user_resized: false,
            texts,
            selection: None,
            pinned: false,
        });
    }

    #[test]
    fn screen_to_page_round_trip_single_and_two_slice_across_dpi_and_zoom() {
        for dpi_scale in [1.0_f32, 1.5, 2.0] {
            let border_geom = PopoverFrame::at_scale(dpi_scale);
            for user_zoom in [0.75_f32, 1.0, 1.5, 2.0] {
                let base_zoom = 1.25 * dpi_scale;
                let zoom = base_zoom * user_zoom;

                // Single-slice popover.
                let r0 = PageRect {
                    x0: 50.0,
                    y0: 120.0,
                    x1: 300.0,
                    y1: 220.0,
                };
                let slice0 = SliceMetrics {
                    width: r0.width() * zoom,
                    height: r0.height() * zoom,
                    page: 4,
                    region: r0,
                };
                let frame1 = Rect::new(
                    100.0,
                    80.0,
                    slice0.width + 2.0 * border_geom.content_inset,
                    slice0.height + 2.0 * border_geom.content_inset,
                );
                let layouts1 = layout_popover_slices(frame1, border_geom, &[slice0]);
                assert_eq!(layouts1.len(), 1);
                let probe = PagePoint {
                    x: 173.5,
                    y: 164.25,
                };
                let (sx, sy) = layouts1[0].page_to_screen(probe);
                let (got_page, got_pt) =
                    screen_to_page_strict(&layouts1, sx, sy).expect("point inside slice 0");
                assert_eq!(got_page, 4);
                assert!((got_pt.x - probe.x).abs() < 1e-3);
                assert!((got_pt.y - probe.y).abs() < 1e-3);

                // Two-slice popover (e.g. rolled over onto page + 1 or continuation column).
                let r1 = PageRect {
                    x0: 320.0,
                    y0: 40.0,
                    x1: 560.0,
                    y1: 110.0,
                };
                let slice1 = SliceMetrics {
                    width: r1.width() * zoom,
                    height: r1.height() * zoom,
                    page: 5,
                    region: r1,
                };
                let frame2 = Rect::new(
                    60.0,
                    50.0,
                    slice0.width.max(slice1.width) + 2.0 * border_geom.content_inset,
                    slice0.height + slice1.height + 2.0 * border_geom.content_inset,
                );
                let layouts2 = layout_popover_slices(frame2, border_geom, &[slice0, slice1]);
                assert_eq!(layouts2.len(), 2);
                assert!((layouts2[1].dest.y0 - (layouts2[0].dest.y0 + slice0.height)).abs() < 1e-3);

                let probe_second = PagePoint { x: 412.0, y: 78.5 };
                let (sx2, sy2) = layouts2[1].page_to_screen(probe_second);
                let (got_page2, got_pt2) =
                    screen_to_page_strict(&layouts2, sx2, sy2).expect("point inside slice 1");
                assert_eq!(got_page2, 5);
                assert!((got_pt2.x - probe_second.x).abs() < 1e-3);
                assert!((got_pt2.y - probe_second.y).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn click_vs_drag_disambiguates_navigation_selection_and_pinning() {
        let (mut canvas, _wake_rx) = test_canvas(1200.0, 900.0, 1.0, 6);
        canvas.set_external_markbar(true);
        let border_geom = PopoverFrame::at_scale(1.0);
        let region = PageRect {
            x0: 40.0,
            y0: 100.0,
            x1: 340.0,
            y1: 200.0,
        };
        let frame = Rect::new(
            100.0,
            100.0,
            region.width() + 2.0 * border_geom.content_inset,
            region.height() + 2.0 * border_geom.content_inset,
        );
        let limits = ClickLimits {
            time: 500,
            width: 4,
            height: 4,
        };

        // 1. Plain short click (< 4px) with no active selection jumps to target page 3.
        install_test_popover(
            &mut canvas,
            3,
            region,
            frame,
            1.0,
            1.0,
            synthetic_page_text(&["Alpha Beta Gamma"], 60.0, 120.0),
        );
        assert_eq!(canvas.viewport.current_page(&canvas.layout), Some(0));
        let start_x = (frame.x0 + border_geom.content_inset + 25.0) as i32;
        let start_y = (frame.y0 + border_geom.content_inset + 26.0) as i32;
        // Over text -> I-beam cursor (`Cursor::Text`); over empty margin -> `Cursor::Hand`.
        assert_eq!(
            canvas.popover_cursor_at(start_x, start_y),
            Some(Cursor::Text)
        );
        assert_eq!(
            canvas.popover_cursor_at(
                (frame.x0 + border_geom.content_inset + 260.0) as i32,
                (frame.y0 + border_geom.content_inset + 80.0) as i32,
            ),
            Some(Cursor::Hand)
        );
        assert!(canvas.mouse_down(start_x, start_y, 100, limits));
        canvas.mouse_moved(Some((start_x + 2, start_y + 1)));
        assert!(canvas.mouse_up(start_x + 2, start_y + 1));
        assert!(
            canvas.refhover.shown.is_none(),
            "short click dismisses popover"
        );
        assert_eq!(
            canvas.viewport.current_page(&canvas.layout),
            Some(3),
            "short click navigates to preview target page"
        );

        // 2. Dragging >= 4px across text selects text, pins popover, does NOT navigate, and emits selectionPopup.
        canvas.go_to_page(0);
        let _ = canvas.host().take_events();
        install_test_popover(
            &mut canvas,
            3,
            region,
            frame,
            1.0,
            1.0,
            synthetic_page_text(&["Alpha Beta Gamma"], 60.0, 120.0),
        );
        let drag_x0 = (frame.x0 + border_geom.content_inset + 20.0) as i32; // x=60 ('A')
        let drag_y = (frame.y0 + border_geom.content_inset + 26.0) as i32; // y=126 (line 0)
        let drag_x1 = (frame.x0 + border_geom.content_inset + 120.0) as i32; // x=160 (after "Alpha Beta")
        assert!(canvas.mouse_down(drag_x0, drag_y, 1000, limits));
        canvas.mouse_moved(Some((drag_x1, drag_y)));
        assert!(canvas.mouse_up(drag_x1, drag_y));
        assert!(canvas.refhover.shown.is_some(), "drag keeps popover open");
        assert!(
            canvas.is_popover_pinned(),
            "selection pins popover against linger dismiss"
        );
        assert_eq!(
            canvas.viewport.current_page(&canvas.layout),
            Some(0),
            "drag must NOT navigate main viewport away"
        );
        assert_eq!(
            canvas.popover_selected_text().as_deref(),
            Some("Alpha Beta")
        );
        let events = canvas.host().take_events();
        assert!(
            events.iter().any(|(name, data)| name == "selectionPopup"
                && data.get("visible").and_then(|v| v.as_bool()) == Some(true)),
            "finalizing popover text selection must open the floating selection popup"
        );

        // Moving pointer off the popover while selection is active does NOT trigger dismiss.
        let gen_before = canvas.refhover.generation;
        canvas.hover_moved(None, None);
        assert_eq!(canvas.refhover.generation, gen_before);
        assert!(canvas.refhover.shown.is_some());

        // 3. Plain single click inside popover while selection is active clears selection WITHOUT jumping.
        assert!(canvas.mouse_down(drag_x0 + 10, drag_y, 2000, limits));
        assert!(canvas.mouse_up(drag_x0 + 10, drag_y));
        assert!(
            canvas.refhover.shown.is_some(),
            "clearing selection keeps popover open"
        );
        assert!(!canvas.has_popover_selection());
        assert_eq!(canvas.viewport.current_page(&canvas.layout), Some(0));

        // 4. Re-select by drag, then double-click a word ("Beta") using a full down->up->down->up sequence.
        assert!(canvas.mouse_down(drag_x0, drag_y, 3000, limits));
        canvas.mouse_moved(Some((drag_x1, drag_y)));
        assert!(canvas.mouse_up(drag_x1, drag_y));
        assert!(canvas.has_popover_selection());
        let word_x = (frame.x0 + border_geom.content_inset + 95.0) as i32; // x=135 ('e' in "Beta")
        assert!(canvas.mouse_down(word_x, drag_y, 4000, limits));
        assert!(canvas.mouse_up(word_x, drag_y));
        assert!(canvas.refhover.shown.is_some());
        assert!(canvas.mouse_down(word_x, drag_y, 4150, limits));
        assert!(canvas.mouse_up(word_x, drag_y));
        assert_eq!(canvas.popover_selected_text().as_deref(), Some("Beta"));
        assert!(canvas.refhover.shown.is_some());

        // 5. Escape (`leave_modes`) cleanly clears selection and dismisses popover.
        canvas.leave_modes();
        assert!(canvas.refhover.shown.is_none());
        assert!(!canvas.has_popover_selection());
    }

    #[test]
    fn popover_selection_clamps_quads_and_copy_takes_priority_over_background_selection() {
        let (mut canvas, _wake_rx) = test_canvas(1200.0, 900.0, 1.0, 5);
        let border_geom = PopoverFrame::at_scale(1.0);
        // Crop region narrower than line 0 (x=50..350) and ending at y=130 so line 1 (y=133..145) is off-slice.
        let region = PageRect {
            x0: 80.0,
            y0: 100.0,
            x1: 200.0,
            y1: 130.0,
        };
        let frame = Rect::new(
            120.0,
            120.0,
            region.width() + 2.0 * border_geom.content_inset,
            region.height() + 2.0 * border_geom.content_inset,
        );
        // Line 0 spans x=50..350 at y=115..127; line 1 lies below region at y=133..145.
        let text = synthetic_page_text(
            &["Reference citation entry text!", "Off-slice second line"],
            50.0,
            115.0,
        );
        let slice_text_len = text.len();
        install_test_popover(&mut canvas, 4, region, frame, 1.0, 1.0, text);

        // Select the entire text in the popover (including parts extending outside the cropped slice).
        canvas.refhover.shown.as_mut().expect("popover").selection = Some(Selection {
            anchor: TextPos { page: 4, index: 0 },
            focus: TextPos {
                page: 4,
                index: slice_text_len,
            },
            granularity: Granularity::Char,
        });

        let quads = canvas.popover_selection_quads();
        assert_eq!(
            quads.len(),
            1,
            "only line 0 intersects the slice; off-slice line 1 must be excluded"
        );
        let content_x0 = frame.x0 + border_geom.content_inset;
        let content_x1 = frame.x1 - border_geom.content_inset;
        let content_y0 = frame.y0 + border_geom.content_inset;
        let content_y1 = frame.y1 - border_geom.content_inset;
        for quad in &quads {
            for &(qx, qy) in quad {
                assert!(qx >= content_x0 - 1e-4 && qx <= content_x1 + 1e-4);
                assert!(qy >= content_y0 - 1e-4 && qy <= content_y1 + 1e-4);
            }
        }

        // Background page has a stale selection on page 0; Ctrl+C (`copy`) MUST prioritize the popover.
        canvas.selection = Some(Selection {
            anchor: TextPos { page: 0, index: 0 },
            focus: TextPos { page: 0, index: 5 },
            granularity: Granularity::Char,
        });
        let expected = canvas.popover_selected_text().expect("popover text");
        assert!(expected.contains("Reference citation entry text!"));
        assert_eq!(canvas.selected_text().as_deref(), Some(expected.as_str()));
        let _ = canvas.host().take_events();
        canvas.copy();
        let events = canvas.host().take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "copy");
        assert_eq!(
            events[0].1.get("text").and_then(|v| v.as_str()),
            Some(expected.as_str())
        );
        // Copying keeps the popover open and usable.
        assert!(canvas.refhover.shown.is_some());
        assert!(canvas.has_popover_selection());
    }

    #[test]
    fn popover_quad_clamping_excludes_off_slice_lines_and_keeps_two_slices_separate() {
        let border_geom = PopoverFrame::at_scale(1.0);
        let s0 = SliceMetrics {
            width: 150.0,
            height: 40.0,
            page: 2,
            region: PageRect {
                x0: 50.0,
                y0: 100.0,
                x1: 200.0,
                y1: 140.0,
            },
        };
        let s1 = SliceMetrics {
            width: 150.0,
            height: 40.0,
            page: 2,
            region: PageRect {
                x0: 300.0,
                y0: 60.0,
                x1: 450.0,
                y1: 100.0,
            },
        };
        let frame = Rect::new(
            100.0,
            100.0,
            150.0 + 2.0 * border_geom.content_inset,
            80.0 + 2.0 * border_geom.content_inset,
        );
        let layouts = layout_popover_slices(frame, border_geom, &[s0, s1]);
        assert_eq!(layouts.len(), 2);

        // Quad in column 1 overhanging left & right margins clips cleanly to slice 0 and misses slice 1.
        let col1_quad = ecclesia_mupdf::Quad {
            ul: PagePoint { x: 20.0, y: 110.0 },
            ur: PagePoint { x: 240.0, y: 110.0 },
            ll: PagePoint { x: 20.0, y: 122.0 },
            lr: PagePoint { x: 240.0, y: 122.0 },
        };
        let clipped0 = clip_quad_to_slice(&layouts[0], &col1_quad).expect("clips into slice 0");
        assert!((clipped0[0].0 - layouts[0].dest.x0).abs() < 1e-4);
        assert!((clipped0[1].0 - layouts[0].dest.x1).abs() < 1e-4);
        assert!(clip_quad_to_slice(&layouts[1], &col1_quad).is_none());

        // Quad in column 2 clips cleanly to slice 1 and misses slice 0.
        let col2_quad = ecclesia_mupdf::Quad {
            ul: PagePoint { x: 320.0, y: 70.0 },
            ur: PagePoint { x: 420.0, y: 70.0 },
            ll: PagePoint { x: 320.0, y: 82.0 },
            lr: PagePoint { x: 420.0, y: 82.0 },
        };
        assert!(clip_quad_to_slice(&layouts[0], &col2_quad).is_none());
        let clipped1 = clip_quad_to_slice(&layouts[1], &col2_quad).expect("clips into slice 1");
        for &(qx, qy) in &clipped1 {
            assert!(qx >= layouts[1].dest.x0 && qx <= layouts[1].dest.x1);
            assert!(qy >= layouts[1].dest.y0 && qy <= layouts[1].dest.y1);
        }
    }

    #[test]
    fn popover_highlight_and_annotation_mutation_rerender_in_place_preserving_frame() {
        use std::path::Path;
        use std::time::{SystemTime, UNIX_EPOCH};

        use ecclesia_core::annot::{Annotation, Markup, Shape, Style};
        use ecclesia_core::edit::{Change, Operation};

        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("ecclesia-refhover-hl-{nonce}"));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let pdf_path = temp_dir.join("sample.pdf");
        std::fs::copy(&corpus, &pdf_path).expect("copy corpus pdf");

        let document = Arc::new(Document::open(&pdf_path).expect("open copied pdf"));
        let page_count = {
            let shared = document.mupdf().expect("mupdf");
            let guard = shared.lock().expect("mupdf lock");
            guard.page_count().expect("page count")
        };
        let (mut canvas, wake_rx) = test_canvas(1200.0, 900.0, 1.0, page_count.max(2));
        canvas.document = Some(Arc::clone(&document));
        canvas.set_external_markbar(true);

        let border_geom = PopoverFrame::at_scale(1.0);
        let preview_page = usize::from(page_count > 1);
        let region = PageRect {
            x0: 50.0,
            y0: 80.0,
            x1: 350.0,
            y1: 200.0,
        };
        let original_frame = Rect::new(
            180.0,
            160.0,
            region.width() + 2.0 * border_geom.content_inset,
            region.height() + 2.0 * border_geom.content_inset,
        );
        install_test_popover(
            &mut canvas,
            preview_page,
            region,
            original_frame,
            1.0,
            1.0,
            synthetic_page_text(&["Highlighted reference"], 60.0, 100.0),
        );
        canvas.refhover.shown.as_mut().expect("popover").selection = Some(Selection {
            anchor: TextPos {
                page: preview_page,
                index: 0,
            },
            focus: TextPos {
                page: preview_page,
                index: 11,
            },
            granularity: Granularity::Char,
        });

        // 1. Triggering `markWithColor` emits `markup` targeting `preview_page` (page 1), NOT page 0,
        //    keeps the main viewport on page 0, and pins the open popover.
        let _ = canvas.host().take_events();
        canvas.command(
            "markWithColor",
            &serde_json::json!({
                "kind": "highlight",
                "color": "#fde047",
                "note": false
            }),
        );
        assert_eq!(canvas.viewport.current_page(&canvas.layout), Some(0));
        assert!(canvas.refhover.shown.is_some());
        assert!(canvas.is_popover_pinned());
        let events = canvas.host().take_events();
        let markup_ev = events
            .iter()
            .find(|(name, _)| name == "markup")
            .expect("markup event emitted");
        assert_eq!(
            markup_ev.1["pages"][0]["page"].as_u64(),
            Some(preview_page as u64)
        );
        assert_eq!(
            markup_ev.1["pages"][0]["quote"]["exact"].as_str(),
            Some("Highlighted")
        );

        // 2. Applying the highlight to the Document bumps page 1's revision; `notice_edits` triggers
        //    an in-place re-render that preserves the exact frame geometry and updates slice revision.
        let hl_quad = ecclesia_mupdf::Quad {
            ul: PagePoint { x: 60.0, y: 100.0 },
            ur: PagePoint { x: 170.0, y: 100.0 },
            ll: PagePoint { x: 60.0, y: 112.0 },
            lr: PagePoint { x: 170.0, y: 112.0 },
        };
        let annot = Annotation::new(
            preview_page,
            Shape::Markup(Markup::Highlight, vec![hl_quad]),
            Style {
                color: Some([0.99, 0.88, 0.28]),
                opacity: 0.5,
                ..Style::default()
            },
            "tester",
        );
        document
            .apply(&Operation::new(
                "Highlight".to_owned(),
                vec![Change::CreateAnnotation(annot)],
            ))
            .expect("apply highlight");
        let new_rev = document.revision(preview_page);
        assert!(new_rev > 0);

        canvas.notice_edits();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            if canvas.take_hover() {
                break;
            }
        }
        let popover = canvas.refhover.shown.as_ref().expect("popover stays open");
        assert_eq!(
            popover.frame, original_frame,
            "in-place re-render must preserve frame geometry"
        );
        assert_eq!(popover.page, preview_page);
        assert_eq!(
            popover.slices[0].revision, new_rev,
            "popover slice must re-render at the updated page revision"
        );

        // 3. Reload preservation snapshots & restores the open popover frame without closing it.
        let saved = canvas.take_popover_for_reload();
        assert!(saved.is_some());
        canvas.refhover.forget();
        assert!(canvas.refhover.shown.is_none());
        canvas.restore_popover_after_reload(saved);
        let restored = canvas.refhover.shown.as_ref().expect("popover restored");
        assert_eq!(restored.frame, original_frame);
        assert_eq!(restored.page, preview_page);

        drop(canvas);
        drop(document);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
