//! One canvas's state on its view's thread: its document, layout, viewport and tiles, and drawing a frame
//! (plan §7.2, §7.4), on any platform through its [`Host`].

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::layout::{Axis, Direction, Layout, PageSize};
use crate::page::gestures::Verdict;
use crate::tiles::{self, TileCache, TileKey};
use crate::view::history::Place;
use crate::view::{Effect, View, ViewCommand};
use crate::viewport::{self, Side, Viewport, ZoomMode};
use ecclesia_core::darkmode::{PageColors, PageImages};
use ecclesia_core::document::{self, Document};
use ecclesia_core::formats;
use ecclesia_core::render::{Job, Note, Priority, Recolor};
use ecclesia_core::shared::{pool, registry};
use ecclesia_core::transform::Transform;
use ecclesia_ink::pens::{Blend, Pen};
use ecclesia_ink::predict::predict;
use ecclesia_ink::sample::{Sample, Tilt, Tool};
use ecclesia_ink::session::Session;
use ecclesia_ink::shapes;
use ecclesia_ink::stroke::InkPoint;
use ecclesia_ink::stroke::Stroke;
use ecclesia_mupdf::{
    DeviceRect, DisplayList, Link, PageBox, PagePoint, PageRect, Pixmap, Reflow, ReflowStyle,
    Target, TextLayout,
};
use ecclesia_text::{Granularity, PageText, Selection, TextPos};
use nsh_core::JsonValue;

use crate::page::clicks::{ClickLimits, Clicks};
use crate::page::host::{Host, InkPixel, Quad as ScreenQuad, Wake, Wash, WetInkSpan};
use crate::page::near::Near;
use crate::page::pen_pointer::{
    PaperTone, PenPointerConfig, PenPointerContext, PointerToolKind, draw_pen_pointer,
    pen_pointer_bounds,
};
use crate::page::placement::Placement;
use crate::page::saved::SavedView;

mod access;
mod block_select;
mod draw;
pub(crate) mod ebook_number;
mod erase;
mod find;
mod guides;
mod hscroll;
mod margin;
mod markbar;
mod measure;
mod minimap;
mod present;
mod reading;
mod refhover;
mod select;
mod zoompad;

pub(crate) use markbar::NoteMode;
use refhover::PopoverPress;
pub(crate) use refhover::{
    DEFAULT_DELAY as DEFAULT_HOVER_DELAY, DEFAULT_MAX_WIDTH_PCT as DEFAULT_HOVER_MAX_WIDTH_PCT,
};

/// Behind the pages until the app sets its theme's `page-area` colour.
const BACKGROUND: u32 = 0x2b2d31;
/// A page whose tiles haven't rendered yet, in the document's own colours.
const PAPER: u32 = 0xffffff;
/// Bytes of tile bitmaps kept that are no longer on screen.
const TILE_BUDGET: usize = 64 << 20;
/// Display lists kept for pages this far from the screen.
const LIST_REACH: usize = 8;
/// Of the screen's width, what the Left and Right arrows scroll while the pages are wider than it (R.3).
const SIDE_STEP: f32 = 0.1;
/// How much of a screen "screen down" moves; the rest stays on screen to keep the reader's place.
const SCREEN_STEP: f32 = 0.9;
/// How far ahead of the pen the preview draws (plan §8.2, step 3), in milliseconds: keeps ink
/// glued to the tip at 60–144 Hz without rubber-band overshoot on tight cursive turns.
const PREDICT_MS: f64 = 12.0;
/// The furthest the preview runs ahead of the pen, in pixels, so a sudden stop never overshoots far.
const PREDICT_MAX_PX: f32 = 18.0;
/// How many of the newest samples prediction looks at.
const RECENT_SAMPLES: usize = 8;
/// How far the pen may wander, in pixels, and still be held still (H.10): a hand resting the pen trembles.
const STILL_PX: f32 = 3.0;
/// How closely a finished stroke's curve is followed, in page points (plan §8.2, step 4); the pen says how much it is
/// steadied.
const SMOOTH_TOLERANCE: f32 = 0.1;
/// Quiet period after the last ink stroke before display lists and affected tiles are re-baked,
/// avoiding MuPDF mutex contention during rapid consecutive handwriting strokes.
const INK_BAKE_DEBOUNCE: Duration = Duration::from_millis(350);
/// Set to a folder to record every finished stroke there as a pen session file (plan §16): sessions recorded on a
/// real device become the replay tests' fixtures.
const RECORD_INK: &str = "ECCLESIAPDF_RECORD_INK";
/// Selected text's highlight: a light blue that keeps black text black under it (drawn darkest-wins), or laid over
/// dark paper translucent ([`Wash`]).
const SELECTION: u32 = 0xb4d5fe;
/// Minimum custom zoom percentage supported by [`PageCanvas::set_zoom_percent`].
const MIN_ZOOM_PERCENT: f32 = 10.0;
/// Maximum custom zoom percentage supported by [`PageCanvas::set_zoom_percent`].
const MAX_ZOOM_PERCENT: f32 = 6400.0;
/// Share of the viewport width and height filled by [`PageCanvas::zoom_to_selection`].
const ZOOM_SELECTION_FILL: f32 = 0.85;
/// Synthetic pointer identifier used when routing left-click mouse drags into pen ink capture.
const MOUSE_PEN_ID: u32 = u32::MAX;
/// Synthetic pressure applied to mouse-driven ink strokes in write mode.
const MOUSE_PEN_PRESSURE: f32 = 0.5;

/// The pointer's shape over the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    /// The default arrow.
    Arrow,
    /// Over a link: the hand.
    Hand,
    /// Over text, or selecting it: the I-beam.
    Text,
    /// Middle-click scrolling (R.21): the four-way arrows.
    Pan,
    /// A drawing tool is on (A.8): the crosshair.
    Cross,
    /// Horizontal edge resize (`ew-resize`).
    ResizeEw,
    /// Vertical edge resize (`ns-resize`).
    ResizeNs,
    /// Top-left / bottom-right corner resize (`nwse-resize`).
    ResizeNwse,
    /// Top-right / bottom-left corner resize (`nesw-resize`).
    ResizeNesw,
    /// Writing-mode GPU pen pointer active: hides the OS cursor while the custom pointer renders.
    Hidden,
}

/// Wakes the canvas's thread from a worker thread, once per batch of finished jobs.
struct Waker {
    posted: AtomicBool,
    wake: Wake,
}

impl Waker {
    fn wake(&self) {
        if !self.posted.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }
}

/// A pen sample, in the view's pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenSample {
    /// The pointer it belongs to: a stroke follows one pointer.
    pub id: u32,
    /// Where, in the view's pixels.
    pub x: f32,
    /// Where, in the view's pixels.
    pub y: f32,
    /// 0 to 1; `None` when the pen doesn't say.
    pub pressure: Option<f32>,
    /// How the pen leans; `None` when the pen doesn't say.
    pub tilt: Option<Tilt>,
    /// When the sample was taken, in milliseconds on the platform's input clock; `None` when the platform doesn't
    /// say, and the canvas times it as it arrives.
    pub time: Option<f64>,
    /// Touching the screen.
    pub contact: bool,
    /// The pen's eraser end, or the pen turned over.
    pub eraser: bool,
    /// When the input happened, on the host's clock (0: unknown), for the latency log ([`Host::since_input_ms`]).
    pub input: u64,
}

/// An open document, its pages' sizes and its reading direction.
struct Opened {
    document: Arc<Document>,
    locked: bool,
    bounds: Vec<PageRect>,
    /// True when pages beyond the initial fast-open prefix were seeded with Page 0's size and
    /// should be measured lazily in the background after Page 0 renders.
    bounds_approximate: bool,
    right_to_left: bool,
    /// Each page's label, or `None` when the pages go by number.
    labels: Option<Vec<String>>,
    /// The pages a reflowable book was laid out on (R.28); `None` for fixed pages.
    reflow: Option<Reflow>,
    /// The text size in points used when opening a reflowable or Markdown document.
    reflow_font_size: f32,
    /// The style (document CSS + user CSS/font) applied to a reflowable or Markdown document.
    reflow_style: ReflowStyle,
}

/// A book or Markdown document laid out again (R.28): its new pages, and the page that starts where the reader was.
struct Reflowed {
    /// New reflow dimensions for reflowable books; `None` for fixed-A4 Markdown PDFs.
    reflow: Option<Reflow>,
    font_size: f32,
    style: ReflowStyle,
    bounds: Vec<PageRect>,
    kept: Option<usize>,
}

/// An externally reloaded document's refreshed page metrics and the reader's view to restore.
struct Reloaded {
    locked: bool,
    bounds: Vec<PageRect>,
    labels: Option<Vec<String>>,
    reflow: Option<Reflow>,
    reflow_font_size: f32,
    reflow_style: ReflowStyle,
    saved: Option<SavedView>,
}

/// A background progressive Markdown milestone or final full PDF ready to swap in seamlessly.
struct Upgraded {
    bounds: Vec<PageRect>,
    labels: Option<Vec<String>>,
    generation: u64,
    done: bool,
}

/// A page's display list.
enum List {
    /// Being recorded from the page at this revision.
    Building(Job<DisplayList>, u64),
    /// Recorded from the page at this revision, with its pictures for smart dark mode (listed when a tile first
    /// needs them).
    Ready(Arc<DisplayList>, Arc<PageImages>, u64),
    Failed,
}

/// What a canvas shows and everything it needs to show it, drawn through its platform's `H`.
pub struct PageCanvas<H: Host> {
    host: H,
    waker: Arc<Waker>,
    path: Option<PathBuf>,
    opening: Option<Receiver<document::Result<Opened>>>,
    reloading: Option<Receiver<document::Result<Reloaded>>>,
    upgrading: Option<Receiver<document::Result<Option<Upgraded>>>>,
    upgrade_gen: u64,
    pending_upgrade_view: Option<SavedView>,
    document: Option<Arc<Document>>,
    /// Every page's box (the view's [`PageBox`]) in page points.
    bounds: Vec<PageRect>,
    /// The pages' boxes being read again after the reader chose another box.
    measuring: Option<Receiver<document::Result<Vec<PageRect>>>>,
    view: View,
    layout: Layout,
    viewport: Viewport,
    lists: HashMap<usize, List>,
    tiles: TileCache<Job<Pixmap>, H::Image>,
    /// Finished strokes, each on its page, in page points.
    // shortcut: kept in memory until the document closes; H.1 commits them to the document as one operation each.
    ink: Vec<PageStroke>,
    /// The stroke the pen is drawing.
    pen: Option<PenStroke>,
    /// The erasers (H.5): the chosen one and a pass under way.
    erasers: erase::Erasers,
    /// Which touches count (H.8): none while the pen is about, none too wide for a finger.
    palms: crate::page::gestures::Palms,
    /// How strongly the paper's grain shows over the pages (R.23), 0 for none.
    paper_texture: f32,
    /// The grain, uploaded once it is wanted; dropped with the device.
    grain: Option<H::Image>,
    /// The ruler, protractor or compass on the page (H.11).
    guides: guides::Guides,
    /// The zoom writing pad, while it is on (H.12).
    pad: Option<zoompad::Pad>,
    /// The pen the next stroke draws with (H.2).
    ink_pen: Pen,
    /// Configured writing-mode GPU pen pointer style and size (`penPointer` prop).
    pen_pointer: PenPointerConfig,
    /// Latest pointer coordinates in canvas device pixels while the writing-mode pen pointer is active.
    pen_hover_pos: Option<(f32, f32)>,
    /// Tokens of the points handed to the host's ink trail that it still draws, oldest first.
    trail: Vec<u32>,
    /// The page last reported as the reader's.
    reported_page: Option<usize>,
    /// The view last reported, for the app to save with the tab (R.9).
    reported_view: Option<SavedView>,
    /// The view moved to follow another pane (V.8) since it was last reported: the report says so, so the app
    /// doesn't send it back.
    following: bool,
    /// The links of the pages near the screen (R.7).
    links: Near<Vec<Link>>,
    /// The notes of the pages near the screen, for screen readers (U.2).
    notes: Near<Vec<Note>>,
    /// The text of the pages near the screen and of the selected pages (K.13).
    texts: Near<TextLayout, PageText>,
    /// The selected text.
    selection: Option<Selection>,
    /// The left button is down and dragging the selection's focus.
    selecting: bool,
    /// The mouse is over text, not a link.
    over_text: bool,
    /// The left button's presses, for double and triple clicks.
    clicks: Clicks,
    /// The visible fixed-page transforms last reported to the app for margin cards and nearest-margin callouts (A.11).
    margin: margin::Margin,
    /// A copy is waiting for the text of selected pages that aren't read yet.
    copy_pending: bool,
    /// The link under the mouse, as last reported.
    hovered: Option<Link>,
    /// The link the left button went down on: releasing over it follows it.
    pressed: Option<Link>,
    /// Whether the left button went down on the pages themselves, not on the bar, a popover, the minimap or a link:
    /// releasing it is a press on the page (A.4).
    on_page: bool,
    /// When the document was asked for, until its first page is drawn complete (logged for the open budget, §13.1).
    opened_at: Option<Instant>,
    /// True while trailing pages still hold Page 0's seeded box awaiting deferred background measurement.
    bounds_approximate: bool,
    /// Behind the pages, `0xRRGGBB`.
    background: u32,
    /// The colours the pages are drawn in (R.14); `None`: the document's own.
    page_colors: Option<PageColors>,
    /// The reading ruler, focus mode and auto-scroll (R.19–R.21).
    reading: reading::Reading,
    /// A reflowable book's or Markdown document's text size, in points (R.28).
    font_size: f32,
    /// Text size in points last applied to the currently open reflowable or Markdown document.
    applied_font_size: f32,
    /// Desired styling (document CSS toggle + user CSS/font) for reflowable books and Markdown documents.
    reflow_style: ReflowStyle,
    /// Styling last applied to the currently open reflowable or Markdown document.
    applied_reflow_style: ReflowStyle,
    /// Optional explicit page size `(width_pt, height_pt)` for reflowable books (EPUB, MOBI, FB2,
    /// HTML); `None` fits pages automatically to the window viewport.
    reflow_page_size: Option<(f32, f32)>,
    /// The pages the book shown is laid out on; `None` for fixed pages.
    reflow: Option<Reflow>,
    /// The book being laid out again for a new window size or text size.
    reflowing: Option<Receiver<document::Result<Reflowed>>>,
    /// The size or the text changed again while the book was being laid out.
    reflow_again: bool,
    /// Find in document (F.1).
    finder: find::Finder,
    /// The mini-map (R.17).
    minimap: minimap::MiniMap,
    /// Bottom horizontal scrollbar shown when pages exceed the viewport width.
    hscroll: hscroll::HorizontalScroll,
    /// Per-page ebook page-number overlay settings (`1/n` or `1 of n`).
    ebook_number: ebook_number::EbookPageNumberConfig,
    /// Citation and equation hover (R.25).
    refhover: refhover::RefHover<H::Image>,
    /// The markup bar under selected text (A.1).
    markbar: markbar::MarkBar,
    /// Rectangular block selection mode, active drag, and finalized regions.
    block_select: block_select::BlockSelectState,
    /// The drawing tool and the shape being drawn (A.8).
    drawing: draw::Drawing,
    /// The annotations the app has selected (A.13), and a drag on them.
    selected: select::Selected,
    /// Write mode (mouse left-drag routes into pen ink capture on desktop).
    write_mode: bool,
    /// Snap shape vertices and preview grid to 12 pt intervals (`snapToGrid` prop).
    snap_to_grid: bool,
    /// Recognize held freehand ink strokes as geometric shapes (`autoShapes` prop, default true).
    auto_shapes: bool,
    /// Tracks whether `"press"` was already emitted for the current active writing session.
    press_active: Cell<bool>,
    /// Monotonic identifier assigned to each ink stroke for GPU geometry/wet-ink caching.
    next_stroke_id: u64,
    /// Reference epoch used for lock-free debounce deadlines shared with the ink-bake timer thread.
    started_epoch: Instant,
    /// Accumulated page-local layout-point dirty rectangles of committed ink strokes awaiting tile bake.
    ink_bake_dirty: HashMap<usize, crate::Rect>,
    /// Pages whose display-list/tile re-bake has been deferred until the ink debounce timer expires.
    deferred_ink_pages: HashSet<usize>,
    /// Number of ink commits emitted by this canvas whose `document.edits()` bump is still expected.
    pending_ink_commits: usize,
    /// Deadline at which deferred ink tile bakes should flush; `None` when idle.
    ink_bake_deadline: Option<Instant>,
    /// Target deadline in milliseconds since `started_epoch` (`0` = cancelled/idle).
    ink_bake_deadline_ms: Arc<AtomicU64>,
    /// True while a single lightweight timer thread is waiting to wake the canvas at `ink_bake_deadline_ms`.
    ink_bake_timer_armed: Arc<AtomicBool>,
    /// Whether a mouse-driven ink or eraser stroke is currently in progress.
    mouse_ink_active: bool,
    /// Placement mode active (sticky note, text box, typewriter, callout, stamp): clicks place directly on page.
    placing: bool,
    /// Sticky text markup tool applied immediately on drag-selection release.
    sticky_markup: Option<markbar::Tool>,
    /// Interactive distance measurement mode and active drag.
    measure: measure::Measure,
    /// Presentation tools, whiteboard, curtain, blank screen, and CAD blueprint state.
    present: present::PresentState,
    /// The document's edit count the pages were drawn at: an edit draws the pages it changed again (A.1).
    edits: u64,
}

/// A stroke on a page, in that page's points: it stays on the page through any layout, zoom or rotation.
struct PageStroke {
    stroke_id: u64,
    page: usize,
    stroke: Stroke,
    with: Pen,
    /// Set once the app's edit incremented the document revision; the overlay stays drawn until
    /// all visible tiles for `page` are fresh so ink never vanishes or blinks on pen-up.
    committed: bool,
}

/// A stroke being drawn, the pointer drawing it, and how long its samples took to reach the screen.
struct PenStroke {
    stroke_id: u64,
    id: u32,
    page: usize,
    stroke: Stroke,
    /// The pen it draws with, as chosen when it started.
    with: Pen,
    latency: Latency,
    /// When it started, to time samples the platform doesn't.
    started: std::time::Instant,
    /// The newest samples in the view's pixels, for prediction.
    recent: Vec<Sample>,
    /// Predicted tip drawn on the previous frame (device pixels), so partial invalidation erases it cleanly.
    last_ahead: Option<(f32, f32)>,
    /// When the pen last moved (a little more than a hand's tremor): held still long enough before it lifts, the
    /// stroke becomes the shape it was meant to be (H.10).
    last_moved: std::time::Instant,
    /// Written in the zoom pad (H.12): its samples land in the pad's box on the page.
    in_pad: bool,
}

/// Input-to-present times of one stroke's frames, in milliseconds: from the newest sample's time stamp to the frame
/// being handed to the display. The frame shows on the next refresh after that, which this doesn't see.
#[derive(Debug, Default)]
struct Latency {
    frames: u32,
    total: f64,
    worst: f64,
}

impl Latency {
    /// Adds a frame whose newest sample happened `ms` milliseconds ago (`None`: unknown, not counted).
    fn add(&mut self, ms: Option<f64>) {
        let Some(ms) = ms else {
            return;
        };
        self.frames += 1;
        self.total += ms;
        self.worst = self.worst.max(ms);
    }
}

impl<H: Host> PageCanvas<H> {
    /// A canvas drawing through `host`, on a screen of `pixels_per_point` (device pixels to a page point at 100 %).
    pub fn new(host: H, pixels_per_point: f32) -> Self {
        Self {
            waker: Arc::new(Waker {
                posted: AtomicBool::new(false),
                wake: host.waker(),
            }),
            host,
            path: None,
            opening: None,
            reloading: None,
            upgrading: None,
            upgrade_gen: 0,
            pending_upgrade_view: None,
            document: None,
            bounds: Vec::new(),
            measuring: None,
            view: View::default(),
            layout: Layout::default(),
            viewport: Viewport::new(pixels_per_point),
            lists: HashMap::new(),
            tiles: TileCache::new(TILE_BUDGET),
            ink: Vec::new(),
            pen: None,
            ink_pen: Pen::default(),
            pen_pointer: PenPointerConfig::default(),
            pen_hover_pos: None,
            erasers: erase::Erasers::default(),
            palms: crate::page::gestures::Palms::default(),
            paper_texture: 0.0,
            grain: None,
            guides: guides::Guides::default(),
            pad: None,
            trail: Vec::new(),
            reported_page: None,
            reported_view: None,
            following: false,
            links: Near::new("links"),
            notes: Near::new("notes"),
            texts: Near::new("text"),
            selection: None,
            selecting: false,
            over_text: false,
            clicks: Clicks::default(),
            margin: margin::Margin::default(),
            copy_pending: false,
            hovered: None,
            pressed: None,
            on_page: false,
            opened_at: None,
            bounds_approximate: false,
            background: BACKGROUND,
            page_colors: None,
            reading: reading::Reading::default(),
            font_size: formats::DEFAULT_FONT_SIZE,
            applied_font_size: formats::DEFAULT_FONT_SIZE,
            reflow_style: ReflowStyle::default(),
            applied_reflow_style: ReflowStyle::default(),
            reflow_page_size: None,
            reflow: None,
            reflowing: None,
            reflow_again: false,
            finder: find::Finder::default(),
            minimap: minimap::MiniMap::default(),
            hscroll: hscroll::HorizontalScroll::default(),
            ebook_number: ebook_number::EbookPageNumberConfig::default(),
            refhover: refhover::RefHover::default(),
            markbar: markbar::MarkBar::default(),
            block_select: block_select::BlockSelectState::default(),
            drawing: draw::Drawing::default(),
            selected: select::Selected::default(),
            write_mode: false,
            snap_to_grid: false,
            auto_shapes: true,
            press_active: Cell::new(false),
            next_stroke_id: 0,
            started_epoch: Instant::now(),
            ink_bake_dirty: HashMap::new(),
            deferred_ink_pages: HashSet::new(),
            pending_ink_commits: 0,
            ink_bake_deadline: None,
            ink_bake_deadline_ms: Arc::new(AtomicU64::new(0)),
            ink_bake_timer_armed: Arc::new(AtomicBool::new(false)),
            mouse_ink_active: false,
            placing: false,
            sticky_markup: None,
            measure: measure::Measure::default(),
            present: present::PresentState::default(),
            edits: 0,
        }
    }

    /// Shows the document at `path` (`None`: nothing). It opens on a background thread.
    pub fn open(&mut self, path: Option<&Path>) {
        if self.path.as_deref() == path {
            return;
        }
        self.path = path.map(Path::to_path_buf);
        self.close();
        let Some(path) = self.path.clone() else {
            self.invalidate();
            return;
        };
        let page_box = self.view.page_box;
        let reflow = self.reflow_size();
        let reflow_style = self.reflow_style.clone();
        self.opening = self.in_background("open-document", move || {
            open_document(&path, page_box, reflow, reflow_style)
        });
        self.opened_at = self.opening.is_some().then(Instant::now);
    }

    /// The pages a reflowable book is laid out on in this window, at the reader's text size (R.28).
    fn reflow_size(&self) -> Reflow {
        if let Some((width_pt, height_pt)) = self.reflow_page_size {
            return formats::reflow_pages_fixed(width_pt, height_pt, self.font_size);
        }
        let (mut width, mut height) = self.viewport_size();
        let ppp = self.viewport.pixels_per_point();
        // Before the first `draw`/`resize` delivers real window bounds, use a realistic desktop
        // viewport fallback instead of 0×0 (which would otherwise clamp to tiny 168×144 pt pages
        // and force a slow 2nd full-book reflow on open).
        if width < 1.0 || height < 1.0 {
            width = 900.0 * ppp;
            height = 700.0 * ppp;
        }
        // The layout keeps a gap round the pages; the book's pages fill what is left.
        let gaps = 2.0 * crate::layout::GAP;
        formats::reflow_pages(width / ppp - gaps, height / ppp - gaps, self.font_size)
    }

    /// Sets an explicit page size in PDF points for reflowable books (`None`: fit window).
    pub fn set_reflow_page_size(&mut self, size_pt: Option<(f32, f32)>) {
        let normalized = size_pt
            .filter(|(w, h)| w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0)
            .map(|(w, h)| {
                (
                    w.clamp(formats::REFLOW_PAGE_MIN_PT, formats::REFLOW_PAGE_MAX_PT),
                    h.clamp(formats::REFLOW_PAGE_MIN_PT, formats::REFLOW_PAGE_MAX_PT),
                )
            });
        if self.reflow_page_size == normalized {
            return;
        }
        self.reflow_page_size = normalized;
        self.reflow();
    }

    /// The reader's text size for books, in points (`None`: the default).
    pub fn set_reflow_font_size(&mut self, points: Option<f32>) {
        let range = formats::FONT_SIZES;
        let points = points.unwrap_or(formats::DEFAULT_FONT_SIZE);
        self.font_size = points.clamp(*range.start(), *range.end());
        self.reflow();
    }

    /// The reader's custom CSS and document-CSS preference for reflowable books (EPUB, FB2, MOBI, HTML, Markdown).
    pub fn set_reflow_style(&mut self, style: ReflowStyle) {
        if self.reflow_style == style {
            return;
        }
        self.reflow_style = style;
        self.reflow();
    }

    /// Whether the currently open path is a Markdown document rendered onto fixed A4 PDF pages.
    fn is_markdown(&self) -> bool {
        self.document.as_ref().is_some_and(|doc| !doc.is_editable())
            && self
                .path
                .as_deref()
                .is_some_and(ecclesia_core::markdown_pdf::is_markdown_path)
    }

    /// Lays a reflowable book out again for the window, text size, and stylesheet, or re-renders an open fixed-A4
    /// Markdown document when its font size or stylesheet changes, on a background thread, keeping the reader's
    /// place. Fixed non-Markdown pages, and documents already laid out so, are left alone; a change while a layout
    /// runs waits for it.
    fn reflow(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        if document.is_locked() {
            return;
        }
        let is_markdown = self.reflow.is_none() && self.is_markdown();
        if self.reflow.is_none() && !is_markdown {
            return;
        }
        if self.reflowing.is_some() {
            self.reflow_again = true;
            return;
        }
        let target = self.reflow_size();
        let target_style = self.reflow_style.clone();
        if let Some(current) = self.reflow {
            if target == current && target_style == self.applied_reflow_style {
                return;
            }
        } else if (self.font_size - self.applied_font_size).abs() <= f32::EPSILON
            && target_style == self.applied_reflow_style
        {
            return;
        }
        self.measuring = None;
        self.bounds_approximate = false;
        self.upgrading = None;
        self.upgrade_gen = 0;
        self.pending_upgrade_view = None;
        let keep = self.viewport.current_page(&self.layout);
        let page_box = self.view.page_box;
        let next_reflow = (!is_markdown).then_some(target);
        self.reflowing = self.in_background("reflow", move || {
            let kept = document.reflow_with_style(target, &target_style, keep)?;
            let mupdf = document.mupdf()?;
            let bounds = page_boxes(&mupdf.lock().expect("document lock poisoned"), page_box)?;
            Ok(Reflowed {
                reflow: next_reflow,
                font_size: target.font_size,
                style: target_style,
                bounds,
                kept,
            })
        });
    }

    /// Runs `work` on a thread of its own and wakes the canvas when it is done; `None` (logged) if the system can't
    /// start the thread.
    fn in_background<T: Send + 'static>(
        &self,
        name: &str,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<Receiver<T>> {
        let (sender, receiver) = mpsc::channel();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                // Fails only if the canvas closed, and then no one wants the result.
                let _ = sender.send(work());
                waker.wake();
            });
        match spawned {
            Ok(_) => Some(receiver),
            Err(err) => {
                log::error!("cannot start the {name} thread: {err}");
                None
            }
        }
    }

    /// Tells the app the reader pressed on the pages (`press`), so the keyboard goes to them: a window of its own,
    /// the canvas never takes the app's keyboard focus. While actively writing or erasing on an already-focused canvas,
    /// avoids emitting redundant `press` JSON on every consecutive stroke touch-down.
    pub fn pressed(&self) {
        if (self.write_mode || self.erasing_chosen()) && self.press_active.get() {
            return;
        }
        self.press_active.set(true);
        self.emit("press", JsonValue::Null);
    }

    /// A pen touched the canvas (`penContact`), wherever it landed.
    /// Skipped while a drawing tool (shapes or coordinate graphs) or the laser pointer is active
    /// so a hardware stylus does not auto-switch out of those tools.
    pub fn pen_contact(&self) {
        if self.present.tool == Some(present::PresentTool::Laser) || self.is_drawing_tool() {
            return;
        }
        self.emit("penContact", JsonValue::Null);
    }

    /// Tells the app something happened, through the host.
    fn emit(&self, name: &str, data: JsonValue) {
        self.host.emit(name, data);
    }

    /// The platform's side of the canvas.
    pub fn host(&self) -> &H {
        &self.host
    }

    /// The platform's side of the canvas, to change.
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Reports the document's pages (`pages`: `{count, labels, sizes, defaultSize}`, labels `null`
    /// when the pages go by number; `sizes` omitted with `defaultSize: [w, h]` when uniform or
    /// above [`MAX_PER_PAGE_EVENT_SIZES`] so 100k-1M page PDFs stay O(1) over the event bridge),
    /// and that no page is reported yet.
    fn report_pages(&mut self, labels: Option<Vec<String>>) {
        self.reported_page = None;
        let labels = labels.map_or(JsonValue::Null, |labels| labels.into());
        let pages = self.layout.pages();
        let count = pages.len();
        let first_size = pages
            .first()
            .map(|page| [page.x1 - page.x0, page.y1 - page.y0]);
        let uniform = first_size.is_some_and(|[w0, h0]| {
            pages.iter().all(|page| {
                ((page.x1 - page.x0) - w0).abs() <= 0.01 && ((page.y1 - page.y0) - h0).abs() <= 0.01
            })
        });
        let (sizes_json, default_size_json) = if count == 0 {
            (serde_json::json!([]), JsonValue::Null)
        } else if uniform || count > MAX_PER_PAGE_EVENT_SIZES {
            (JsonValue::Null, serde_json::json!(first_size))
        } else {
            let sizes: Vec<[f32; 2]> = pages
                .iter()
                .map(|page| [page.x1 - page.x0, page.y1 - page.y0])
                .collect();
            (serde_json::json!(sizes), serde_json::json!(first_size))
        };
        self.emit(
            "pages",
            serde_json::json!({
                "count": count,
                "labels": labels,
                "sizes": sizes_json,
                "defaultSize": default_size_json,
            }),
        );
    }

    /// Reports the view (the place, zoom, layout and rotation) when it changed, for the app to save with the tab.
    fn report_view(&mut self) {
        if self.pending_upgrade_view.is_some() {
            return;
        }
        let Some(place) = self.place() else {
            return;
        };
        let view = SavedView {
            place,
            spec: self.view.spec,
            rotation: self.view.rotation,
        };
        if self.reported_view != Some(view) {
            self.reported_view = Some(view);
            let mut json = view.to_json();
            json["effectiveZoom"] = (self.viewport.zoom() * 100.0).into();
            json["follow"] = self.following.into();
            self.emit("view", json);
        }
        self.following = false;
    }

    /// Shows `anchor` to follow another pane (V.8), at `zoom` when there is one: no jump, so nothing goes on the
    /// history, and the next view report says it followed.
    pub fn follow_pane(&mut self, anchor: viewport::Anchor, zoom: Option<(ZoomMode, f32)>) {
        if anchor.page >= self.layout.len() {
            return;
        }
        self.clear_laser_strokes();
        self.reset_hover_for_view_change();
        if self.reflow.is_some() {
            self.viewport.scroll_to_page(anchor.page, &self.layout);
        } else {
            match zoom {
                Some((ZoomMode::Custom, zoom)) => self.viewport.set_zoom(zoom, &self.layout),
                Some((mode, _)) => self.viewport.fit(mode, &self.layout),
                None => {}
            }
            self.viewport.relayout(Some(anchor), &self.layout);
        }
        self.following = true;
        self.sync_margin();
        self.invalidate();
    }

    /// Shows a saved view (R.9): its layout and rotation, then its zoom and place. A book keeps the zoom it is laid
    /// out for and goes to the page.
    // shortcut: a book's page number points at other text when the window or the text size differ from when it was
    // saved; save a MuPDF bookmark instead when readers notice.
    pub(crate) fn set_view(&mut self, saved: SavedView) {
        let page = saved.place.anchor.page;
        if page >= self.layout.len() {
            if self.upgrading.is_some()
                || self
                    .document
                    .as_ref()
                    .is_some_and(|d| d.needs_markdown_upgrade_sync(self.upgrade_gen))
            {
                self.pending_upgrade_view = Some(saved);
                return;
            }
            log::warn!("page canvas: no page {page} to show");
            return;
        }
        self.pending_upgrade_view = None;
        self.clear_laser_strokes();
        self.reset_hover_for_view_change();
        if self.reflow.is_some() {
            self.viewport.scroll_to_page(page, &self.layout);
            self.invalidate();
            return;
        }
        if self.view.rotation != saved.rotation {
            self.tiles.clear();
        }
        self.view.spec = saved.spec;
        self.view.rotation = saved.rotation;
        self.view.resized(self.viewport.width());
        self.layout = Layout::new(&self.shown_sizes(), self.view.spec);
        self.go_to_place(saved.place);
    }

    /// Reports the reader's page when it changed.
    fn report_page(&mut self) {
        if self.pending_upgrade_view.is_some() {
            return;
        }
        let page = self.viewport.current_page(&self.layout);
        if page != self.reported_page {
            self.reported_page = page;
            if let Some(index) = page {
                self.emit("page", serde_json::json!({ "index": index }));
            }
        }
    }

    /// Jumps to `point` on page `page` (B.6), at `zoom` when there is one (1 is 100 %), else in the reader's zoom,
    /// remembering where the reader was (R.8).
    pub fn go_to_point(&mut self, page: usize, point: PagePoint, zoom: Option<f32>) {
        self.clear_laser_strokes();
        if let Some(zoom) = zoom {
            self.viewport.set_zoom(zoom, &self.layout);
        }
        self.jump(Target {
            page,
            point: Some(point),
        });
    }

    /// Jumps to page `index` (R.6), remembering where the reader was (R.8).
    pub fn go_to_page(&mut self, index: usize) {
        self.clear_laser_strokes();
        self.jump(Target {
            page: index,
            point: None,
        });
    }

    /// Jumps to `target` (go to page, a link), remembering where the reader was (R.8).
    fn jump(&mut self, target: Target) {
        if target.page >= self.layout.len() {
            if self.upgrading.is_some()
                || self
                    .document
                    .as_ref()
                    .is_some_and(|d| d.needs_markdown_upgrade_sync(self.upgrade_gen))
            {
                self.pending_upgrade_view = Some(SavedView {
                    place: Place {
                        anchor: viewport::Anchor {
                            page: target.page,
                            across: 0.0,
                            down: 0.0,
                        },
                        mode: self.viewport.zoom_mode(),
                        zoom: self.viewport.zoom(),
                    },
                    spec: self.view.spec,
                    rotation: self.view.rotation,
                });
                return;
            }
            log::warn!("page canvas: no page {}", target.page);
            return;
        }
        self.pending_upgrade_view = None;
        self.reset_hover_for_view_change();
        if let Some(here) = self.place() {
            self.view.history.jumped_from(here);
        }
        let placement =
            Placement::of_page(&self.layout, &self.bounds, self.view.rotation, target.page);
        match target.point.zip(placement) {
            Some((point, placement)) => {
                let (x, y) = placement.to_layout(point);
                self.viewport
                    .scroll_to_point(target.page, x, y, &self.layout);
            }
            None => self.viewport.scroll_to_page(target.page, &self.layout),
        }
        self.sync_margin();
        self.invalidate();
    }

    /// A Ctrl+click (Command on a Mac) or middle-click at client pixel (`x`, `y`) (V.9). Over a link to a place in
    /// this document, the app hears where it goes (`openElsewhere`: `{page, x, y}`, the point in page points when the
    /// link names one) to show it in another pane, and this pane stays where it is; over any other link, it is
    /// followed as a click would. Returns whether a link was there: then the press does nothing else.
    pub fn open_elsewhere(&mut self, x: i32, y: i32) -> bool {
        let Some(link) = self.link_at(x, y).cloned() else {
            return false;
        };
        match link.target {
            Some(target) => {
                let mut data = serde_json::json!({ "page": target.page });
                if let Some(point) = target.point {
                    data["x"] = point.x.into();
                    data["y"] = point.y.into();
                }
                self.emit("openElsewhere", data);
            }
            None => self.follow(&link),
        }
        true
    }

    /// The page under client pixel (`x`, `y`) and the point on it there, in page points.
    fn page_point(&self, x: i32, y: i32) -> Option<(usize, PagePoint)> {
        let (x, y) = self.viewport.to_layout_point(x as f32, y as f32);
        let page = self.layout.page_at(x, y)?;
        let placement = Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page)?;
        Some((page, placement.to_page(x, y)))
    }

    /// The link (and its 0-based page index) at client pixel (`x`, `y`), if there is one there
    /// and its page's links are read: the last one MuPDF read, which is drawn on top.
    fn link_with_page_at(&self, x: i32, y: i32) -> Option<(usize, &Link)> {
        let (page, point) = self.page_point(x, y)?;
        let link = self.links.get(page)?.iter().rev().find(|link| {
            let r = &link.rect;
            (r.x0..=r.x1).contains(&point.x) && (r.y0..=r.y1).contains(&point.y)
        })?;
        Some((page, link))
    }

    /// The link at client pixel (`x`, `y`), if there is one there and its page's links are read: the last one MuPDF
    /// read, which is drawn on top.
    fn link_at(&self, x: i32, y: i32) -> Option<&Link> {
        self.link_with_page_at(x, y).map(|(_, link)| link)
    }

    /// Computes logical-DIP `(left, center_x, top_y, bottom_y, view_w, view_h)` anchor bounds
    /// for `link` on `page_index` so the app can anchor a hover popup directly beside the link.
    fn link_hover_anchor_dips(
        &self,
        page_index: usize,
        link: &Link,
    ) -> Option<(f32, f32, f32, f32, f32, f32)> {
        let s = self.dpi_scale().max(f32::EPSILON);
        let placement =
            Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page_index)?;
        let r = &link.rect;
        let corners = [
            PagePoint { x: r.x0, y: r.y0 },
            PagePoint { x: r.x1, y: r.y0 },
            PagePoint { x: r.x1, y: r.y1 },
            PagePoint { x: r.x0, y: r.y1 },
        ];
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for corner in corners {
            let (lx, ly) = placement.to_layout(corner);
            let (sx, sy) = self.viewport.to_screen_point(lx, ly);
            min_x = min_x.min(sx);
            max_x = max_x.max(sx);
            min_y = min_y.min(sy);
            max_y = max_y.max(sy);
        }
        Some((
            min_x / s,
            ((min_x + max_x) * 0.5) / s,
            min_y / s,
            max_y / s,
            self.viewport.width() / s,
            self.viewport.height() / s,
        ))
    }

    /// Where in the text client pixel (`x`, `y`) is, for a selection by `granularity`: a caret when selecting
    /// characters, otherwise the character there. `None` off the pages or before the page's text is read.
    fn text_pos(&self, x: i32, y: i32, granularity: Granularity) -> Option<TextPos> {
        let (page, point) = self.page_point(x, y)?;
        let text = self.texts.get(page)?;
        let index = match granularity {
            Granularity::Char => text.caret(point)?,
            _ => text.nearest_char(point)?,
        };
        Some(TextPos { page, index })
    }

    /// Whether client pixel (`x`, `y`) is over a line of text.
    fn is_over_text(&self, x: i32, y: i32) -> bool {
        self.page_point(x, y).is_some_and(|(page, point)| {
            self.texts
                .get(page)
                .is_some_and(|text| text.is_over_text(point))
        })
    }

    /// Enables or disables write mode (`writeMode` prop): mouse drags draw ink on desktop.
    pub(crate) fn set_write_mode(&mut self, enabled: bool) {
        if self.write_mode != enabled {
            self.write_mode = enabled;
            if enabled {
                self.over_text = false;
                self.clear_link_hover();
                self.hover_moved(None, None);
            } else {
                self.press_active.set(false);
                self.pen_hover_pos = None;
            }
            self.invalidate();
        }
    }

    /// Updates the writing-mode GPU pen pointer style and base size (`penPointer` prop).
    pub fn set_pen_pointer(&mut self, config: PenPointerConfig) {
        let config = PenPointerConfig::new(config.style, config.size_px);
        if self.pen_pointer == config {
            return;
        }
        let old_rect = self
            .should_show_pen_pointer()
            .then_some(())
            .and(self.pen_hover_pos)
            .map(|pos| self.pen_pointer_rect(pos));
        self.pen_pointer = config;
        let new_rect = self
            .should_show_pen_pointer()
            .then_some(())
            .and(self.pen_hover_pos)
            .map(|pos| self.pen_pointer_rect(pos));
        if let Some(dirty) = union_opt_rects(old_rect, new_rect) {
            self.host.invalidate_rect(dirty);
        }
    }

    /// Whether the writing-mode ink pen or highlighter is currently armed without a conflicting
    /// tool (panning, erasing, lasso, shapes, block select, measuring, placement, or presentation).
    #[must_use]
    fn is_pen_pointer_armed(&self) -> bool {
        (self.write_mode || self.pen.is_some())
            && self.can_mark()
            && !self.reading.is_panning()
            && !self.erasing_chosen()
            && !self.is_eraser_passing()
            && !self.lasso_on()
            && !self.is_drawing_tool()
            && !self.is_block_selecting()
            && !self.measure_mode_on()
            && !self.placing
            && self.present.tool.is_none()
            && self.present.blank.is_none()
            && self.present.whiteboard.is_none()
    }

    /// Whether canvas device pixel `(x, y)` sits over an interactive canvas chrome overlay
    /// (scrollbars, reference hover popover, or markup bar) that keeps standard OS cursors.
    fn pointer_over_canvas_chrome(&self, x: f32, y: f32) -> bool {
        let (ix, iy) = (x.round() as i32, y.round() as i32);
        self.over_minimap(ix, iy)
            || self.over_hscroll(ix, iy)
            || self.over_popover(ix, iy)
            || self.over_markbar(ix, iy)
    }

    /// Whether the GPU writing-mode pen pointer should be shown (and the OS cursor hidden).
    #[must_use]
    pub(crate) fn should_show_pen_pointer(&self) -> bool {
        self.is_pen_pointer_armed()
            && self
                .pen_hover_pos
                .is_some_and(|(x, y)| !self.pointer_over_canvas_chrome(x, y))
    }

    /// Determines light or dark background contrast polarity at canvas pixel `(x, y)`.
    fn paper_tone_at(&self, x: f32, y: f32) -> PaperTone {
        let rgb = if self
            .page_point(x.round() as i32, y.round() as i32)
            .is_some()
        {
            self.paper()
        } else {
            self.background
        };
        let channels = [
            ((rgb >> 16) & 0xff) as u8,
            ((rgb >> 8) & 0xff) as u8,
            (rgb & 0xff) as u8,
        ];
        if is_dark(channels) {
            PaperTone::Dark
        } else {
            PaperTone::Light
        }
    }

    /// Builds the per-frame [`PenPointerContext`] for drawing or bounding the pen pointer at `pos`.
    fn pen_pointer_context(&self, pos: (f32, f32)) -> PenPointerContext {
        let active_pen = self.pen.as_ref().map_or(self.ink_pen, |pen| pen.with);
        let tool = match active_pen.blend {
            Blend::Multiply => PointerToolKind::Highlighter,
            Blend::Normal => PointerToolKind::Ink,
        };
        PenPointerContext {
            pos,
            config: self.pen_pointer,
            color_rgb: active_pen.color,
            stroke_screen_px: active_pen.curve.max * self.viewport.scale(),
            dpi_scale: self.dpi_scale(),
            tool,
            paper_tone: self.paper_tone_at(pos.0, pos.1),
        }
    }

    /// Returns the conservative device-pixel dirty rectangle for the pen pointer centered at `pos`.
    fn pen_pointer_rect(&self, pos: (f32, f32)) -> crate::Rect {
        pen_pointer_bounds(self.pen_pointer_context(pos))
    }

    /// Updates `pen_hover_pos` and invalidates only the padded union of the old and new pointer
    /// bounding rectangles for zero-lag partial redraws.
    fn update_pen_hover_pos(&mut self, next: Option<(f32, f32)>) {
        let next = next.filter(|(x, y)| x.is_finite() && y.is_finite());
        if self.pen_hover_pos == next {
            return;
        }
        let old_rect = self.pen_hover_pos.map(|pos| self.pen_pointer_rect(pos));
        self.pen_hover_pos = next;
        let new_rect = next.map(|pos| self.pen_pointer_rect(pos));
        if let Some(dirty) = union_opt_rects(old_rect, new_rect) {
            self.host.invalidate_rect(dirty);
        }
    }

    /// Clears `pen_hover_pos` and invalidates its last drawn area so no ghost pointer remains.
    fn clear_pen_hover_pos(&mut self) {
        self.update_pen_hover_pos(None);
    }

    /// Clears `pen_hover_pos` when a tool/prop change disarms the writing-mode pen pointer.
    pub(crate) fn clear_pen_hover_if_disarmed(&mut self) {
        if !self.is_pen_pointer_armed() {
            self.clear_pen_hover_pos();
        }
    }

    /// Renders the GPU pen pointer on top of wet ink and reading aids when active.
    fn draw_pen_pointer(&mut self) -> Result<(), H::Error> {
        if !self.should_show_pen_pointer() {
            return Ok(());
        }
        let Some(pos) = self.pen_hover_pos else {
            return Ok(());
        };
        let ctx = self.pen_pointer_context(pos);
        draw_pen_pointer(&mut self.host, ctx)
    }

    /// Enables or disables 12 pt alignment grid snapping (`snapToGrid` prop).
    pub(crate) fn set_snap_to_grid(&mut self, enabled: bool) {
        if self.snap_to_grid != enabled {
            self.snap_to_grid = enabled;
            self.invalidate();
        }
    }

    /// Enables or disables freehand hold-to-shape recognition (`autoShapes` prop).
    pub(crate) fn set_auto_shapes(&mut self, enabled: bool) {
        self.auto_shapes = enabled;
    }

    /// Enables or disables click-to-place mode (`placing` prop) so clicks bypass link/text hit-testing.
    pub(crate) fn set_placing(&mut self, enabled: bool) {
        if self.placing != enabled {
            self.placing = enabled;
            self.invalidate();
        }
    }

    /// Sets or clears sticky text markup mode (`stickyMarkup` prop).
    pub(crate) fn set_sticky_markup(&mut self, kind: Option<&str>) {
        self.sticky_markup = kind.and_then(markbar::Tool::parse_sticky);
    }

    /// Builds a synthetic [`PenSample`] from client-pixel mouse coordinates (sub-pixel precision) for desktop write mode.
    fn mouse_pen_sample(&self, x: f32, y: f32, contact: bool) -> PenSample {
        PenSample {
            id: MOUSE_PEN_ID,
            x,
            y,
            pressure: Some(MOUSE_PEN_PRESSURE),
            tilt: None,
            time: None,
            contact,
            eraser: false,
            input: 0,
        }
    }

    /// Whether an active ink or eraser stroke is in progress (enables the low-latency paint fast path).
    #[must_use]
    pub(crate) fn is_active_inking(&self) -> bool {
        self.pen.is_some() || self.is_eraser_passing()
    }

    /// True while rapid ink commits are awaiting their debounced background display-list/tile re-bake.
    #[must_use]
    pub(crate) fn ink_bake_pending(&self) -> bool {
        self.ink_bake_deadline.is_some()
    }

    /// True when the debounced ink-bake deadline has elapsed and the user is not mid-stroke.
    fn is_ink_bake_due(&self) -> bool {
        !self.is_active_inking()
            && self
                .ink_bake_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Cancels any pending debounced ink bake state and clears host wet-ink buffers.
    fn cancel_ink_bake(&mut self) {
        self.ink_bake_deadline = None;
        self.ink_bake_deadline_ms.store(0, Ordering::SeqCst);
        self.ink_bake_dirty.clear();
        self.deferred_ink_pages.clear();
        self.pending_ink_commits = 0;
        self.host.wet_ink_clear();
    }

    /// Computes the ceiling millisecond offset of `deadline` from `started_epoch` (at least `1`)
    /// so the background timer thread never wakes strictly before `deadline`.
    fn ink_bake_target_ms(&self, deadline: Instant) -> u64 {
        let dur = deadline.saturating_duration_since(self.started_epoch);
        let target_ms = dur.as_nanos().div_ceil(1_000_000);
        u64::try_from(target_ms).unwrap_or(u64::MAX).max(1)
    }

    /// Arms (or updates) the single lightweight debounce thread to wake at or after `deadline`.
    /// Returns `false` if spawning the timer thread fails.
    fn arm_ink_bake_timer(&self, deadline: Instant) -> bool {
        let target_ms = self.ink_bake_target_ms(deadline);
        self.ink_bake_deadline_ms.store(target_ms, Ordering::SeqCst);
        if self
            .ink_bake_timer_armed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return true;
        }
        let epoch = self.started_epoch;
        let deadline_ms = Arc::clone(&self.ink_bake_deadline_ms);
        let armed = Arc::clone(&self.ink_bake_timer_armed);
        let waker = Arc::clone(&self.waker);
        if std::thread::Builder::new()
            .name("ink-bake-debounce".into())
            .spawn(move || {
                loop {
                    let target = deadline_ms.load(Ordering::SeqCst);
                    if target == 0 {
                        armed.store(false, Ordering::SeqCst);
                        if deadline_ms.load(Ordering::SeqCst) != 0
                            && armed
                                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                                .is_ok()
                        {
                            continue;
                        }
                        return;
                    }
                    let now_ms = u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
                    if now_ms >= target {
                        armed.store(false, Ordering::SeqCst);
                        let latest = deadline_ms.load(Ordering::SeqCst);
                        if latest != 0 && latest <= now_ms {
                            waker.wake();
                        } else if latest > now_ms
                            && armed
                                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                                .is_ok()
                        {
                            continue;
                        }
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(target - now_ms));
                }
            })
            .is_err()
        {
            self.ink_bake_timer_armed.store(false, Ordering::Release);
            return false;
        }
        true
    }

    /// Schedules (or pushes forward) the debounced background ink tile bake by [`INK_BAKE_DEBOUNCE`].
    fn schedule_ink_bake(&mut self) {
        let now = Instant::now();
        let deadline = now + INK_BAKE_DEBOUNCE;
        self.ink_bake_deadline = Some(deadline);
        if !self.arm_ink_bake_timer(deadline) {
            // Fall back to immediate flush on next paint if thread spawn fails.
            self.ink_bake_deadline = Some(now);
            self.waker.wake();
            self.invalidate();
        }
    }

    /// Ensures any already-pending debounced ink bake will fire once active inking ends.
    fn ensure_ink_bake_armed(&mut self) {
        if self.is_active_inking() {
            return;
        }
        let Some(deadline) = self.ink_bake_deadline else {
            return;
        };
        if Instant::now() >= deadline {
            self.waker.wake();
            self.invalidate();
        } else if !self.ink_bake_timer_armed.load(Ordering::Acquire)
            && !self.arm_ink_bake_timer(deadline)
        {
            self.ink_bake_deadline = Some(Instant::now());
            self.waker.wake();
            self.invalidate();
        }
    }

    /// Computes the page-local layout-point bounding box of `points` on `page`, padded by stroke
    /// width plus anti-aliasing margin, for bounding-box tile invalidation.
    fn stroke_page_local_rect(&self, page: usize, points: &[InkPoint]) -> Option<crate::Rect> {
        let placement = Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page)?;
        let page_rect = self.layout.page(page)?;
        let mut x0 = f32::INFINITY;
        let mut y0 = f32::INFINITY;
        let mut x1 = f32::NEG_INFINITY;
        let mut y1 = f32::NEG_INFINITY;
        let mut max_width = 0.0_f32;
        for p in points {
            let (lx, ly) = placement.to_layout(PagePoint { x: p.x, y: p.y });
            let px = lx - page_rect.x0;
            let py = ly - page_rect.y0;
            x0 = x0.min(px);
            y0 = y0.min(py);
            x1 = x1.max(px);
            y1 = y1.max(py);
            max_width = max_width.max(p.width);
        }
        if !x0.is_finite() || !y0.is_finite() {
            return None;
        }
        let pad = max_width * 0.5 + 4.0;
        Some(crate::Rect {
            x0: (x0 - pad).max(0.0),
            y0: (y0 - pad).max(0.0),
            x1: (x1 + pad).min(page_rect.width()),
            y1: (y1 + pad).min(page_rect.height()),
        })
    }

    /// Clears any active text selection and notifies the host when it changed.
    fn clear_text_selection(&mut self) {
        self.selecting = false;
        self.markbar.caret = None;
        self.markbar.pending = None;
        self.markbar.pending_icon = None;
        if self.selection.take().is_some() {
            self.clear_external_popup();
            self.host.selection_changed();
            self.invalidate();
        }
    }

    /// Whether the current active tool wants a crosshair cursor.
    fn uses_crosshair_cursor(&self) -> bool {
        self.is_drawing_tool()
            || self.is_block_selecting()
            || self.lasso_on()
            || self.measure_mode_on()
            || self.placing
            || self.write_mode
            || self.erasing_chosen()
            || self.present.uses_crosshair()
    }

    /// The pointer's shape where the mouse is.
    pub fn cursor(&self) -> Cursor {
        if self.reading.is_panning() {
            Cursor::Pan
        } else if let Some(cursor) = self.popover_cursor() {
            cursor
        } else if self.should_show_pen_pointer() || self.should_show_laser_cursor() {
            Cursor::Hidden
        } else if self.uses_crosshair_cursor() {
            Cursor::Cross
        } else if let Some(cursor) = self.selected_cursor() {
            cursor
        } else if self.selecting || (self.over_text && self.hovered.is_none()) {
            Cursor::Text
        } else if self.hovered.is_some() {
            Cursor::Hand
        } else {
            Cursor::Arrow
        }
    }

    /// The pointer's shape at client pixel (`x`, `y`), checking live popover and selection resize edges first.
    pub fn cursor_at(&self, x: i32, y: i32) -> Cursor {
        if self.reading.is_panning() {
            Cursor::Pan
        } else if self.over_minimap(x, y) || self.over_hscroll(x, y) {
            Cursor::Arrow
        } else if let Some(cursor) = self.popover_cursor_at(x, y) {
            cursor
        } else if (self.is_pen_pointer_armed() || self.is_laser_cursor_armed())
            && !self.over_markbar(x, y)
        {
            Cursor::Hidden
        } else if self.uses_crosshair_cursor() {
            Cursor::Cross
        } else if let Some(cursor) = self.selected_cursor_at(x, y) {
            cursor
        } else {
            self.cursor()
        }
    }

    /// The mouse moved to sub-pixel client coordinates `(x, y)`, or left the canvas (`None`).
    /// Preserves full floating-point precision for pen ink capture and GPU pen pointer tracking,
    /// falling through to [`Self::mouse_moved`] for all non-ink interactions.
    pub fn mouse_moved_f32(&mut self, at: Option<(f32, f32)>) {
        if self.mouse_ink_active {
            if let Some((x, y)) = at {
                let sample = self.mouse_pen_sample(x, y, true);
                self.pen_moved(std::slice::from_ref(&sample));
            } else {
                self.clear_pen_hover_pos();
            }
            return;
        }
        self.mouse_moved_inner(at.map(|(x, y)| (x.round() as i32, y.round() as i32)), at);
    }

    /// The left button went down at sub-pixel client coordinates `(x, y)` (see [`Self::mouse_down`]).
    pub fn mouse_down_f32(&mut self, x: f32, y: f32, time: u32, limits: ClickLimits) -> bool {
        let (ix, iy) = (x.round() as i32, y.round() as i32);
        self.mouse_down_inner(ix, iy, x, y, time, limits)
    }

    /// The left button came up at sub-pixel client coordinates `(x, y)` (see [`Self::mouse_up`]).
    pub fn mouse_up_f32(&mut self, x: f32, y: f32) -> bool {
        if self.present_up_f32(x, y) {
            return true;
        }
        if self.mouse_ink_active {
            self.mouse_ink_active = false;
            let sample = self.mouse_pen_sample(x, y, true);
            self.pen_moved(std::slice::from_ref(&sample));
            self.pen_up();
            return true;
        }
        self.mouse_up(x.round() as i32, y.round() as i32)
    }

    /// The mouse moved to client pixel (`x`, `y`), or left the canvas (`None`). While selecting, the selection
    /// follows it. Otherwise tells the app when the link under it changes (`linkHover`: `{uri, page}`, page `null`
    /// for a link out of the document; `null` for no link).
    pub fn mouse_moved(&mut self, at: Option<(i32, i32)>) {
        self.mouse_moved_inner(at, at.map(|(x, y)| (x as f32, y as f32)));
    }

    fn mouse_moved_inner(&mut self, at: Option<(i32, i32)>, exact: Option<(f32, f32)>) {
        if at.is_none() {
            self.press_active.set(false);
            self.clear_pen_hover_pos();
            self.minimap_hover(None);
            self.hscroll_hover(None);
        }
        if self.present_mouse_moved(at, exact) {
            self.clear_pen_hover_pos();
            return;
        }
        if self.mouse_ink_active {
            if let Some((x, y)) = exact {
                let sample = self.mouse_pen_sample(x, y, true);
                self.pen_moved(std::slice::from_ref(&sample));
            }
            return;
        }
        self.reading_mouse(at);
        if self.popover_moved(at)
            || self.guide_moved(at)
            || self.draw_moved(at)
            || self.measure_moved(at)
            || self.select_moved(at)
            || self.block_select_moved(at)
        {
            self.clear_pen_hover_pos();
            return;
        }
        self.markbar_hover(at);
        self.minimap_hover(at);
        self.hscroll_hover(at);
        if let Some((x, y)) = at
            && (self.minimap_drag(y)
                || self.hscroll_drag(x)
                || self.over_minimap(x, y)
                || self.over_hscroll(x, y)
                || self.over_popover(x, y)
                || self.over_markbar(x, y))
        {
            // Over the mini-map (R.17), a hover preview (R.25) or the markup bar (A.1): no text or link under the
            // pointer, and keep the OS cursor instead of the GPU pen pointer.
            self.clear_pen_hover_pos();
            self.hover_moved(at, None);
            self.over_text = false;
            self.clear_link_hover();
            return;
        }
        if self.selecting {
            // shortcut: the selection stops at the screen's edge; dragging past it doesn't scroll yet.
            self.clear_pen_hover_pos();
            let Some(selection) = self.selection else {
                return;
            };
            let focus = at.and_then(|(x, y)| self.text_pos(x, y, selection.granularity));
            if let Some(focus) = focus.filter(|&focus| focus != selection.focus) {
                self.selection = Some(Selection { focus, ..selection });
                self.invalidate();
            }
            return;
        }
        if self.is_pen_pointer_armed() {
            self.update_pen_hover_pos(exact);
        } else {
            self.clear_pen_hover_pos();
        }
        if self.write_mode
            || self.erasing_chosen()
            || self.is_drawing_tool()
            || self.present.tool == Some(present::PresentTool::Laser)
        {
            self.hover_moved(at, None);
            self.over_text = false;
            self.clear_link_hover();
            return;
        }
        self.update_text_and_link_hover(at);
    }

    /// Updates text-cursor hover, link hover, and reference preview hover for client pixel `at`.
    fn update_text_and_link_hover(&mut self, at: Option<(i32, i32)>) {
        self.over_text = at.is_some_and(|(x, y)| self.is_over_text(x, y));
        let hit = at.and_then(|(x, y)| {
            self.link_with_page_at(x, y)
                .map(|(page_idx, link)| (page_idx, link.clone()))
        });
        let link = hit.as_ref().map(|(_, link)| link.clone());
        self.hover_moved(at, link.as_ref());
        if link == self.hovered {
            return;
        }
        let data = hit.as_ref().map_or(JsonValue::Null, |(page_idx, link)| {
            let page = link.target.map(|target| target.page);
            let mut payload = serde_json::json!({ "uri": link.uri, "page": page });
            if let (Some((left, x, top_y, bottom_y, view_w, view_h)), Some(obj)) = (
                self.link_hover_anchor_dips(*page_idx, link),
                payload.as_object_mut(),
            ) {
                obj.insert("left".to_owned(), serde_json::json!(left));
                obj.insert("x".to_owned(), serde_json::json!(x));
                obj.insert("topY".to_owned(), serde_json::json!(top_y));
                obj.insert("bottomY".to_owned(), serde_json::json!(bottom_y));
                obj.insert("viewW".to_owned(), serde_json::json!(view_w));
                obj.insert("viewH".to_owned(), serde_json::json!(view_h));
            }
            payload
        });
        self.hovered = link;
        self.emit("linkHover", data);
    }

    /// Re-evaluates text, link, and reference hover at the resting pointer position once newly
    /// visible pages' links or text finish loading (e.g. after `Ctrl+7`/`Ctrl+8` layout switches).
    fn refresh_hover_at_pointer(&mut self) {
        let Some((mx, my)) = self.reading.mouse_pos() else {
            return;
        };
        if self.selecting
            || self.mouse_ink_active
            || self.is_active_inking()
            || self.reading.is_panning()
            || self.present.blank.is_some()
            || self.present.tool == Some(present::PresentTool::Laser)
            || self.write_mode
            || self.erasing_chosen()
            || self.is_drawing_tool()
        {
            return;
        }
        let (x, y) = (mx.round() as i32, my.round() as i32);
        if self.over_minimap(x, y)
            || self.over_hscroll(x, y)
            || self.over_popover(x, y)
            || self.over_markbar(x, y)
        {
            return;
        }
        self.update_text_and_link_hover(Some((x, y)));
    }

    /// The left button went down at client pixel (`x`, `y`), at message time `time`. On a link it waits for the
    /// button to come up. On text it starts a selection: by characters, or by words, lines or paragraphs for a
    /// second, third or fourth click. Anywhere else it clears the selection. Returns whether a selection started,
    /// when the window should capture the mouse until the button comes up.
    pub fn mouse_down(&mut self, x: i32, y: i32, time: u32, limits: ClickLimits) -> bool {
        self.mouse_down_inner(x, y, x as f32, y as f32, time, limits)
    }

    fn mouse_down_inner(
        &mut self,
        x: i32,
        y: i32,
        fx: f32,
        fy: f32,
        time: u32,
        limits: ClickLimits,
    ) -> bool {
        self.on_page = false;
        if self.present_down_f32(fx, fy) {
            return true;
        }
        if self.present.blank.is_some() {
            return false;
        }
        if self.markbar_down(x, y) {
            return false;
        }
        match self.popover_down(x, y, time, limits) {
            PopoverPress::Ignored => {}
            PopoverPress::StartedResize | PopoverPress::StartedSelect => return true,
        }
        if self.minimap_down(x, y)
            || self.hscroll_down(x, y)
            || self.guide_down(x, y)
            || self.draw_down(x, y, time, limits)
            || self.measure_down(x, y)
        {
            return true;
        }
        // Snapshot mode intercepts drags before links, text, and selection grips (O.23).
        if self.snapshot_on() {
            if self.marquee_down(x, y) {
                self.clear_text_selection();
                return true;
            }
            return false;
        }
        // Active click-to-place tool intercepts clicks before links and text.
        if self.placing {
            self.clear_text_selection();
            self.pressed = None;
            self.on_page = true;
            return false;
        }
        if self.select_down(x, y) {
            return true;
        }
        // Lasso mode intercepts drags before links and text (H.6).
        if self.lasso_on() {
            if self.marquee_down(x, y) {
                self.clear_text_selection();
                return true;
            }
            return false;
        }
        // Write mode or active eraser routes desktop mouse drags cleanly into pen ink / erase capture.
        if (self.write_mode || self.erasing_chosen()) && !self.is_block_selecting() {
            let sample = self.mouse_pen_sample(fx, fy, true);
            if self.pen_down(&sample) {
                self.mouse_ink_active = true;
                return true;
            }
        }
        let clicks = self.clicks.press(time, x, y, limits);
        self.pressed = self.link_at(x, y).cloned();
        if self.pressed.is_some() {
            return false;
        }
        if self.block_select_down(x, y, clicks) {
            return true;
        }
        let _ = self.clear_block_selection();
        self.on_page = true;
        let granularity = Granularity::from_clicks(clicks);
        let start = (clicks > 1 || self.is_over_text(x, y))
            .then(|| self.text_pos(x, y, granularity))
            .flatten();
        let had = self.selection.is_some();
        if start.is_none() && clicks == 1 && self.marquee_down(x, y) {
            // Away from text, a drag draws a marquee round annotations (A.13); a short one is still a click.
            self.on_page = false;
            self.markbar.caret = None;
            self.markbar.pending = None;
            self.markbar.pending_icon = None;
            self.selection = None;
            if had {
                self.invalidate();
            }
            return true;
        }
        self.markbar.caret = None;
        self.markbar.pending = None;
        self.markbar.pending_icon = None;
        self.selection = start.map(|at| Selection::new(at, granularity));
        self.selecting = start.is_some();
        if had || self.selecting {
            self.invalidate();
        }
        self.selecting
    }

    /// The left button came up at client pixel (`x`, `y`): a selection ends there; over the link it went down on,
    /// the link is followed. A link inside the document jumps; any other goes to the app (`openLink`: `{uri}`),
    /// which decides whether to open it. A plain click that did neither goes to the app as `pagePress` (A.4).
    /// Returns whether a selection ended, when the window lets the mouse go.
    pub fn mouse_up(&mut self, x: i32, y: i32) -> bool {
        if self.present_up_f32(x as f32, y as f32) {
            return true;
        }
        if self.mouse_ink_active {
            self.mouse_ink_active = false;
            let sample = self.mouse_pen_sample(x as f32, y as f32, true);
            self.pen_moved(std::slice::from_ref(&sample));
            self.pen_up();
            return true;
        }
        if self.popover_up(x, y)
            || self.minimap_up()
            || self.hscroll_up()
            || self.guide_up()
            || self.draw_up(x, y)
            || self.measure_up(x, y)
            || self.select_up(x, y)
            || self.block_select_up(x, y)
        {
            return true;
        }
        if self.selecting {
            self.selecting = false;
            if let Some(click) = self.selection.filter(|s| s.is_collapsed()) {
                self.selection = None;
                self.markbar_click(click);
                if self.sticky_markup == Some(markbar::Tool::Insert) {
                    self.use_tool(markbar::Tool::Insert);
                    self.host.selection_changed();
                    return true;
                }
                if std::mem::take(&mut self.on_page) {
                    self.page_press(x, y);
                }
            } else if let Some(tool) = self.sticky_markup
                && self.selection.is_some_and(|s| !s.is_collapsed())
            {
                self.use_tool(tool);
                if self.markbar.pending.is_none() && self.selection.take().is_some() {
                    self.clear_external_popup();
                    self.invalidate();
                }
                self.host.selection_changed();
                return true;
            }
            if self.selection.is_some() {
                self.invalidate();
            }
            self.host.selection_changed();
            return true;
        }
        let Some(pressed) = self.pressed.take() else {
            if std::mem::take(&mut self.on_page) {
                self.page_press(x, y);
            }
            return false;
        };
        if self.link_at(x, y) != Some(&pressed) {
            return false;
        }
        self.follow(&pressed);
        false
    }

    /// Something else took the mouse while a selection was being dragged: the selection stays as it is.
    pub fn capture_lost(&mut self) {
        self.press_active.set(false);
        self.clear_pen_hover_pos();
        self.present_cancel();
        if self.mouse_ink_active {
            self.mouse_ink_active = false;
            self.pen_up();
        }
        self.popover_cancel();
        self.minimap_up();
        self.minimap_hover(None);
        self.hscroll_up();
        self.hscroll_hover(None);
        self.draw_cancel();
        self.measure_cancel();
        self.select_cancel();
        self.block_select_cancel();
        self.selecting = false;
        self.stop_pan();
    }

    /// Returns the active selected text, prioritizing any non-empty Reference Hover Popup
    /// selection over background main-page text or rectangular block selections.
    pub fn selected_text(&self) -> Option<String> {
        if let Some(text) = self.popover_selected_text() {
            return Some(text);
        }
        if let Some(selection) = self.selection.filter(|s| !s.is_collapsed()) {
            if selection.pages().all(|page| self.texts.get(page).is_some()) {
                let text = selection.text(|page| self.texts.get(page));
                if !text.is_empty() {
                    return Some(text);
                }
            }
            return None;
        }
        if self.has_block_selection() {
            let text = self.block_selection_text();
            if !text.is_empty() {
                return Some(text);
            }
        }
        None
    }

    /// Emits `dictionaryLookup` with the currently selected text (or empty string if none) so
    /// `Shift+D` and the selection popup's Dictionary button look up the highlighted word directly.
    pub fn lookup_dictionary(&mut self) {
        let text = self.selected_text().unwrap_or_default();
        self.emit("dictionaryLookup", serde_json::json!({ "text": text }));
    }

    /// Copies the selected text: the canvas sends it to the app (`copy`: `{text}`), which puts it on the clipboard.
    /// An active Reference Hover Popup selection takes priority over any background page selection.
    /// Pages of a main-page selection whose text isn't read yet are waited for.
    pub fn copy(&mut self) {
        if let Some(text) = self.popover_selected_text() {
            if !text.is_empty() {
                self.emit("copy", serde_json::json!({ "text": text }));
            }
            return;
        }
        if self.selection.is_none() && self.has_block_selection() {
            let text = self.block_selection_text();
            if !text.is_empty() {
                self.emit("copy", serde_json::json!({ "text": text }));
            }
            return;
        }
        let Some(selection) = self.selection else {
            return;
        };
        if selection.pages().any(|page| self.texts.get(page).is_none()) {
            // Their reads were started with the last frame, which asked for every selected page.
            self.copy_pending = true;
            return;
        }
        self.copy_pending = false;
        let text = selection.text(|page| self.texts.get(page));
        if !text.is_empty() {
            self.emit("copy", serde_json::json!({ "text": text }));
        }
    }

    /// Selects all the text of the reader's page.
    // shortcut: the reader's page, not the whole document, until K.13's document-wide text index (search, R.18).
    pub fn select_page(&mut self) {
        let Some(page) = self.viewport.current_page(&self.layout) else {
            return;
        };
        let len = {
            let Some(text) = self.texts.get(page).filter(|text| !text.is_empty()) else {
                return;
            };
            text.len()
        };
        self.clear_block_selection();
        self.selection = Some(Selection {
            anchor: TextPos { page, index: 0 },
            focus: TextPos { page, index: len },
            granularity: Granularity::Char,
        });
        self.invalidate();
        self.host.selection_changed();
    }

    /// Tells the app where the reader is, for a new outline entry or bookmark (B.1, B.4, B.6), as `readerPlace`:
    /// `{page, x, y, zoom, title}`, the place in page points. With selected text it is the top of the selection's
    /// first line and `title` is the text; otherwise the top left of what shows of the first page in view, and
    /// `title` is `null`. `zoom` is the reader's (1 is 100 %), `null` while a fit mode sets it.
    pub fn reader_place(&self) {
        let selected = self.popover_reader_place().or_else(|| {
            self.selection
                .filter(|selection| !selection.is_collapsed())
                .and_then(|selection| {
                    let (page, top) = selection.pages().find_map(|page| {
                        let text = self.texts.get(page)?;
                        let range = selection.range_on(page, text)?;
                        Some((page, text.highlight(range).first()?.ul))
                    })?;
                    Some((page, top, Some(selection.text(|page| self.texts.get(page)))))
                })
        });
        let Some((page, point, title)) = selected
            .or_else(|| {
                let first = self
                    .has_block_selection()
                    .then(|| self.block_regions().first().copied())
                    .flatten()?;
                let text = self.block_selection_text();
                let title = (!text.trim().is_empty()).then_some(text);
                Some((
                    first.page,
                    PagePoint {
                        x: first.rect.x0,
                        y: first.rect.y0,
                    },
                    title,
                ))
            })
            .or_else(|| {
                let (page, point) = self.view_top_left()?;
                Some((page, point, None))
            })
        else {
            return;
        };
        let zoom =
            matches!(self.viewport.zoom_mode(), ZoomMode::Custom).then(|| self.viewport.zoom());
        self.emit(
            "readerPlace",
            serde_json::json!({ "page": page, "x": point.x, "y": point.y, "zoom": zoom, "title": title }),
        );
    }

    /// The first page in view and the top left of what shows of it, in page points.
    fn view_top_left(&self) -> Option<(usize, PagePoint)> {
        let page = self.viewport.anchor(&self.layout)?.page;
        let (x, y) = self.viewport.to_layout_point(0.0, 0.0);
        let placement = Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page)?;
        let point = placement.to_page(x, y);
        // The view's corner can be in the gap beside or above the page: the nearest point on it.
        let bounds = self.bounds.get(page)?;
        Some((
            page,
            PagePoint {
                x: point.x.max(bounds.x0).min(bounds.x1),
                y: point.y.max(bounds.y0).min(bounds.y1),
            },
        ))
    }

    /// Jumps to the first page.
    pub fn first_page(&mut self) {
        self.go_to_page(0);
    }

    /// Jumps to the last page.
    pub fn last_page(&mut self) {
        if let Some(last) = self.layout.len().checked_sub(1) {
            self.go_to_page(last);
        }
    }

    /// Forgets the document, its tiles and lists; pending jobs are cancelled.
    fn close(&mut self) {
        let was_locked = self.document.as_ref().is_some_and(|doc| doc.is_locked());
        self.opening = None;
        self.reloading = None;
        self.upgrading = None;
        self.upgrade_gen = 0;
        self.pending_upgrade_view = None;
        self.measuring = None;
        self.reflowing = None;
        self.reflow_again = false;
        self.reflow = None;
        self.document = None;
        self.reported_view = None;
        self.bounds.clear();
        self.layout = Layout::default();
        self.forget_pages();
        self.finder.forget(false);
        self.pen = None;
        self.pen_hover_pos = None;
        self.mouse_ink_active = false;
        self.press_active.set(false);
        self.cancel_ink_bake();
        self.measure_cancel();
        self.present_cancel();
        self.clear_laser_strokes();
        self.trail.clear();
        if was_locked {
            self.emit("passwordRequired", serde_json::json!({ "locked": false }));
        }
        self.report_pages(None);
        self.opened_at = None;
        self.bounds_approximate = false;
        self.reading.reset();
    }

    /// Clears any tracked hovered link and emits `linkHover: null` so floating link popups never
    /// linger at stale pre-scroll, pre-zoom, pre-resize, or pre-tab-switch coordinates.
    fn clear_link_hover(&mut self) {
        if self.hovered.take().is_some() {
            self.emit("linkHover", JsonValue::Null);
        }
    }

    /// Resets link hover, text hover, and any active or pending reference hover preview when the
    /// page layout or viewport jumps (e.g. switching to 2-page Facing/Book view with `Ctrl+7` /
    /// `Ctrl+8`, changing fit mode, resizing, or jumping pages) so stale hover state never blocks
    /// fresh hover.
    fn reset_hover_for_view_change(&mut self) {
        self.clear_link_hover();
        self.over_text = false;
        if !self.dismiss_popover() {
            self.refhover.forget();
        }
    }

    /// Forgets what was read from and drawn of the pages: tiles, lists, links, text, the selection and the ink on
    /// them. For a closed document, and a book whose pages were laid out again.
    fn forget_pages(&mut self) {
        self.lists.clear();
        self.tiles.clear();
        self.ink.clear();
        self.host.retain_cached_strokes(&[]);
        self.cancel_ink_bake();
        self.links.clear();
        self.notes.clear();
        self.host.content_changed();
        self.texts.clear();
        self.selection = None;
        self.selecting = false;
        self.over_text = false;
        self.copy_pending = false;
        self.markbar.pending = None;
        self.markbar.pending_icon = None;
        self.markbar.caret = None;
        self.clear_block_selection();
        self.clear_external_popup();
        self.clear_margin();
        self.clear_link_hover();
        self.clear_laser_strokes();
        self.pressed = None;
        self.on_page = false;
        self.finder.forget(true);
        self.minimap.forget();
        self.hscroll.forget();
        self.refhover.forget();
    }

    /// The view is `width` × `height` pixels on a screen of `ppp` pixels per point.
    pub fn resize(&mut self, width: u32, height: u32, ppp: f32) {
        log::debug!("page canvas: {width} x {height} pixels at {ppp} pixels a point");
        self.reset_hover_for_view_change();
        self.clear_laser_strokes();
        if ppp != self.viewport.pixels_per_point() {
            self.viewport.set_pixels_per_point(ppp, &self.layout);
        }
        self.viewport
            .resize(width as f32, height as f32, &self.layout);
        if self.view.resized(width as f32) {
            self.relayout();
        }
        self.reflow();
        if let Err(err) = self.host.resize(width, height) {
            log::warn!("the page canvas can't follow the new size ({err}); starting over");
            self.lose_device();
        }
        self.report_view();
        self.sync_margin();
        self.invalidate();
    }

    /// Scrolls by device pixels.
    pub fn scroll_by(&mut self, dx: f32, dy: f32) {
        self.pending_upgrade_view = None;
        self.clear_link_hover();
        self.clear_laser_strokes();
        self.viewport.scroll_by(dx, dy, &self.layout);
        self.sync_margin();
        self.invalidate();
    }

    /// Scrolls by a mouse wheel's device pixels: in the horizontal layout the plain wheel moves along the strip.
    pub fn scroll_wheel(&mut self, dx: f32, dy: f32) {
        self.pending_upgrade_view = None;
        self.clear_link_hover();
        self.clear_laser_strokes();
        if dx == 0.0 && self.layout.axis() == Axis::Horizontal {
            self.viewport.scroll_forward(dy, &self.layout);
            self.sync_margin();
            self.invalidate();
        } else {
            self.scroll_by(dx, dy);
        }
    }

    /// The Left or Right arrow (R.3): a row of pages back or on by the reading direction, or sideways when the pages
    /// are wider than the screen.
    pub fn step_side(&mut self, side: Side) {
        self.pending_upgrade_view = None;
        self.clear_laser_strokes();
        let pixels = self.viewport.width() * SIDE_STEP;
        self.viewport.step_side(side, pixels, &self.layout);
        self.sync_margin();
        self.invalidate();
    }

    /// Scrolls one screen toward the later pages (`direction` 1) or the earlier ones (-1), along the layout.
    pub fn scroll_screen(&mut self, direction: f32) {
        self.pending_upgrade_view = None;
        self.clear_laser_strokes();
        let length = self.viewport.screen_length(&self.layout) * SCREEN_STEP;
        self.viewport
            .scroll_forward(direction * length, &self.layout);
        self.sync_margin();
        self.invalidate();
    }

    /// Multiplies the zoom by `factor` about device pixel (`x`, `y`).
    pub fn zoom_about(&mut self, factor: f32, x: f32, y: f32) {
        self.clear_link_hover();
        self.clear_laser_strokes();
        self.viewport.zoom_about(factor, x, y, &self.layout);
        self.report_view();
        self.sync_margin();
        self.invalidate();
    }

    /// Zooms to the next step in (`ZoomChange::In`) or out.
    pub fn zoom_step(&mut self, change: ZoomChange) {
        self.clear_link_hover();
        self.clear_laser_strokes();
        let zoom = self.viewport.zoom();
        let next = match change {
            ZoomChange::In => viewport::step_in(zoom),
            ZoomChange::Out => viewport::step_out(zoom),
        };
        self.viewport.set_zoom(next, &self.layout);
        self.report_view();
        self.sync_margin();
        self.invalidate();
    }

    /// Shows the page at its printed size.
    pub fn actual_size(&mut self) {
        self.clear_laser_strokes();
        self.viewport.set_zoom(1.0, &self.layout);
        self.report_view();
        self.sync_margin();
        self.invalidate();
    }

    /// Sets a custom zoom percentage (clamped to `10 %..=6400 %`) about the viewport center.
    /// Non-finite or non-positive values are ignored.
    pub fn set_zoom_percent(&mut self, percent: f32) {
        if !percent.is_finite() || percent <= 0.0 {
            return;
        }
        self.clear_laser_strokes();
        let zoom = (percent.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT) / 100.0)
            .clamp(viewport::MIN_ZOOM, viewport::MAX_ZOOM);
        self.viewport.set_zoom(zoom, &self.layout);
        self.report_view();
        self.sync_margin();
        self.invalidate();
    }

    /// Cycles fit modes (`FitPage` -> `FitWidth` -> `FitHeight` -> `FitPage`, and `Custom` ->
    /// `FitPage`).
    pub fn toggle_zoom(&mut self) {
        let next = match self.viewport.zoom_mode() {
            ZoomMode::FitPage => ZoomMode::FitWidth,
            ZoomMode::FitWidth => ZoomMode::FitHeight,
            ZoomMode::FitHeight | ZoomMode::Custom => ZoomMode::FitPage,
        };
        self.view_command(ViewCommand::Fit(next));
    }

    /// Zooms to fit and center the active text or rectangular block selection (`Ctrl+4`),
    /// falling back to [`ZoomMode::FitWidth`] when no non-empty selection is available.
    pub fn zoom_to_selection(&mut self) {
        let Some((page, rect)) = self.selection_page_rect() else {
            self.view_command(ViewCommand::Fit(ZoomMode::FitWidth));
            return;
        };
        let (view_w, view_h) = (self.viewport.width(), self.viewport.height());
        let ppp = self.viewport.pixels_per_point();
        let (Some(placement), Some(page_rect)) = (
            Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page),
            self.layout.page(page),
        ) else {
            self.view_command(ViewCommand::Fit(ZoomMode::FitWidth));
            return;
        };
        if !view_w.is_finite()
            || !view_h.is_finite()
            || !ppp.is_finite()
            || view_w <= 0.0
            || view_h <= 0.0
            || ppp <= 0.0
        {
            self.view_command(ViewCommand::Fit(ZoomMode::FitWidth));
            return;
        }
        let corners = [
            PagePoint {
                x: rect.x0,
                y: rect.y0,
            },
            PagePoint {
                x: rect.x1,
                y: rect.y0,
            },
            PagePoint {
                x: rect.x0,
                y: rect.y1,
            },
            PagePoint {
                x: rect.x1,
                y: rect.y1,
            },
        ];
        let mut lx0 = f32::INFINITY;
        let mut ly0 = f32::INFINITY;
        let mut lx1 = f32::NEG_INFINITY;
        let mut ly1 = f32::NEG_INFINITY;
        for corner in corners {
            let (x, y) = placement.to_layout(corner);
            lx0 = lx0.min(x);
            ly0 = ly0.min(y);
            lx1 = lx1.max(x);
            ly1 = ly1.max(y);
        }
        let sel_w = lx1 - lx0;
        let sel_h = ly1 - ly0;
        if !sel_w.is_finite() || !sel_h.is_finite() || sel_w <= 0.0 || sel_h <= 0.0 {
            self.view_command(ViewCommand::Fit(ZoomMode::FitWidth));
            return;
        }
        let zoom_x = (view_w * ZOOM_SELECTION_FILL) / (sel_w * ppp);
        let zoom_y = (view_h * ZOOM_SELECTION_FILL) / (sel_h * ppp);
        let target_zoom = zoom_x
            .min(zoom_y)
            .clamp(viewport::MIN_ZOOM, viewport::MAX_ZOOM);
        self.viewport.set_zoom(target_zoom, &self.layout);
        let scale = self.viewport.scale();
        let shown_w = view_w / scale;
        let shown_h = view_h / scale;
        let target_x = (lx0 + lx1) / 2.0 - shown_w / 2.0;
        let target_y = (ly0 + ly1) / 2.0 - shown_h / 2.0;
        let across = if page_rect.width() > 0.0 {
            (target_x - page_rect.x0) / page_rect.width()
        } else {
            0.0
        };
        let down = if page_rect.height() > 0.0 {
            (target_y - page_rect.y0) / page_rect.height()
        } else {
            0.0
        };
        self.viewport
            .relayout(Some(viewport::Anchor { page, across, down }), &self.layout);
        self.report_view();
        self.sync_margin();
        self.invalidate();
    }

    /// Returns the union bounding box (in page points) on the first selected page from either an
    /// active non-collapsed text selection or an active block selection.
    fn selection_page_rect(&self) -> Option<(usize, PageRect)> {
        let text_rect = self
            .selection
            .filter(|selection| !selection.is_collapsed())
            .and_then(|selection| {
                selection.pages().find_map(|page| {
                    let text = self.texts.get(page)?;
                    let range = selection.range_on(page, text)?;
                    let rect = union_quad_bounds(&text.highlight(range))?;
                    (rect.x1 > rect.x0 && rect.y1 > rect.y0).then_some((page, rect))
                })
            });
        text_rect.or_else(|| {
            let first = self
                .has_block_selection()
                .then(|| self.block_regions().first().copied())
                .flatten()?;
            (first.rect.x1 > first.rect.x0 && first.rect.y1 > first.rect.y0)
                .then_some((first.page, first.rect))
        })
    }

    /// Changes how the pages are shown (layout, rotation, box, fit), keeping the reader's place.
    pub fn view_command(&mut self, command: ViewCommand) {
        match self.view.apply(command, self.viewport.width()) {
            Effect::None => {}
            Effect::Relayout => {
                self.clear_laser_strokes();
                self.relayout();
            }
            Effect::Rerender => {
                self.clear_laser_strokes();
                self.tiles.clear();
                self.relayout();
            }
            Effect::Remeasure => {
                self.clear_laser_strokes();
                self.measure();
            }
            Effect::Fit(mode) => {
                self.clear_laser_strokes();
                self.reset_hover_for_view_change();
                self.viewport.fit(mode, &self.layout);
                self.report_view();
                self.sync_margin();
                self.invalidate();
            }
        }
    }

    /// Where the reader is, for the history; `None` with no pages.
    fn place(&self) -> Option<Place> {
        Some(Place {
            anchor: self.viewport.anchor(&self.layout)?,
            mode: self.viewport.zoom_mode(),
            zoom: self.viewport.zoom(),
        })
    }

    /// Shows `place`: its zoom, then its page and offset.
    fn go_to_place(&mut self, place: Place) {
        self.clear_laser_strokes();
        self.reset_hover_for_view_change();
        match place.mode {
            ZoomMode::Custom => self.viewport.set_zoom(place.zoom, &self.layout),
            mode => self.viewport.fit(mode, &self.layout),
        }
        self.viewport.relayout(Some(place.anchor), &self.layout);
        self.sync_margin();
        self.invalidate();
    }

    /// Back to where the reader was before the last jump (R.8).
    pub fn history_back(&mut self) {
        self.pending_upgrade_view = None;
        let Some(here) = self.place() else { return };
        if let Some(place) = self.view.history.back(here) {
            self.go_to_place(place);
        }
    }

    /// Forward again to where back came from (R.8).
    pub fn history_forward(&mut self) {
        self.pending_upgrade_view = None;
        let Some(here) = self.place() else { return };
        if let Some(place) = self.view.history.forward(here) {
            self.go_to_place(place);
        }
    }

    /// Every page's size as shown, after the view rotation.
    fn shown_sizes(&self) -> Vec<PageSize> {
        let transform = Transform {
            zoom: 1.0,
            rotation: self.view.rotation,
        };
        self.bounds
            .iter()
            .map(|bounds| {
                let (width, height) = transform.shown_size(bounds);
                PageSize { width, height }
            })
            .collect()
    }

    /// Lays the pages out again for the view, from the same reading position.
    fn relayout(&mut self) {
        self.clear_laser_strokes();
        self.reset_hover_for_view_change();
        let anchor = self.viewport.anchor(&self.layout);
        self.layout = Layout::new(&self.shown_sizes(), self.view.spec);
        self.viewport.relayout(anchor, &self.layout);
        self.sync_margin();
        self.invalidate();
    }

    /// Reads every page's box again, for the box the view now shows, on a background thread.
    fn measure(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let page_box = self.view.page_box;
        self.measuring = self.in_background("measure-pages", move || {
            let mupdf = document.mupdf()?;
            let boxes = page_boxes(&mupdf.lock().expect("document lock poisoned"), page_box)?;
            Ok(boxes)
        });
    }

    /// The pen touched down. Returns whether the canvas takes it: only over an editable document's
    /// page when freehand ink or erasing is active. With the eraser end, or an eraser chosen, it
    /// erases (H.5).
    pub fn pen_down(&mut self, sample: &PenSample) -> bool {
        if !self.can_mark() {
            return false;
        }
        if sample.eraser || self.erasing_chosen() {
            self.clear_pen_hover_pos();
            return self.erase_down(sample);
        }
        // The lasso (H.6), drawing tools (shapes and coordinate graphs), and the laser pointer
        // route through the standard pointer path instead of capturing freehand ink.
        if self.lasso_on()
            || self.is_drawing_tool()
            || self.present.tool == Some(present::PresentTool::Laser)
        {
            return false;
        }
        // Ink belongs to a page: a stroke starts only on one, or in the zoom pad, which writes on its page (H.12).
        let in_pad = self.pad_page(sample);
        let (x, y) = self.viewport.to_layout_point(sample.x, sample.y);
        let Some(page) = in_pad.or_else(|| self.layout.page_at(x, y)) else {
            return false;
        };
        self.next_stroke_id = self.next_stroke_id.wrapping_add(1).max(1);
        let stroke_id = self.next_stroke_id;
        self.pen = Some(PenStroke {
            stroke_id,
            id: sample.id,
            page,
            stroke: Stroke::new(),
            with: self.ink_pen,
            latency: Latency::default(),
            started: std::time::Instant::now(),
            recent: Vec::with_capacity(RECENT_SAMPLES + 1),
            last_ahead: None,
            last_moved: std::time::Instant::now(),
            in_pad: in_pad.is_some(),
        });
        self.trail.clear();
        // The system's trail draws opaque: a highlighter's stroke is drawn by our frames alone, so text shows through.
        if self.ink_pen.blend == Blend::Normal {
            self.host.trail_start(self.ink_pen.color);
        }
        self.pen_moved(std::slice::from_ref(sample));
        true
    }

    /// The pen moved through `samples`, oldest first. The host's ink trail, if it has one, gets them at once; our
    /// frame with them is drawn now if the host takes one without waiting, else as soon as it does.
    pub fn pen_moved(&mut self, samples: &[PenSample]) {
        if self.erase_moved(samples) {
            self.clear_pen_hover_pos();
            return;
        }
        let prev_hover = self.pen_hover_pos;
        let Some(page) = self.pen.as_ref().map(|pen| pen.page) else {
            return;
        };
        let Some(placement) =
            Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page)
        else {
            return;
        };
        // In the zoom pad, samples land in its box (H.12); worked out before the stroke is taken to write.
        let in_pad = self.pen.as_ref().is_some_and(|pen| pen.in_pad);
        let pad_points: Option<Vec<Option<PagePoint>>> =
            in_pad.then(|| samples.iter().map(|s| self.pad_point(s.x, s.y)).collect());
        let Some(pen) = &mut self.pen else {
            return;
        };
        let scale = self.viewport.scale();
        let prev_len = pen.stroke.len();
        let prev_ahead = pen.last_ahead;
        let trailed = pen.with.blend == Blend::Normal;
        let mut on_screen = Vec::with_capacity(if trailed { samples.len() } else { 0 });
        let mut newest = None;
        let mut last_pos = None;
        for (idx, sample) in samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.id == pen.id && s.contact)
        {
            let (sx, sy) = (sample.x, sample.y);
            let pad_point = pad_points.as_ref().and_then(|pts| pts[idx]);
            let on_page = pad_point.unwrap_or_else(|| {
                let (x, y) = self.viewport.to_layout_point(sx, sy);
                placement.to_page(x, y)
            });
            let time = sample
                .time
                .unwrap_or_else(|| pen.started.elapsed().as_secs_f64() * 1000.0);
            let ink = Sample {
                x: on_page.x,
                y: on_page.y,
                pressure: sample.pressure,
                tilt: sample.tilt,
                time,
                tool: Tool::Pen,
            };
            pen.with.push(&mut pen.stroke, ink);
            if trailed {
                let width = pen.stroke.points().last().map_or(0.0, |point| point.width);
                on_screen.push((sx, sy, width * scale));
            }
            if pen
                .recent
                .last()
                .is_none_or(|last| (last.x - sx).hypot(last.y - sy) >= STILL_PX)
            {
                pen.last_moved = std::time::Instant::now();
            }
            pen.recent.push(Sample {
                x: sx,
                y: sy,
                ..ink
            });
            newest = Some(sample.input);
            last_pos = Some((sx, sy));
        }
        let stale = pen.recent.len().saturating_sub(RECENT_SAMPLES);
        pen.recent.drain(..stale);
        let Some(input) = newest else {
            return;
        };
        let new_ahead = predict(&pen.recent, PREDICT_MS, PREDICT_MAX_PX);
        pen.last_ahead = new_ahead;
        let dirty_rect = if pen.in_pad {
            None
        } else {
            let pts = pen.stroke.points();
            let start = if pen.with.effect.is_effect() {
                0
            } else {
                prev_len.saturating_sub(2).min(pts.len())
            };
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut max_width = pen.with.curve.max * scale;
            for p in &pts[start..] {
                let (lx, ly) = placement.to_layout(PagePoint { x: p.x, y: p.y });
                let (sx, sy) = self.viewport.to_screen_point(lx, ly);
                min_x = min_x.min(sx);
                min_y = min_y.min(sy);
                max_x = max_x.max(sx);
                max_y = max_y.max(sy);
                max_width = max_width.max(p.width * scale);
            }
            for tip in [prev_ahead, new_ahead].into_iter().flatten() {
                min_x = min_x.min(tip.0);
                min_y = min_y.min(tip.1);
                max_x = max_x.max(tip.0);
                max_y = max_y.max(tip.1);
            }
            if min_x.is_finite() && min_y.is_finite() {
                let pad = max_width + 12.0;
                Some(crate::Rect {
                    x0: min_x - pad,
                    y0: min_y - pad,
                    x1: max_x + pad,
                    y1: max_y + pad,
                })
            } else {
                None
            }
        };
        let pointer_dirty = if let Some(pos) = last_pos
            && pos.0.is_finite()
            && pos.1.is_finite()
        {
            let old_rect = prev_hover.map(|p| self.pen_pointer_rect(p));
            self.pen_hover_pos = Some(pos);
            let new_rect = Some(self.pen_pointer_rect(pos));
            union_opt_rects(old_rect, new_rect)
        } else {
            None
        };
        let dirty_rect = dirty_rect.map(|stroke_rect| {
            union_opt_rects(Some(stroke_rect), pointer_dirty).unwrap_or(stroke_rect)
        });
        if let Some(token) = trailed.then(|| self.host.trail_add(&on_screen)).flatten() {
            self.trail.push(token);
        }
        let ready = self.host.frame_ready();
        if !ready {
            if let Some(dirty) = dirty_rect {
                self.host.invalidate_rect(dirty);
            } else {
                self.invalidate();
            }
            return;
        }
        self.paint();
        let ms = (input != 0)
            .then(|| self.host.since_input_ms(input))
            .flatten();
        if let Some(pen) = &mut self.pen {
            pen.latency.add(ms);
        }
    }

    /// The pen lifted (or the system took the pointer away): the stroke is finished.
    pub fn pen_up(&mut self) {
        if self.erase_up() {
            self.ensure_ink_bake_armed();
            return;
        }
        let Some(pen) = self.pen.take() else {
            self.ensure_ink_bake_armed();
            return;
        };
        self.host.wet_ink_clear();
        let Latency {
            frames,
            total,
            worst,
        } = pen.latency;
        if frames > 0 {
            log::debug!(
                "ink: {} points, {frames} frames, input to present {:.1} ms on average, {worst:.1} ms at worst",
                pen.stroke.len(),
                total / f64::from(frames),
            );
        }
        if !pen.stroke.is_empty() {
            let held = pen.last_moved.elapsed().as_secs_f64() * 1000.0 >= shapes::HOLD_MS;
            let finished = finished_points(&pen, held, self.auto_shapes);
            // Along a guide, the stroke is drawn true on it (H.11).
            let finished = self.guided(pen.page, &finished).unwrap_or(finished);
            // From the zoom pad, it comes down to the page's scale and the box steps on (H.12).
            let finished = if pen.in_pad {
                self.pad_done(finished, pen.with)
            } else {
                finished
            };
            if let Some(rect) = self.stroke_page_local_rect(pen.page, &finished) {
                self.ink_bake_dirty
                    .entry(pen.page)
                    .and_modify(|existing| {
                        existing.x0 = existing.x0.min(rect.x0);
                        existing.y0 = existing.y0.min(rect.y0);
                        existing.x1 = existing.x1.max(rect.x1);
                        existing.y1 = existing.y1.max(rect.y1);
                    })
                    .or_insert(rect);
            }
            self.commit_ink(&pen, &finished);
            self.pending_ink_commits = self.pending_ink_commits.saturating_add(1);
            self.schedule_ink_bake();
            // Shown until the annotation it becomes is drawn with its page.
            let mut shown = Stroke::new();
            for point in finished {
                shown.push(point);
            }
            self.ink.push(PageStroke {
                stroke_id: pen.stroke_id,
                page: pen.page,
                stroke: shown,
                with: pen.with,
                committed: false,
            });
        } else {
            self.ensure_ink_bake_armed();
        }
        self.invalidate();
    }

    /// Sends the app the finished stroke (`ink`: `{page, points: [[x, y, width]], color, opacity, blend, effect?}`,
    /// its points smoothed as its pen does, in page points), to commit as one step of undo (plan §8.2, step 6),
    /// and records it when asked to.
    fn commit_ink(&self, pen: &PenStroke, finished: &[InkPoint]) {
        let PenStroke {
            page, stroke, with, ..
        } = pen;
        let points: Vec<[f32; 3]> = finished
            .iter()
            .map(|point| [point.x, point.y, point.width])
            .collect();
        let channel = |shift: u32| f32::from(((with.color >> shift) & 0xff) as u8) / 255.0;
        let mut payload = serde_json::json!({
            "page": page,
            "points": points,
            "color": [channel(16), channel(8), channel(0)],
            "opacity": with.opacity,
            "blend": match with.blend {
                Blend::Normal => "normal",
                Blend::Multiply => "multiply",
            },
        });
        if with.effect.is_effect()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("effect".to_owned(), serde_json::json!(with.effect.name()));
        }
        self.emit("ink", payload);
        if let Some(dir) = std::env::var_os(RECORD_INK) {
            record_ink(std::path::PathBuf::from(dir), stroke.samples().to_vec());
        }
    }

    /// The pen is near the screen or on it, at `time` (the platform's input clock, milliseconds): touches are a
    /// resting hand until it has been away a while (H.8).
    pub fn pen_near(&mut self, time: f64) {
        self.palms.pen_near(time);
    }

    /// The pen left the screen's range at `time` (H.8).
    pub fn pen_gone(&mut self, time: f64) {
        self.palms.pen_gone(time);
    }

    /// Touch `id` came down at `time`, `width` millimetres across: whether it is ignored, passes to the platform, or
    /// draws (H.8). With no document every touch passes.
    pub fn touch_down(&mut self, id: u32, time: f64, width: Option<f32>) -> Verdict {
        if self.document.is_none() {
            return Verdict::Pass;
        }
        self.palms.touch_down(id, time, width)
    }

    /// Touch `id`'s verdict while it is down.
    pub fn touch_verdict(&self, id: u32) -> Verdict {
        self.palms.verdict(id)
    }

    /// Touch `id` lifted.
    pub fn touch_up(&mut self, id: u32) {
        self.palms.touch_up(id);
    }

    /// Whether a finger that counts draws ink ("finger draws", the `fingerDraws` prop) or pans and zooms (H.8).
    pub fn set_finger_draws(&mut self, on: bool) {
        self.palms.set_finger_draws(on);
    }

    /// The pen the next stroke draws with (H.2); a stroke under way keeps its own.
    pub fn set_pen(&mut self, pen: Pen) {
        if self.ink_pen == pen {
            return;
        }
        let old_rect = self
            .should_show_pen_pointer()
            .then_some(())
            .and(self.pen_hover_pos)
            .map(|pos| self.pen_pointer_rect(pos));
        self.ink_pen = pen;
        let new_rect = self
            .should_show_pen_pointer()
            .then_some(())
            .and(self.pen_hover_pos)
            .map(|pos| self.pen_pointer_rect(pos));
        if let Some(dirty) = union_opt_rects(old_rect, new_rect) {
            self.host.invalidate_rect(dirty);
        }
    }

    /// Whether pointer `id` is drawing a stroke.
    pub fn is_drawing(&self, id: u32) -> bool {
        self.pen.as_ref().is_some_and(|pen| pen.id == id) || self.is_erasing(id)
    }

    /// Whether a background worker has posted a wakeup that [`Self::jobs_done`] has not yet
    /// drained.
    #[must_use]
    pub fn has_pending_wake(&self) -> bool {
        self.waker.posted.load(Ordering::Acquire)
    }

    /// A worker finished something: take what is done.
    pub fn jobs_done(&mut self) {
        self.waker.posted.store(false, Ordering::SeqCst);
        let mut changed = self.take_opened();
        changed |= self.take_reloaded();
        changed |= self.take_upgraded();
        changed |= self.take_measured();
        changed |= self.take_reflowed();
        self.find_again();
        changed |= self.take_found();
        changed |= self.take_marks();
        changed |= self.take_hover();
        let links_done = self.links.take_done();
        let mut read = links_done;
        read |= self.notes.take_done();
        let texts_done = self.texts.take_done();
        if texts_done {
            read = true;
            changed |= self.selection.is_some();
            changed |= self.text_arrived();
            if self.copy_pending {
                self.copy();
            }
            if let Some(tool) = self.markbar.pending {
                self.use_tool(tool);
            }
        }
        if links_done || texts_done {
            self.refresh_hover_at_pointer();
        }
        if self.is_ink_bake_due() {
            changed = true;
        } else if let Some(deadline) = self.ink_bake_deadline
            && !self.is_active_inking()
            && !self.ink_bake_timer_armed.load(Ordering::Acquire)
            && !self.arm_ink_bake_timer(deadline)
        {
            self.ink_bake_deadline = Some(Instant::now());
            changed = true;
        }
        if self.prune_expired_laser_strokes(Instant::now()) {
            changed = true;
        }
        if read {
            self.host.content_changed();
        }
        for (&page, list) in &mut self.lists {
            let List::Building(job, revision) = list else {
                continue;
            };
            match job.try_take() {
                Some(Ok(ready)) => {
                    let ready = Arc::new(ready);
                    if let Some(document) = &self.document {
                        document.keep_display_list(page, *revision, Arc::clone(&ready));
                    }
                    *list = List::Ready(ready, Arc::default(), *revision);
                }
                Some(Err(err)) => {
                    if !err.is_aborted() {
                        log::warn!("cannot record a page: {err}");
                    }
                    *list = List::Failed;
                    if page == 0 {
                        self.opened_at = None;
                    }
                }
                None => continue,
            }
            changed = true;
        }
        changed |= self.upload_ready_tiles();
        if changed {
            self.invalidate();
        }
    }

    /// Uploads every finished tile job while the host can upload. Returns whether any tile slot changed.
    fn upload_ready_tiles(&mut self) -> bool {
        if !self.host.can_upload() {
            return false;
        }
        let host = &mut self.host;
        self.tiles.poll(|job| {
            let result = job.try_take()?;
            Some(match result {
                Ok(pixmap) => host.upload(&pixmap),
                Err(err) => {
                    if !err.is_aborted() {
                        log::warn!("cannot render a tile: {err}");
                    }
                    None
                }
            })
        })
    }

    /// The document finished opening, if it did.
    fn take_opened(&mut self) -> bool {
        let was_opening = self.opening.is_some();
        let Some(result) = take_sent(&mut self.opening, "open-document") else {
            if was_opening && self.opening.is_none() {
                self.opened_at = None;
            }
            return false;
        };
        match result {
            Ok(opened) if opened.locked => {
                let path = opened.document.path().to_string_lossy().into_owned();
                self.bounds.clear();
                self.bounds_approximate = false;
                self.opened_at = None;
                self.reflow = None;
                self.applied_font_size = opened.reflow_font_size;
                self.applied_reflow_style = opened.reflow_style;
                self.edits = opened.document.edits();
                self.document = Some(opened.document);
                self.view.history = Default::default();
                self.layout = Layout::default();
                self.forget_pages();
                self.upgrade_gen = 0;
                self.pending_upgrade_view = None;
                self.emit(
                    "passwordRequired",
                    serde_json::json!({ "locked": true, "path": path }),
                );
                self.report_pages(None);
            }
            Ok(opened) => {
                self.bounds = opened.bounds;
                self.bounds_approximate = opened.bounds_approximate;
                if self.bounds.is_empty() {
                    self.opened_at = None;
                }
                self.reflow = opened.reflow;
                self.applied_font_size = opened.reflow_font_size;
                self.applied_reflow_style = opened.reflow_style;
                self.edits = opened.document.edits();
                self.document = Some(opened.document);
                self.forget_pages();
                self.view.history = Default::default();
                // R.3: a document that reads right to left opens that way, without a setting.
                self.view.spec.direction = if opened.right_to_left {
                    Direction::RightToLeft
                } else {
                    Direction::LeftToRight
                };
                let (w, h) = self.viewport_size();
                self.view.resized(w);
                self.layout = Layout::new(&self.shown_sizes(), self.view.spec);
                // A new document fits the width, and keeps fitting it as the window changes. A book's pages are
                // the window's size already, so it shows them at their size: its text at the reader's.
                self.viewport = Viewport::new(self.viewport.pixels_per_point());
                self.viewport.resize(w, h, &self.layout);
                if self.reflow.is_some() {
                    self.viewport.set_zoom(1.0, &self.layout);
                } else {
                    self.viewport.fit(ZoomMode::FitWidth, &self.layout);
                }
                self.viewport.scroll_to_page(0, &self.layout);
                self.emit("passwordRequired", serde_json::json!({ "locked": false }));
                self.report_pages(opened.labels);
                self.upgrade_gen = 0;
                self.pending_upgrade_view = None;
                // The window or the text size may have changed while it opened.
                self.reflow();
                if self.reflowing.is_none() {
                    self.start_markdown_upgrade_watcher();
                }
            }
            // shortcut: the failure is only logged; the error view comes with R.11's open flow.
            Err(err) => {
                self.opened_at = None;
                log::error!("cannot open {:?}: {err}", self.path);
            }
        }
        true
    }

    /// The book or Markdown document was laid out again, if it was: its new pages, at the reader's place.
    fn take_reflowed(&mut self) -> bool {
        let Some(result) = take_sent(&mut self.reflowing, "reflow") else {
            return false;
        };
        match result {
            Ok(reflowed) => {
                self.measuring = None;
                self.bounds_approximate = false;
                self.reflow = reflowed.reflow;
                self.applied_font_size = reflowed.font_size;
                self.applied_reflow_style = reflowed.style;
                self.bounds = reflowed.bounds;
                if self.bounds.is_empty() {
                    self.opened_at = None;
                }
                self.forget_pages();
                // Page numbers before the layout mean other text now.
                self.view.history = Default::default();
                self.layout = Layout::new(&self.shown_sizes(), self.view.spec);
                self.viewport.relayout(None, &self.layout);
                if !self.layout.is_empty() {
                    let max_page = self.layout.len().saturating_sub(1);
                    let target_page = reflowed.kept.unwrap_or(0).min(max_page);
                    self.viewport.scroll_to_page(target_page, &self.layout);
                }
                self.report_pages(None);
                self.upgrade_gen = 0;
                if std::mem::take(&mut self.reflow_again) {
                    self.reflow();
                }
                if self.reflowing.is_none() {
                    self.start_markdown_upgrade_watcher();
                }
            }
            Err(err) => {
                log::warn!("cannot lay the book out again: {err}");
                if std::mem::take(&mut self.reflow_again) {
                    self.reflow();
                }
            }
        }
        true
    }

    /// The pages' new boxes were read, if they were.
    fn take_measured(&mut self) -> bool {
        let Some(result) = take_sent(&mut self.measuring, "measure-pages") else {
            return false;
        };
        self.bounds_approximate = false;
        match result {
            Ok(bounds) if bounds.len() == self.bounds.len() => {
                if bounds == self.bounds {
                    return false;
                }
                self.bounds = bounds;
                self.tiles.clear();
                self.relayout();
            }
            Ok(_) => log::warn!("the page count changed while the pages were measured"),
            Err(err) => log::warn!(
                "cannot read the pages' {:?} boxes: {err}",
                self.view.page_box
            ),
        }
        true
    }

    /// Launches deferred background measurement of remaining page boxes once Page 0 has rendered.
    ///
    /// Skipped for huge (`> 4,096`-page) documents so 100k-1M page PDFs never lock MuPDF in a
    /// full-document scan; for moderate documents, releases the MuPDF mutex between 64-page chunks
    /// so visible tile rendering never stalls.
    fn start_deferred_measure(&mut self) {
        if !self.bounds_approximate || self.measuring.is_some() {
            return;
        }
        if self.bounds.len() > MAX_DEFERRED_MEASURE_PAGES {
            self.bounds_approximate = false;
            return;
        }
        let Some(document) = self.document.clone() else {
            self.bounds_approximate = false;
            return;
        };
        if document.is_locked() {
            self.bounds_approximate = false;
            return;
        }
        let page_box = self.view.page_box;
        self.bounds_approximate = false;
        self.measuring = self.in_background("measure-pages", move || {
            let mupdf = document.mupdf()?;
            let count = {
                let guard = mupdf.lock().expect("document lock poisoned");
                guard.page_count()?
            };
            let mut out = Vec::with_capacity(count);
            let mut idx = 0usize;
            while idx < count {
                let end = (idx + 64).min(count);
                {
                    let guard = mupdf.lock().expect("document lock poisoned");
                    for page in idx..end {
                        out.push(guard.page_box(page, page_box)?);
                    }
                }
                idx = end;
                if idx < count {
                    std::thread::yield_now();
                }
            }
            Ok(out)
        });
    }

    /// The view's size in pixels.
    fn viewport_size(&self) -> (f32, f32) {
        self.host.size()
    }

    /// Draws a frame and asks for what it is missing.
    pub fn paint(&mut self) {
        let (width, height) = self.viewport_size();
        if width < 1.0 || height < 1.0 {
            return;
        }
        let could_upload = self.host.can_upload();
        if let Err(err) = self.host.begin(width, height) {
            // No frame until something asks for one again: a device that can't be made now won't be in a loop.
            log::error!("cannot draw the page canvas: {err}");
            self.lose_device();
            return;
        }
        let active_inking = self.is_active_inking();
        let moving = if active_inking {
            false
        } else {
            self.advance_motion()
        };
        if !active_inking {
            self.notice_edits();
            // Defer full-document annotation scanning and trailing page-box measurement until the
            // first page has drawn so visible pages never wait behind background scans.
            if self.opened_at.is_none()
                && !self.document.as_ref().is_some_and(|doc| doc.is_locked())
            {
                self.start_deferred_measure();
                self.update_marks();
            }
            self.upload_grain();
            let _ = self.upload_popover();
        }
        let needed = tiles::visible_tiles(&self.layout, &self.viewport);
        if !active_inking {
            self.request(&needed);
        }
        self.tiles.begin_frame();
        // The mini-map (R.17) over everything, before the frame ends.
        let drawn = self
            .draw(&needed)
            .and_then(|()| self.draw_ebook_page_numbers())
            .and_then(|()| self.draw_block_selection())
            .and_then(|()| self.draw_shape_preview())
            .and_then(|()| self.draw_measure())
            .and_then(|()| self.draw_selected())
            .and_then(|()| self.draw_minimap())
            .and_then(|()| self.draw_hscroll())
            .and_then(|()| self.draw_popover())
            .and_then(|()| self.draw_markbar())
            .and_then(|()| self.draw_present_overlay(&needed))
            .and_then(|()| self.host.end());
        if let Err(err) = drawn {
            log::warn!("the page canvas lost its device ({err}); starting over");
            self.lose_device();
            self.invalidate();
        } else if !could_upload && self.upload_ready_tiles() {
            // Tiles that finished before the host created its graphics device were skipped in `jobs_done`; upload
            // them now that the device exists and draw them on the next frame.
            self.invalidate();
        }
        if !active_inking {
            self.tiles.evict();
            self.report_page();
            // Defer margin-icon / margin-card projection until Page 0 has finished its first paint
            // so the UI thread never locks MuPDF ahead of Page 0's display list.
            if self.opened_at.is_none() {
                self.report_margin();
            }
            if !moving {
                self.report_view();
            }
        }
        // The next frame waits for the display's refresh (`Host::begin`), so moving pages and
        // presentation animations (laser trail, fading ink) go at its rate.
        if moving || self.present_animating() {
            self.invalidate();
        }
    }

    /// Starts the display lists and tiles the screen needs, and cancels those it no longer does.
    fn request(&mut self, needed: &[TileKey]) {
        let Some(document) = &self.document else {
            return;
        };
        if document.is_locked() {
            return;
        }
        let mupdf = match document.mupdf() {
            Ok(mupdf) => mupdf,
            Err(err) => {
                log::error!("cannot open {:?} again: {err}", document.path());
                return;
            }
        };
        // In a right-to-left strip the screen's pages run backwards: take the lowest and highest.
        let Some(first) = needed.iter().map(|key| key.page).min() else {
            return;
        };
        let last = needed.iter().map(|key| key.page).max().unwrap_or(first);
        let waker = &self.waker;
        // shortcut: lists are kept by distance from the screen, not by size; K.7 budgets them.
        self.lists
            .retain(|page, _| *page + LIST_REACH >= first && *page <= last + LIST_REACH);
        let wanted: HashSet<TileKey> = needed.iter().copied().collect();
        self.tiles.cancel_unneeded(&wanted);
        // Schedule visible display lists and tiles FIRST so nothing locks MuPDF ahead of Page 0.
        let effective_colors = self.effective_page_colors();
        let mut visible_ready = true;
        for key in needed {
            if self.tiles.contains(key) {
                continue;
            }
            let list = self.lists.entry(key.page).or_insert_with(|| {
                // Another view of the document may have recorded it.
                if let Some(list) = document.display_list(key.page) {
                    return List::Ready(list, Arc::default(), document.revision(key.page));
                }
                let revision = document.revision(key.page);
                let job = pool().build_display_list(
                    &mupdf,
                    key.page,
                    document.hidden_annotations(),
                    Priority::Visible,
                );
                let waker = Arc::clone(waker);
                job.when_done(move || waker.wake());
                List::Building(job, revision)
            });
            let List::Ready(list, images, _) = list else {
                if matches!(list, List::Building(..)) {
                    visible_ready = false;
                }
                continue;
            };
            let (Some(bounds), Some(page)) =
                (self.bounds.get(key.page), self.layout.page(key.page))
            else {
                continue;
            };
            let area = key.area(&page);
            let ctm = Transform {
                zoom: tiles::bucket_scale(key.bucket),
                rotation: self.view.rotation,
            }
            .matrix(bounds);
            let area = DeviceRect {
                x0: area.x0,
                y0: area.y0,
                x1: area.x1,
                y1: area.y1,
            };
            let recolor = effective_colors.map(|colors| Recolor {
                colors,
                images: Arc::clone(images),
            });
            let job = pool().render_tile(list, ctm, area, Priority::Visible, recolor);
            let waker = Arc::clone(waker);
            job.when_done(move || waker.wake());
            self.tiles.request(*key, job);
        }
        // Only queue auxiliary per-page MuPDF metadata reads (links, notes, text) once visible
        // display lists are built so they never contend with first-page display list recording.
        if !visible_ready {
            return;
        }
        self.links.request(first..=last, |page| {
            let job = pool().load_links(&mupdf, page, Priority::Nearby);
            let waker = Arc::clone(waker);
            job.when_done(move || waker.wake());
            job
        });
        // shortcut: read whether or not a screen reader listens; asking UIA (`UiaClientsAreListening`) would save
        // the reads when none does.
        self.notes.request(first..=last, |page| {
            let job = pool().load_notes(&mupdf, page, Priority::Nearby);
            let waker = Arc::clone(waker);
            job.when_done(move || waker.wake());
            job
        });
        // Text for the pages on screen, one more each side while the reading line may step onto them, and every
        // selected page so a copy has all of it.
        let (near_first, near_last) = if self.reading.reads_ahead() {
            (
                first.saturating_sub(1),
                (last + 1).min(self.layout.len().saturating_sub(1)),
            )
        } else {
            (first, last)
        };
        let selected = self.selection.map(|s| s.pages());
        let text_first = selected
            .as_ref()
            .map_or(near_first, |pages| pages.start.min(near_first));
        let text_last = selected.map_or(near_last, |pages| (pages.end - 1).max(near_last));
        self.texts.request(text_first..=text_last, |page| {
            let job = pool().read_text(&mupdf, page, Priority::PageText);
            let waker = Arc::clone(waker);
            job.when_done(move || waker.wake());
            job
        });
    }

    /// Draws the pages: paper first, then any older zoom's tiles while this zoom's render, then this zoom's; then the
    /// selection, find's hits, the reading aids and the ink. The frame is begun and ended by [`Self::paint`].
    fn draw(&mut self, needed: &[TileKey]) -> Result<(), H::Error> {
        let aids = self.aids();
        let found = self.found_on_screen();
        let (paper, wash) = (self.paper(), self.wash());
        let swath = self.eraser_swath();
        let guide = self.guide_shapes();
        let pad = self.pad_shapes();
        let selected = self.selection_quads();
        self.host.clear(self.background);
        let screen = crate::Rect::new(0.0, 0.0, self.viewport.width(), self.viewport.height());
        let visible = self.viewport.visible();
        let mut first_complete = None;
        let mut first_failed = false;
        for (index, page) in self.layout.pages_in(&visible) {
            let on_screen = self.viewport.to_screen(&page);
            self.host.fill(&on_screen, paper)?;
            let page_tiles = needed.iter().filter(|k| k.page == index);
            let complete = page_tiles.clone().all(|k| self.tiles.ready(k).is_some());
            if first_complete.is_none() {
                first_complete = Some(complete);
                first_failed = matches!(self.lists.get(&index), Some(List::Failed));
            }
            if !complete {
                for key in self
                    .tiles
                    .others_of_page(index, tiles::bucket(self.viewport.scale()))
                {
                    let Some(dest) = key.on_screen(&self.layout, &self.viewport) else {
                        continue;
                    };
                    if dest.intersect(&screen).is_none() {
                        continue;
                    }
                    if let Some(image) = self.tiles.ready(&key) {
                        self.host.image(image, &dest);
                    }
                }
            }
            for key in page_tiles {
                let Some(dest) = key.on_screen(&self.layout, &self.viewport) else {
                    continue;
                };
                if let Some(image) = self.tiles.ready(key) {
                    self.host.image(image, &dest);
                }
            }
            // The paper's grain over the page, one picture stretched with it, never in its tiles (R.23).
            if let Some(grain) = self.grain.as_ref().filter(|_| self.paper_texture > 0.0) {
                self.host.faint_image(grain, &on_screen, self.paper_texture);
            }
        }
        if first_complete == Some(true)
            && let Some(start) = self.opened_at.take()
        {
            // The budget script (tests/budgets.ps1) reads this line.
            log::info!(
                "first page drawn {:.1} ms after the document was asked for",
                start.elapsed().as_secs_f64() * 1000.0
            );
            // Trigger one follow-up paint so deferred marks, margin icons, and trailing page boxes start immediately.
            self.host.invalidate();
        } else if first_failed && self.opened_at.take().is_some() {
            // Do not wedge deferred work if the first visible page fails to record.
            self.host.invalidate();
        }
        if !selected.is_empty() {
            self.host.highlight(&selected, SELECTION, wash)?;
        }
        found.draw(&mut self.host, wash)?;
        aids.draw_under(&mut self.host)?;
        // Drop committed overlay strokes only once all visible tiles for their page are fresh,
        // so ink never vanishes or blinks while MuPDF re-renders the updated PDF tiles.
        if !self.ink.is_empty() {
            let mut visible_pages: HashSet<usize> = HashSet::new();
            let mut stale_pages: HashSet<usize> = HashSet::new();
            for key in needed {
                visible_pages.insert(key.page);
                if !self.tiles.is_fresh(key) {
                    stale_pages.insert(key.page);
                }
            }
            self.ink.retain(|ink| {
                !ink.committed
                    || (visible_pages.contains(&ink.page) && stale_pages.contains(&ink.page))
            });
        }
        let live_ids: Vec<u64> = self.ink.iter().map(|ink| ink.stroke_id).collect();
        self.host.retain_cached_strokes(&live_ids);

        let scale = self.viewport.scale();
        // Draw committed pending strokes using cached GPU stroke geometry whenever available.
        for ink in &self.ink {
            let Some(placement) =
                Placement::of_page(&self.layout, &self.bounds, self.view.rotation, ink.page)
            else {
                continue;
            };
            match ink.with.blend {
                Blend::Normal => {
                    let view_key =
                        stroke_view_key(&self.viewport, &self.layout, self.view.rotation, ink.page);
                    if self.host.has_cached_stroke(ink.stroke_id, view_key) {
                        self.host.draw_cached_stroke(
                            ink.stroke_id,
                            view_key,
                            &[],
                            ink.with.color,
                            ink.with.opacity,
                            ink.with.effect,
                        )?;
                    } else {
                        let points: Vec<InkPixel> = ink
                            .stroke
                            .points()
                            .iter()
                            .map(|p| {
                                let (x, y) = placement.to_layout(PagePoint { x: p.x, y: p.y });
                                let (x, y) = self.viewport.to_screen_point(x, y);
                                (x, y, p.width * scale)
                            })
                            .collect();
                        self.host.draw_cached_stroke(
                            ink.stroke_id,
                            view_key,
                            &points,
                            ink.with.color,
                            ink.with.opacity,
                            ink.with.effect,
                        )?;
                    }
                }
                // Darkest wins, as a highlight does: text under the stroke stays readable while it is drawn.
                Blend::Multiply => {
                    let points: Vec<InkPixel> = ink
                        .stroke
                        .points()
                        .iter()
                        .map(|p| {
                            let (x, y) = placement.to_layout(PagePoint { x: p.x, y: p.y });
                            let (x, y) = self.viewport.to_screen_point(x, y);
                            (x, y, p.width * scale)
                        })
                        .collect();
                    self.host
                        .highlight(&segment_quads(&points), ink.with.color, wash)?;
                }
            }
        }

        // Draw the active live stroke in O(1) via the incremental offscreen wet-ink layer when
        // supported, plus the single predicted tip segment on top.
        if let Some(pen) = &self.pen
            && let Some(placement) =
                Placement::of_page(&self.layout, &self.bounds, self.view.rotation, pen.page)
        {
            let ahead = predict(&pen.recent, PREDICT_MS, PREDICT_MAX_PX);
            let raw = pen.stroke.points();
            let to_pixel = |p: &InkPoint| {
                let (x, y) = placement.to_layout(PagePoint { x: p.x, y: p.y });
                let (x, y) = self.viewport.to_screen_point(x, y);
                (x, y, p.width * scale)
            };
            match pen.with.blend {
                Blend::Normal if pen.with.effect.is_effect() => {
                    let mut points: Vec<InkPixel> = raw.iter().map(to_pixel).collect();
                    if let (Some((x, y)), Some(&(_, _, width))) = (ahead, points.last()) {
                        points.push((x, y, width));
                    }
                    self.host.smooth_polyline_effect(
                        &points,
                        pen.with.color,
                        pen.with.opacity,
                        pen.with.effect,
                    )?;
                }
                Blend::Normal => {
                    let view_key =
                        stroke_view_key(&self.viewport, &self.layout, self.view.rotation, pen.page);
                    if let Some(mut baked) =
                        self.host
                            .wet_ink_prepare(pen.stroke_id, view_key, pen.with.color)?
                    {
                        let n = raw.len();
                        if n == 1 {
                            let p0 = to_pixel(&raw[0]);
                            let mut tail = vec![p0];
                            if let Some((ax, ay)) = ahead {
                                tail.push((ax, ay, p0.2));
                            }
                            self.host.smooth_polyline_alpha(
                                &tail,
                                pen.with.color,
                                pen.with.opacity,
                            )?;
                        } else if n >= 2 {
                            if baked > n {
                                self.host.wet_ink_clear();
                                baked = self
                                    .host
                                    .wet_ink_prepare(pen.stroke_id, view_key, pen.with.color)?
                                    .unwrap_or(0);
                            }
                            let start = baked.saturating_sub(2);
                            let slice: Vec<InkPixel> = raw[start..n].iter().map(to_pixel).collect();
                            let mut spans = Vec::new();
                            if baked < 2 {
                                let p0 = slice[0];
                                let p1 = slice[1];
                                spans.push(WetInkSpan {
                                    start: p0,
                                    ctrl: None,
                                    end: ink_midpoint(p0, p1),
                                });
                                for k in 1..(n - 1) {
                                    spans.push(WetInkSpan {
                                        start: ink_midpoint(slice[k - 1], slice[k]),
                                        ctrl: Some((slice[k].0, slice[k].1)),
                                        end: ink_midpoint(slice[k], slice[k + 1]),
                                    });
                                }
                            } else if n > baked {
                                for k in (baked - 1)..(n - 1) {
                                    let i = k - start;
                                    spans.push(WetInkSpan {
                                        start: ink_midpoint(slice[i - 1], slice[i]),
                                        ctrl: Some((slice[i].0, slice[i].1)),
                                        end: ink_midpoint(slice[i], slice[i + 1]),
                                    });
                                }
                            }
                            if !spans.is_empty() {
                                self.host.wet_ink_append(&spans, pen.with.color, n)?;
                            }
                            self.host.wet_ink_composite(pen.with.opacity)?;
                            let p_prev = slice[slice.len() - 2];
                            let p_last = slice[slice.len() - 1];
                            let mut tail = vec![ink_midpoint(p_prev, p_last), p_last];
                            if let Some((ax, ay)) = ahead {
                                tail.push((ax, ay, p_last.2));
                            }
                            self.host.smooth_polyline_alpha(
                                &tail,
                                pen.with.color,
                                pen.with.opacity,
                            )?;
                        }
                    } else {
                        let mut points: Vec<InkPixel> = raw.iter().map(to_pixel).collect();
                        if let (Some((x, y)), Some(&(_, _, width))) = (ahead, points.last()) {
                            points.push((x, y, width));
                        }
                        self.host.smooth_polyline_alpha(
                            &points,
                            pen.with.color,
                            pen.with.opacity,
                        )?;
                    }
                }
                Blend::Multiply => {
                    let mut points: Vec<InkPixel> = raw.iter().map(to_pixel).collect();
                    if let (Some((x, y)), Some(&(_, _, width))) = (ahead, points.last()) {
                        points.push((x, y, width));
                    }
                    self.host
                        .highlight(&segment_quads(&points), pen.with.color, wash)?;
                }
            }
        }
        if let Some((quads, color)) = &swath {
            self.host.highlight(quads, *color, wash)?;
        }
        Self::draw_guide(&mut self.host, guide)?;
        Self::draw_pad(&mut self.host, pad)?;
        aids.draw_over(&mut self.host)?;
        self.draw_pen_pointer()?;
        // This frame shows every point the trail has. While the pen draws, the trail keeps the newest batch, so its
        // next points join on to it; once the stroke is done, the trail empties.
        let keep = usize::from(self.pen.is_some());
        if self.trail.len() > keep {
            let last = self.trail.len() - 1 - keep;
            self.host.trail_remove(self.trail[last]);
            self.trail.drain(..=last);
        }
        Ok(())
    }

    /// The selected text's lines on the pages on the screen, one quad per line, in client pixels.
    fn selection_quads(&self) -> Vec<ScreenQuad> {
        let Some(selection) = self.selection else {
            return Vec::new();
        };
        let mut quads = Vec::new();
        for (index, _) in self.layout.pages_in(&self.viewport.visible()) {
            let (Some(text), Some(placement)) = (
                self.texts.get(index),
                Placement::of_page(&self.layout, &self.bounds, self.view.rotation, index),
            ) else {
                continue;
            };
            let Some(range) = selection.range_on(index, text) else {
                continue;
            };
            for quad in text.highlight(range) {
                quads.push([quad.ul, quad.ur, quad.lr, quad.ll].map(|p| {
                    let (x, y) = placement.to_layout(p);
                    self.viewport.to_screen_point(x, y)
                }));
            }
        }
        quads
    }

    /// Draws again the pages an edit, an undo or a redo changed (A.1): their display lists are
    /// rebuilt and their existing tiles are marked stale so previous pixels stay visible on screen
    /// until the updated tiles arrive (zero blank-page blink).
    ///
    /// Rapid ink commits are debounced by [`INK_BAKE_DEBOUNCE`] and invalidated strictly within
    /// each stroke's bounding box (`mark_tiles_in_rect_stale`), avoiding MuPDF mutex collisions
    /// between consecutive handwriting strokes while non-ink edits (undo/redo/erase/highlight/shape)
    /// flush immediately.
    fn notice_edits(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        if document.is_locked() {
            return;
        }
        let edits = document.edits();
        let mut immediate_non_ink = false;
        if edits != self.edits {
            let delta = edits.saturating_sub(self.edits);
            self.edits = edits;
            let stale: Vec<usize> = self
                .lists
                .iter()
                .filter(|(page, list)| match list {
                    List::Building(_, revision) | List::Ready(_, _, revision) => {
                        *revision != document.revision(**page)
                    }
                    List::Failed => true,
                })
                .map(|(page, _)| *page)
                .collect();
            let is_pending_ink_only = self.ink_bake_deadline.is_some()
                && delta > 0
                && delta <= self.pending_ink_commits as u64
                && stale
                    .iter()
                    .all(|page| self.ink_bake_dirty.contains_key(page));
            if is_pending_ink_only {
                self.pending_ink_commits = self.pending_ink_commits.saturating_sub(delta as usize);
                self.deferred_ink_pages.extend(stale);
            } else {
                immediate_non_ink = true;
                self.pending_ink_commits = 0;
                self.ink_bake_deadline = None;
                self.ink_bake_deadline_ms.store(0, Ordering::SeqCst);
                self.ink_bake_dirty.clear();
                let mut pages: HashSet<usize> = std::mem::take(&mut self.deferred_ink_pages);
                pages.extend(stale);
                for ink in &mut self.ink {
                    if pages.contains(&ink.page) {
                        ink.committed = true;
                    }
                }
                for page in pages {
                    self.lists.remove(&page);
                    self.tiles.mark_page_stale(page);
                }
                self.refresh_popover_after_edit(&document);
            }
        }
        if !immediate_non_ink && self.is_ink_bake_due() {
            self.ink_bake_deadline = None;
            self.ink_bake_deadline_ms.store(0, Ordering::SeqCst);
            let mut pages: HashSet<usize> = std::mem::take(&mut self.deferred_ink_pages);
            // Also catch any page whose revision changed after its display list was built.
            for (&page, list) in &self.lists {
                let outdated = match list {
                    List::Building(_, revision) | List::Ready(_, _, revision) => {
                        *revision != document.revision(page)
                    }
                    List::Failed => true,
                };
                if outdated {
                    pages.insert(page);
                }
            }
            if !pages.is_empty() {
                for ink in &mut self.ink {
                    if pages.contains(&ink.page) {
                        ink.committed = true;
                    }
                }
                for page in pages {
                    self.lists.remove(&page);
                    if let Some(dirty) = self.ink_bake_dirty.remove(&page) {
                        self.tiles.mark_tiles_in_rect_stale(page, dirty);
                    } else {
                        self.tiles.mark_page_stale(page);
                    }
                }
                self.refresh_popover_after_edit(&document);
            }
            self.ink_bake_dirty.clear();
            self.pending_ink_commits = 0;
        }
    }

    /// The document was edited (the app's `edits` prop): the pages it changed are drawn again.
    pub fn edited(&mut self) {
        if self.is_active_inking() {
            return;
        }
        if self.ink_bake_deadline.is_some()
            && !self.is_ink_bake_due()
            && let Some(document) = &self.document
        {
            let delta = document.edits().saturating_sub(self.edits);
            if delta > 0 && delta <= self.pending_ink_commits as u64 {
                // Absorb our own ink commit without triggering a redundant full repaint; the
                // debounced ink-bake timer will refresh only the affected tiles once writing pauses.
                self.notice_edits();
                return;
            }
        }
        self.invalidate();
    }

    /// Reloads page layout, bounds, labels, and viewport after the open encrypted [`Document`]
    /// has been unlocked via [`Document::unlock`].
    pub fn unlocked(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        if document.is_locked() {
            return;
        }
        self.opening = None;
        self.reloading = None;
        self.measuring = None;
        self.reflowing = None;
        self.reflow_again = false;
        self.upgrading = None;
        self.upgrade_gen = 0;
        self.pending_upgrade_view = None;
        self.forget_pages();
        let page_box = self.view.page_box;
        let reflow = self.reflow_size();
        let reflow_style = self.reflow_style.clone();
        self.opening = self.in_background("open-document", move || {
            inspect_opened_document(document, page_box, reflow, reflow_style)
        });
        self.opened_at = self.opening.is_some().then(Instant::now);
    }

    /// Re-reads page bounds and labels from the already-reloaded document in place, clears stale
    /// tiles and cached page metadata, and preserves the reader's current page, scroll offset,
    /// zoom, layout, and rotation (clamping the page index if the reloaded file has fewer pages).
    pub fn reload(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        self.measuring = None;
        self.bounds_approximate = false;
        self.upgrading = None;
        self.upgrade_gen = 0;
        self.pending_upgrade_view = None;
        let saved = self.place().map(|place| SavedView {
            place,
            spec: self.view.spec,
            rotation: self.view.rotation,
        });
        let page_box = self.view.page_box;
        let reflow = self.reflow_size();
        let self_font_size = reflow.font_size;
        let reflow_style = self.reflow_style.clone();
        self.reloading = self.in_background("reload-document", move || {
            if document.is_locked() {
                return Ok(Reloaded {
                    locked: true,
                    bounds: Vec::new(),
                    labels: None,
                    reflow: None,
                    reflow_font_size: self_font_size,
                    reflow_style,
                    saved,
                });
            }
            document.reflow_with_style(reflow, &reflow_style, None)?;
            let is_pdf = document.is_editable();
            let mupdf = document.mupdf()?;
            let mupdf = mupdf.lock().map_err(|_| {
                document::Error::Io(std::io::Error::other("document lock poisoned"))
            })?;
            let is_reflowable = mupdf.is_reflowable()?;
            let reflow = is_reflowable.then_some(reflow);
            let probe = if is_reflowable {
                PageBoxProbe::Uniform
            } else if is_pdf {
                PageBoxProbe::PdfPrefix
            } else {
                PageBoxProbe::FirstOnly
            };
            let (bounds, _) = page_boxes_initial(&mupdf, page_box, probe)?;
            let labels = if bounds.len() <= MAX_EAGER_PAGE_LABELS {
                mupdf.page_labels().unwrap_or_else(|err| {
                    log::warn!("cannot read the page labels on reload: {err}");
                    None
                })
            } else {
                None
            };
            Ok(Reloaded {
                locked: false,
                bounds,
                labels,
                reflow,
                reflow_font_size: reflow.map_or(self_font_size, |r| r.font_size),
                reflow_style,
                saved,
            })
        });
    }

    /// Spawns a background watcher that wakes the canvas as soon as an in-progress Stage-2
    /// Markdown upgrade publishes a milestone or completes full compilation.
    ///
    /// Holds only a `Weak<Document>` and an opaque [`document::MarkdownUpgradeWaiter`] while
    /// waiting so closing a tab drops `Document` immediately and cancels Stage-2.
    fn start_markdown_upgrade_watcher(&mut self) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        if !document.needs_markdown_upgrade_sync(self.upgrade_gen) || self.upgrading.is_some() {
            return;
        }
        let Some(waiter) = document.markdown_upgrade_waiter() else {
            return;
        };
        let doc_weak = Arc::downgrade(document);
        let after_gen = self.upgrade_gen;
        let page_box = self.view.page_box;
        self.upgrading = self.in_background("upgrade-markdown", move || {
            let Some(step) = waiter.wait_step(after_gen) else {
                return Ok(None);
            };
            if step.generation == after_gen {
                return Ok(Some(Upgraded {
                    bounds: Vec::new(),
                    labels: None,
                    generation: step.generation,
                    done: step.done,
                }));
            }
            let Some(document) = doc_weak.upgrade() else {
                return Ok(None);
            };
            let mupdf = document.mupdf()?;
            let mupdf = mupdf.lock().expect("document lock poisoned");
            let (bounds, _) = page_boxes_initial(&mupdf, page_box, PageBoxProbe::Uniform)?;
            let labels = if bounds.len() <= MAX_EAGER_PAGE_LABELS {
                mupdf.page_labels().unwrap_or(None)
            } else {
                None
            };
            Ok(Some(Upgraded {
                bounds,
                labels,
                generation: step.generation,
                done: step.done,
            }))
        });
    }

    /// Seamlessly swaps in a completed Stage-2 progressive Markdown milestone or final PDF while
    /// preserving the reader's exact page, scroll offset, zoom, and any deferred restore target.
    fn take_upgraded(&mut self) -> bool {
        let Some(result) = take_sent(&mut self.upgrading, "upgrade-markdown") else {
            return false;
        };
        match result {
            Ok(Some(upgraded)) => {
                if upgraded.generation == self.upgrade_gen {
                    if upgraded.done {
                        self.pending_upgrade_view = None;
                    } else {
                        self.start_markdown_upgrade_watcher();
                    }
                    return false;
                }
                let current_saved = self.place().map(|place| SavedView {
                    place,
                    spec: self.view.spec,
                    rotation: self.view.rotation,
                });
                self.upgrade_gen = upgraded.generation;
                self.bounds = upgraded.bounds;
                self.bounds_approximate = false;
                self.forget_pages();
                let (w, h) = self.viewport_size();
                self.view.resized(w);
                self.layout = Layout::new(&self.shown_sizes(), self.view.spec);
                self.viewport.resize(w, h, &self.layout);
                self.report_pages(upgraded.labels);
                if !self.layout.is_empty() {
                    let target = if let Some(pending) = self.pending_upgrade_view.as_ref()
                        && pending.place.anchor.page < self.layout.len()
                    {
                        self.pending_upgrade_view.take()
                    } else if upgraded.done {
                        self.pending_upgrade_view.take().or(current_saved)
                    } else {
                        current_saved
                    };
                    if let Some(mut saved) = target {
                        let max_page = self.layout.len().saturating_sub(1);
                        saved.place.anchor.page = saved.place.anchor.page.min(max_page);
                        self.set_view(saved);
                    }
                } else if upgraded.done {
                    self.pending_upgrade_view = None;
                }
                if !upgraded.done {
                    self.start_markdown_upgrade_watcher();
                }
                true
            }
            Ok(None) => {
                self.pending_upgrade_view = None;
                false
            }
            Err(err) => {
                self.pending_upgrade_view = None;
                log::warn!("progressive markdown upgrade watcher failed: {err}");
                false
            }
        }
    }

    /// Applies refreshed page bounds/labels from an external reload while preserving view state.
    fn take_reloaded(&mut self) -> bool {
        let Some(result) = take_sent(&mut self.reloading, "reload-document") else {
            return false;
        };
        match result {
            Ok(reloaded) if reloaded.locked => {
                let path = self
                    .document
                    .as_ref()
                    .map(|doc| doc.path().to_string_lossy().into_owned())
                    .or_else(|| self.path.as_ref().map(|p| p.to_string_lossy().into_owned()))
                    .unwrap_or_default();
                self.measuring = None;
                self.bounds_approximate = false;
                self.bounds.clear();
                self.opened_at = None;
                self.reflow = None;
                self.applied_font_size = reloaded.reflow_font_size;
                self.applied_reflow_style = reloaded.reflow_style;
                self.layout = Layout::default();
                self.forget_pages();
                if let Some(document) = &self.document {
                    self.edits = document.edits();
                }
                self.emit(
                    "passwordRequired",
                    serde_json::json!({ "locked": true, "path": path }),
                );
                self.report_pages(None);
            }
            Ok(reloaded) => {
                let saved_popover = self.take_popover_for_reload();
                self.measuring = None;
                self.bounds_approximate = false;
                self.bounds = reloaded.bounds;
                if self.bounds.is_empty() {
                    self.opened_at = None;
                }
                self.reflow = reloaded.reflow;
                self.applied_font_size = reloaded.reflow_font_size;
                self.applied_reflow_style = reloaded.reflow_style;
                self.forget_pages();
                if let Some(document) = &self.document {
                    self.edits = document.edits();
                }
                let (w, h) = self.viewport_size();
                self.view.resized(w);
                self.layout = Layout::new(&self.shown_sizes(), self.view.spec);
                self.viewport.resize(w, h, &self.layout);
                self.emit("passwordRequired", serde_json::json!({ "locked": false }));
                self.report_pages(reloaded.labels);
                if !self.layout.is_empty() {
                    match reloaded.saved {
                        Some(mut saved) => {
                            let max_page = self.layout.len().saturating_sub(1);
                            saved.place.anchor.page = saved.place.anchor.page.min(max_page);
                            self.set_view(saved);
                        }
                        None => {
                            self.viewport.relayout(None, &self.layout);
                        }
                    }
                }
                self.restore_popover_after_reload(saved_popover);
            }
            Err(err) => log::warn!("cannot reload {:?}: {err}", self.path),
        }
        true
    }

    /// The device is gone: its images go with it; the next frame makes a new one.
    fn lose_device(&mut self) {
        self.host.lose_device();
        self.grain = None;
        self.tiles.clear();
        self.refhover.forget();
    }

    /// How strongly the paper's grain shows over the pages (R.23): 0 for none, up to 1 (the `paperTexture` prop).
    pub fn set_paper_texture(&mut self, strength: f32) {
        let strength = strength.clamp(0.0, 1.0);
        if strength != self.paper_texture {
            self.paper_texture = strength;
            self.invalidate();
        }
    }

    /// Uploads the grain when it is wanted and isn't there yet (first use, or a new device).
    fn upload_grain(&mut self) {
        if self.paper_texture <= 0.0 || self.grain.is_some() || !self.host.can_upload() {
            return;
        }
        match ecclesia_core::darkmode::paper::grain_pixmap() {
            Ok(pixmap) => self.grain = self.host.upload(&pixmap).map(|(image, _)| image),
            Err(err) => log::warn!("paper texture: {err}"),
        }
    }

    /// Draws `rgb` (`0xRRGGBB`) behind the pages: the theme's page area (K.17).
    pub fn set_background(&mut self, rgb: u32) {
        if self.background != rgb {
            self.background = rgb;
            self.invalidate();
        }
    }

    /// Draws the pages in `colors` (`None`: their own), rendering them again (R.14).
    pub fn set_page_colors(&mut self, colors: Option<PageColors>) {
        if self.page_colors != colors {
            let before = self.effective_page_colors();
            self.page_colors = colors;
            if self.effective_page_colors() != before {
                self.tiles.clear();
                self.rerender_open_popover();
                self.invalidate();
            }
        }
    }

    /// A page's colour before its tiles arrive, `0xRRGGBB`.
    fn paper(&self) -> u32 {
        self.effective_page_colors().map_or(PAPER, |colors| {
            let [r, g, b] = colors.paper.map(u32::from);
            r << 16 | g << 8 | b
        })
    }

    /// How highlights lie over the pages: translucent on dark paper, where darkest-wins would not show.
    fn wash(&self) -> Wash {
        match self.effective_page_colors() {
            Some(colors) if is_dark(colors.paper) => Wash::Translucent,
            _ => Wash::Darkest,
        }
    }

    /// Asks for a frame.
    pub fn invalidate(&self) {
        self.host.invalidate();
    }
}

/// Whether `[r, g, b]` is a dark colour: its luminance is below the middle.
fn is_dark([r, g, b]: [u8; 3]) -> bool {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b) < 128.0
}

/// Returns the bounding union of up to two optional rectangles.
fn union_opt_rects(a: Option<crate::Rect>, b: Option<crate::Rect>) -> Option<crate::Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Some(crate::Rect {
            x0: a.x0.min(b.x0),
            y0: a.y0.min(b.y0),
            x1: a.x1.max(b.x1),
            y1: a.y1.max(b.y1),
        }),
        (Some(r), None) | (None, Some(r)) => Some(r),
        (None, None) => None,
    }
}

/// Union bounding box (in page points) covering all `quads`, or `None` when empty.
fn union_quad_bounds(quads: &[ecclesia_mupdf::Quad]) -> Option<PageRect> {
    let mut points = quads.iter().flat_map(|q| [q.ul, q.ur, q.ll, q.lr]);
    let first = points.next()?;
    let mut rect = PageRect {
        x0: first.x,
        y0: first.y,
        x1: first.x,
        y1: first.y,
    };
    for p in points {
        rect.x0 = rect.x0.min(p.x);
        rect.y0 = rect.y0.min(p.y);
        rect.x1 = rect.x1.max(p.x);
        rect.y1 = rect.y1.max(p.y);
    }
    Some(rect)
}

/// Which way to zoom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomChange {
    /// A step closer.
    In,
    /// A step back.
    Out,
}

/// Maximum page count for sending per-page `[width, height]` arrays in the `"pages"` JSON event.
/// Above this threshold (or whenever all pages share the same size), `"defaultSize"` is emitted
/// instead so 100k-1M page PDFs never serialize hundreds of megabytes of JSON.
const MAX_PER_PAGE_EVENT_SIZES: usize = 4_096;

/// Maximum page count for eager full-document `/PageLabels` extraction on open/reload.
const MAX_EAGER_PAGE_LABELS: usize = 20_000;

/// Maximum page count for eager background `page_boxes` scanning across every page.
const MAX_DEFERRED_MEASURE_PAGES: usize = 4_096;

/// What a background thread sent on `slot`, once it has; the slot empties then, or when the thread died.
fn take_sent<T>(slot: &mut Option<Receiver<T>>, thread: &str) -> Option<T> {
    let received = slot.as_ref()?.try_recv();
    match received {
        Ok(value) => {
            *slot = None;
            Some(value)
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            log::error!("the {thread} thread stopped");
            *slot = None;
            None
        }
    }
}

/// Every page's `page_box`, read without loading the pages where the format allows (K.6, item 1).
fn page_boxes(
    document: &ecclesia_mupdf::Document,
    page_box: PageBox,
) -> ecclesia_mupdf::Result<Vec<PageRect>> {
    (0..document.page_count()?)
        .map(|index| document.page_box(index, page_box))
        .collect()
}

/// Strategy for reading initial page boxes when opening or upgrading a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageBoxProbe {
    /// All pages share Page 0's dimensions (reflowable books and fixed-A4 Markdown PDFs).
    Uniform,
    /// PDFs: probe up to the first 32 pages eagerly and seed the rest from Page 0.
    PdfPrefix,
    /// Non-PDF variable-size formats: probe Page 0 eagerly and measure the rest lazily.
    FirstOnly,
}

/// Reads initial page boxes in constant `O(1)` time so Page 0 renders immediately across every
/// filetype (PDF, Markdown, EPUB, CBZ/CBR, OFD, XPS, multi-page TIFF, HTML/FB2/MOBI).
///
/// Returns `(bounds, approximate)`: when `approximate` is `true`, pages beyond the initial prefix
/// are seeded with Page 0's exact box and refined lazily in the background after Page 0 paints.
fn page_boxes_initial(
    document: &ecclesia_mupdf::Document,
    page_box: PageBox,
    probe: PageBoxProbe,
) -> ecclesia_mupdf::Result<(Vec<PageRect>, bool)> {
    let count = document.page_count()?;
    if count == 0 {
        return Ok((Vec::new(), false));
    }
    let first = document.page_box(0, page_box)?;
    if probe == PageBoxProbe::Uniform || count == 1 {
        return Ok((vec![first; count], false));
    }
    let prefix = match probe {
        PageBoxProbe::PdfPrefix => count.min(32),
        PageBoxProbe::FirstOnly => 1,
        PageBoxProbe::Uniform => unreachable!(),
    };
    let mut bounds = Vec::with_capacity(count);
    bounds.push(first);
    for index in 1..prefix {
        bounds.push(document.page_box(index, page_box)?);
    }
    if prefix < count {
        bounds.resize(count, first);
        Ok((bounds, true))
    } else {
        Ok((bounds, false))
    }
}

/// Opens `path`, or takes it from the registry if it is open, lays a reflowable book out on `reflow`'s pages (R.28),
/// and reads initial page sizes and the reading direction (on a background thread).
// shortcut: two views of one book share its layout, so the last to lay it out wins; per-view layouts would need a
// MuPDF document each (V.1's split views).
fn open_document(
    path: &Path,
    page_box: PageBox,
    reflow: Reflow,
    reflow_style: ReflowStyle,
) -> document::Result<Opened> {
    let document =
        registry().open_with_style_progressive(path, Some(reflow.font_size), &reflow_style)?;
    inspect_opened_document(document, page_box, reflow, reflow_style)
}

/// Reads initial page boxes, direction, and labels from an already-opened [`Document`], or returns
/// a locked [`Opened`] payload without touching MuPDF page APIs when `document.is_locked()`.
fn inspect_opened_document(
    document: Arc<Document>,
    page_box: PageBox,
    reflow: Reflow,
    reflow_style: ReflowStyle,
) -> document::Result<Opened> {
    if document.is_locked() {
        return Ok(Opened {
            document,
            locked: true,
            bounds: Vec::new(),
            bounds_approximate: false,
            right_to_left: false,
            labels: None,
            reflow: None,
            reflow_font_size: reflow.font_size,
            reflow_style,
        });
    }
    document.reflow_with_style(reflow, &reflow_style, None)?;
    let reflow_font_size = reflow.font_size;
    let is_pdf = document.is_editable();
    let is_markdown = !is_pdf && ecclesia_core::markdown_pdf::is_markdown_path(document.path());
    let (bounds, bounds_approximate, right_to_left, labels, reflow) = {
        let mupdf = document.mupdf()?;
        let mupdf = mupdf
            .lock()
            .map_err(|_| document::Error::Io(std::io::Error::other("document lock poisoned")))?;
        let is_reflowable = mupdf.is_reflowable()?;
        let reflow = is_reflowable.then_some(reflow);
        let probe = if is_reflowable || is_markdown {
            PageBoxProbe::Uniform
        } else if is_pdf {
            PageBoxProbe::PdfPrefix
        } else {
            PageBoxProbe::FirstOnly
        };
        let (bounds, bounds_approximate) = page_boxes_initial(&mupdf, page_box, probe)?;
        let right_to_left = mupdf.reads_right_to_left().unwrap_or_else(|err| {
            log::warn!("cannot read the reading direction: {err}");
            false
        });
        let labels = if bounds.len() <= MAX_EAGER_PAGE_LABELS {
            mupdf.page_labels().unwrap_or_else(|err| {
                log::warn!("cannot read the page labels: {err}");
                None
            })
        } else {
            None
        };
        (bounds, bounds_approximate, right_to_left, labels, reflow)
    };
    Ok(Opened {
        document,
        locked: false,
        bounds,
        bounds_approximate,
        right_to_left,
        labels,
        reflow,
        reflow_font_size,
        reflow_style,
    })
}

/// Writes `samples`, a finished stroke's, to a new pen session file in `dir`, off the UI thread (plan §16).
fn record_ink(dir: std::path::PathBuf, samples: Vec<Sample>) {
    std::thread::spawn(move || {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let path = dir.join(format!("ink-{stamp}.session"));
        let session = Session {
            strokes: vec![samples],
        };
        if let Err(err) = std::fs::write(&path, session.to_text()) {
            log::warn!("ink: cannot record {}: {err}", path.display());
        }
    });
}

/// The points `pen`'s stroke is saved with: smoothed as its pen does, or, when `auto_shapes` is
/// enabled, the pen was `held` still at its end, and the stroke is a shape drawn by hand, that
/// shape drawn true at the stroke's mean width (H.10).
fn finished_points(pen: &PenStroke, held: bool, auto_shapes: bool) -> Vec<InkPoint> {
    let smoothed = pen.with.finish(&pen.stroke, SMOOTH_TOLERANCE);
    if !held || !auto_shapes {
        return smoothed;
    }
    let outline: Vec<ecclesia_ink::erase::Point> = smoothed
        .iter()
        .map(|p| ecclesia_ink::erase::Point { x: p.x, y: p.y })
        .collect();
    let Some(shape) = shapes::recognize(&outline) else {
        return smoothed;
    };
    let width = smoothed.iter().map(|p| p.width).sum::<f32>() / smoothed.len().max(1) as f32;
    log::debug!("ink: held still, drawn as a {:?}", shape.kind());
    shape
        .path()
        .into_iter()
        .map(|p| InkPoint {
            x: p.x,
            y: p.y,
            width,
        })
        .collect()
}

/// Midpoint between two screen-space ink samples `(x, y, width)`.
fn ink_midpoint(a: InkPixel, b: InkPixel) -> InkPixel {
    ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5, (a.2 + b.2) * 0.5)
}

/// Computes a deterministic non-zero cache key representing the screen projection of `page`.
fn stroke_view_key(
    viewport: &Viewport,
    layout: &Layout,
    rotation: ecclesia_core::transform::Rotation,
    page: usize,
) -> u64 {
    let vis = viewport.visible();
    let page_rect = layout.page(page).unwrap_or_default();
    let rot: u64 = match rotation {
        ecclesia_core::transform::Rotation::Upright => 0,
        ecclesia_core::transform::Rotation::Clockwise => 1,
        ecclesia_core::transform::Rotation::UpsideDown => 2,
        ecclesia_core::transform::Rotation::Anticlockwise => 3,
    };
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for word in [
        page as u64,
        u64::from(vis.x0.to_bits()),
        u64::from(vis.y0.to_bits()),
        u64::from(viewport.scale().to_bits()),
        rot,
        u64::from(viewport.width().to_bits()),
        u64::from(viewport.height().to_bits()),
        u64::from(page_rect.x0.to_bits()),
        u64::from(page_rect.y0.to_bits()),
    ] {
        h ^= word;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h | 1
}

impl<H: Host> Drop for PageCanvas<H> {
    fn drop(&mut self) {
        self.ink_bake_deadline_ms.store(0, Ordering::SeqCst);
    }
}

/// A stroke through `points` as quads, one per segment, each as wide as its first point (a lone point is a square): a
/// highlighter's chisel, drawn darkest-wins so overlapping quads don't darken twice.
fn segment_quads(points: &[InkPixel]) -> Vec<ScreenQuad> {
    let quad = |(x0, y0, w): InkPixel, (x1, y1): (f32, f32)| {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let length = dx.hypot(dy);
        let half = w / 2.0;
        let (ux, uy) = if length > 0.0 {
            (dx / length * half, dy / length * half)
        } else {
            (half, 0.0)
        };
        // Across the segment, and half a width past each end, so joins have no gaps.
        let (nx, ny) = (-uy, ux);
        [
            (x0 - ux + nx, y0 - uy + ny),
            (x1 + ux + nx, y1 + uy + ny),
            (x1 + ux - nx, y1 + uy - ny),
            (x0 - ux - nx, y0 - uy - ny),
        ]
    };
    match points {
        [] => Vec::new(),
        [only] => vec![quad(*only, (only.0, only.1))],
        _ => points
            .windows(2)
            .map(|pair| quad(pair[0], (pair[1].0, pair[1].1)))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use super::{Cursor, PageCanvas, PenSample, ZoomChange, segment_quads, union_quad_bounds};
    use crate::Rect;
    use crate::layout::{Layout, PageSize, Spec};
    use crate::page::clicks::ClickLimits;
    use crate::page::host::{Host, InkPixel, Quad, Wake, Wash};
    use crate::page::pen_pointer::{PenPointerConfig, PenPointerStyle};
    use crate::page::placement::Placement;
    use crate::viewport::{MAX_ZOOM, MIN_ZOOM, ZoomMode};
    use ecclesia_core::document::Document;
    use ecclesia_core::render::Priority;
    use ecclesia_core::shared::pool;
    use ecclesia_mupdf::{PageBox, PagePoint, PageRect, Pixmap, Quad as PageQuad};
    use ecclesia_text::{Granularity, Selection, TextPos};
    use nsh_core::JsonValue;

    /// A test host that records uploaded tile pixels and every draw call, and starts without a
    /// graphics device until `begin()` is called (matching `WinHost`).
    struct RecordingHost {
        size: (f32, f32),
        device_ready: bool,
        wake_tx: mpsc::Sender<()>,
        draws: Vec<(Rect, usize)>,
        events: std::cell::RefCell<Vec<(String, JsonValue)>>,
        polylines: Vec<(Vec<InkPixel>, u32, f32)>,
        invalidated_rects: std::cell::RefCell<Vec<Rect>>,
        pointer_draws: usize,
        laser_strokes_drawn: Vec<(Vec<(f32, f32)>, crate::page::host::LaserStrokeStyle)>,
        laser_cursors_drawn: Vec<crate::page::host::LaserCursorStyle>,
    }

    struct TileImage {
        non_white_pixels: usize,
    }

    impl RecordingHost {
        fn new(width: f32, height: f32) -> (Self, mpsc::Receiver<()>) {
            let (wake_tx, wake_rx) = mpsc::channel();
            (
                Self {
                    size: (width, height),
                    device_ready: false,
                    wake_tx,
                    draws: Vec::new(),
                    events: std::cell::RefCell::new(Vec::new()),
                    polylines: Vec::new(),
                    invalidated_rects: std::cell::RefCell::new(Vec::new()),
                    pointer_draws: 0,
                    laser_strokes_drawn: Vec::new(),
                    laser_cursors_drawn: Vec::new(),
                },
                wake_rx,
            )
        }

        fn take_events(&self) -> Vec<(String, JsonValue)> {
            std::mem::take(&mut *self.events.borrow_mut())
        }

        fn take_invalidated_rects(&self) -> Vec<Rect> {
            std::mem::take(&mut *self.invalidated_rects.borrow_mut())
        }
    }

    impl Host for RecordingHost {
        type Image = TileImage;
        type Error = &'static str;

        fn size(&self) -> (f32, f32) {
            self.size
        }

        fn invalidate(&self) {}

        fn invalidate_rect(&self, rect: Rect) {
            self.invalidated_rects.borrow_mut().push(rect);
        }

        fn emit(&self, name: &str, data: JsonValue) {
            self.events.borrow_mut().push((name.to_owned(), data));
        }

        fn waker(&self) -> Wake {
            let tx = self.wake_tx.clone();
            Box::new(move || {
                let _ = tx.send(());
            })
        }

        fn can_upload(&self) -> bool {
            self.device_ready
        }

        fn upload(&mut self, pixmap: &Pixmap) -> Option<(Self::Image, usize)> {
            let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
            let n = pixmap.components();
            let stride = pixmap.stride();
            let mut non_white = 0usize;
            for row in pixmap.samples().chunks_exact(stride).take(h) {
                for px in row[..w * n].chunks_exact(n) {
                    if px[0] < 245 || px[1] < 245 || px[2] < 245 {
                        non_white += 1;
                    }
                }
            }
            Some((
                TileImage {
                    non_white_pixels: non_white,
                },
                w * h * 4,
            ))
        }

        fn begin(&mut self, _width: f32, _height: f32) -> Result<(), Self::Error> {
            self.device_ready = true;
            self.draws.clear();
            self.polylines.clear();
            self.pointer_draws = 0;
            self.laser_strokes_drawn.clear();
            self.laser_cursors_drawn.clear();
            Ok(())
        }

        fn end(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }

        fn resize(&mut self, width: u32, height: u32) -> Result<(), Self::Error> {
            self.size = (width as f32, height as f32);
            Ok(())
        }

        fn lose_device(&mut self) {
            self.device_ready = false;
        }

        fn clear(&mut self, _rgb: u32) {}

        fn fill(&mut self, _rect: &Rect, _rgb: u32) -> Result<(), Self::Error> {
            Ok(())
        }

        fn image(&mut self, image: &Self::Image, dest: &Rect) {
            self.draws.push((*dest, image.non_white_pixels));
        }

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

        fn polyline(&mut self, points: &[InkPixel], rgb: u32) -> Result<(), Self::Error> {
            self.polylines.push((points.to_vec(), rgb, 1.0));
            Ok(())
        }

        fn polyline_alpha(
            &mut self,
            points: &[InkPixel],
            rgb: u32,
            alpha: f32,
        ) -> Result<(), Self::Error> {
            self.polylines.push((points.to_vec(), rgb, alpha));
            Ok(())
        }

        fn fill_circle(
            &mut self,
            _center: (f32, f32),
            _radius: f32,
            _rgb: u32,
            _alpha: f32,
        ) -> Result<(), Self::Error> {
            self.pointer_draws += 1;
            Ok(())
        }

        fn stroke_circle(
            &mut self,
            _center: (f32, f32),
            _radius: f32,
            _width: f32,
            _rgb: u32,
            _alpha: f32,
        ) -> Result<(), Self::Error> {
            self.pointer_draws += 1;
            Ok(())
        }

        fn stroke_segment(
            &mut self,
            _from: (f32, f32),
            _to: (f32, f32),
            _width: f32,
            _rgb: u32,
            _alpha: f32,
        ) -> Result<(), Self::Error> {
            self.pointer_draws += 1;
            Ok(())
        }

        fn fill_polygon(
            &mut self,
            _points: &[(f32, f32)],
            _rgb: u32,
            _alpha: f32,
        ) -> Result<(), Self::Error> {
            self.pointer_draws += 1;
            Ok(())
        }

        fn draw_laser_stroke(
            &mut self,
            points: &[(f32, f32)],
            style: crate::page::host::LaserStrokeStyle,
        ) -> Result<(), Self::Error> {
            self.laser_strokes_drawn.push((points.to_vec(), style));
            Ok(())
        }

        fn draw_laser_cursor(
            &mut self,
            style: crate::page::host::LaserCursorStyle,
        ) -> Result<(), Self::Error> {
            self.laser_cursors_drawn.push(style);
            Ok(())
        }
    }

    fn pump_until_drawn(
        canvas: &mut PageCanvas<RecordingHost>,
        wake_rx: &mpsc::Receiver<()>,
        timeout: Duration,
    ) -> (usize, usize) {
        let deadline = Instant::now() + timeout;
        canvas.paint();
        while Instant::now() < deadline {
            let _ = wake_rx.recv_timeout(Duration::from_millis(25));
            while wake_rx.try_recv().is_ok() {}
            canvas.jobs_done();
            canvas.paint();
            let needed = crate::tiles::visible_tiles(&canvas.layout, &canvas.viewport);
            let all_ready =
                !needed.is_empty() && needed.iter().all(|k| canvas.tiles.ready(k).is_some());
            let tiles = canvas.host().draws.len();
            let ink_pixels: usize = canvas.host().draws.iter().map(|(_, n)| *n).sum();
            if all_ready && tiles > 0 && ink_pixels > 0 {
                return (tiles, ink_pixels);
            }
        }
        let tiles = canvas.host().draws.len();
        let ink_pixels: usize = canvas.host().draws.iter().map(|(_, n)| *n).sum();
        (tiles, ink_pixels)
    }

    fn synthetic_canvas(
        width: f32,
        height: f32,
    ) -> (PageCanvas<RecordingHost>, mpsc::Receiver<()>) {
        let (host, wake_rx) = RecordingHost::new(width, height);
        let mut canvas = PageCanvas::new(host, 1.0);
        let page = PageRect {
            x0: 0.0,
            y0: 0.0,
            x1: 600.0,
            y1: 800.0,
        };
        canvas.bounds = vec![page, page];
        canvas.layout = Layout::new(
            &[
                PageSize {
                    width: 600.0,
                    height: 800.0,
                },
                PageSize {
                    width: 600.0,
                    height: 800.0,
                },
            ],
            Spec::default(),
        );
        canvas.viewport.resize(width, height, &canvas.layout);
        canvas.viewport.set_zoom(1.0, &canvas.layout);
        (canvas, wake_rx)
    }

    #[test]
    fn toggle_zoom_cycles_fit_modes_and_from_custom() {
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::Custom);

        canvas.toggle_zoom();
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::FitPage);

        canvas.toggle_zoom();
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::FitWidth);

        canvas.toggle_zoom();
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::FitHeight);

        canvas.toggle_zoom();
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::FitPage);

        canvas.command("toggleZoom", &JsonValue::Null);
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::FitWidth);
    }

    #[test]
    fn set_zoom_percent_clamps_applies_and_ignores_invalid_values() {
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);

        canvas.set_zoom_percent(150.0);
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::Custom);
        assert!((canvas.viewport.zoom() - 1.5).abs() < 1e-4);

        canvas.set_zoom_percent(2.0);
        assert!((canvas.viewport.zoom() - 0.1).abs() < 1e-4);

        canvas.set_zoom_percent(10_000.0);
        assert!((canvas.viewport.zoom() - MAX_ZOOM).abs() < 1e-4);

        for invalid in [0.0, -50.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            canvas.set_zoom_percent(invalid);
            assert!(
                (canvas.viewport.zoom() - MAX_ZOOM).abs() < 1e-4,
                "invalid zoom {invalid} must be ignored"
            );
        }

        canvas.command("setZoom", &serde_json::json!({ "percent": 225.0 }));
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::Custom);
        assert!((canvas.viewport.zoom() - 2.25).abs() < 1e-4);

        // Missing or non-numeric `percent` leaves zoom unchanged.
        canvas.command("setZoom", &serde_json::json!({}));
        assert!((canvas.viewport.zoom() - 2.25).abs() < 1e-4);
    }

    #[test]
    fn union_quad_bounds_merges_quads_and_handles_empty() {
        assert_eq!(union_quad_bounds(&[]), None);
        let q1 = PageQuad {
            ul: PagePoint { x: 20.0, y: 30.0 },
            ur: PagePoint { x: 100.0, y: 30.0 },
            ll: PagePoint { x: 20.0, y: 42.0 },
            lr: PagePoint { x: 100.0, y: 42.0 },
        };
        let q2 = PageQuad {
            ul: PagePoint { x: 10.0, y: 45.0 },
            ur: PagePoint { x: 140.0, y: 45.0 },
            ll: PagePoint { x: 10.0, y: 60.0 },
            lr: PagePoint { x: 140.0, y: 60.0 },
        };
        assert_eq!(
            union_quad_bounds(&[q1, q2]),
            Some(PageRect {
                x0: 10.0,
                y0: 30.0,
                x1: 140.0,
                y1: 60.0,
            })
        );
    }

    #[test]
    fn zoom_to_selection_falls_back_to_fit_width_when_empty() {
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::Custom);

        canvas.zoom_to_selection();
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::FitWidth);

        // Collapsed text selection also falls back to FitWidth.
        canvas.set_zoom_percent(100.0);
        canvas.selection = Some(Selection {
            anchor: TextPos { page: 0, index: 5 },
            focus: TextPos { page: 0, index: 5 },
            granularity: Granularity::Char,
        });
        canvas.command("zoomToSelection", &JsonValue::Null);
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::FitWidth);
    }

    #[test]
    fn zoom_to_selection_zooms_and_centers_block_selection() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let doc = Arc::new(Document::open(&path).expect("corpus pdf opens"));
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        canvas.document = Some(doc);
        canvas.set_block_select(true);

        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        let limits = ClickLimits {
            time: 500,
            width: 4,
            height: 4,
        };
        let sx0 = (page0.x0 + 200.0) as i32;
        let sy0 = (page0.y0 + 300.0) as i32;
        let sx1 = (page0.x0 + 400.0) as i32;
        let sy1 = (page0.y0 + 400.0) as i32;
        assert!(canvas.mouse_down(sx0, sy0, 100, limits));
        canvas.mouse_moved(Some((sx1, sy1)));
        assert!(canvas.mouse_up(sx1, sy1));
        assert!(canvas.has_block_selection());

        let region = canvas.block_regions()[0];
        let sel_w = region.rect.x1 - region.rect.x0;
        let sel_h = region.rect.y1 - region.rect.y0;
        let expected_zoom = ((800.0 * 0.85) / sel_w)
            .min((1000.0 * 0.85) / sel_h)
            .clamp(MIN_ZOOM, MAX_ZOOM);

        canvas.command("zoomToSelection", &JsonValue::Null);
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::Custom);
        assert!(
            (canvas.viewport.zoom() - expected_zoom).abs() < 1e-3,
            "expected zoom {expected_zoom}, got {}",
            canvas.viewport.zoom()
        );

        let placement = Placement::of_page(
            &canvas.layout,
            &canvas.bounds,
            canvas.view.rotation,
            region.page,
        )
        .expect("page placement");
        let (cx, cy) = placement.to_layout(PagePoint {
            x: (region.rect.x0 + region.rect.x1) / 2.0,
            y: (region.rect.y0 + region.rect.y1) / 2.0,
        });
        let (screen_x, screen_y) = canvas.viewport.to_screen_point(cx, cy);
        assert!(
            (screen_x - 400.0).abs() < 1.0 && (screen_y - 500.0).abs() < 1.0,
            "expected selection center at (400, 500), got ({screen_x}, {screen_y})"
        );
    }

    #[test]
    fn zoom_to_selection_zooms_text_selection() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let doc = Arc::new(Document::open(&path).expect("corpus pdf opens"));
        let mupdf = doc.mupdf().expect("mupdf");
        let page_box = {
            let guard = mupdf.lock().expect("document lock");
            guard.page_box(0, PageBox::Crop).expect("page 0 box")
        };
        let (host, wake_rx) = RecordingHost::new(800.0, 1000.0);
        let mut canvas = PageCanvas::new(host, 1.0);
        canvas.document = Some(doc);
        canvas.bounds = vec![page_box];
        canvas.layout = Layout::new(
            &[PageSize {
                width: page_box.x1 - page_box.x0,
                height: page_box.y1 - page_box.y0,
            }],
            Spec::default(),
        );
        canvas.viewport.resize(800.0, 1000.0, &canvas.layout);
        canvas.viewport.set_zoom(1.0, &canvas.layout);

        let waker = Arc::clone(&canvas.waker);
        canvas.texts.request(0..=0, |page| {
            let job = pool().read_text(&mupdf, page, Priority::PageText);
            let waker = Arc::clone(&waker);
            job.when_done(move || waker.wake());
            job
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while canvas.texts.get(0).is_none() && Instant::now() < deadline {
            let _ = wake_rx.recv_timeout(Duration::from_millis(25));
            canvas.texts.take_done();
        }
        let text = canvas.texts.get(0).expect("page 0 text loaded");
        assert!(!text.is_empty(), "expected text on page 0");
        let selection = Selection {
            anchor: TextPos { page: 0, index: 0 },
            focus: TextPos {
                page: 0,
                index: text.len().min(20),
            },
            granularity: Granularity::Char,
        };
        let range = selection.range_on(0, text).expect("selection range");
        let rect = union_quad_bounds(&text.highlight(range)).expect("selection quads");
        let expected_zoom = ((800.0 * 0.85) / (rect.x1 - rect.x0))
            .min((1000.0 * 0.85) / (rect.y1 - rect.y0))
            .clamp(MIN_ZOOM, MAX_ZOOM);

        canvas.selection = Some(selection);
        canvas.zoom_to_selection();
        assert_eq!(canvas.viewport.zoom_mode(), ZoomMode::Custom);
        assert!(
            (canvas.viewport.zoom() - expected_zoom).abs() < 1e-3,
            "expected zoom {expected_zoom}, got {}",
            canvas.viewport.zoom()
        );
    }

    #[test]
    fn a_highlighter_preview_covers_each_segment() {
        let quads = segment_quads(&[(0.0, 0.0, 4.0), (10.0, 0.0, 4.0)]);
        assert_eq!(
            quads,
            vec![[(-2.0, 2.0), (12.0, 2.0), (12.0, -2.0), (-2.0, -2.0)]]
        );
        assert_eq!(segment_quads(&[(5.0, 5.0, 2.0)]).len(), 1);
        assert!(segment_quads(&[]).is_empty());
    }

    #[test]
    fn corpus_pdfs_render_non_blank_tiles_through_resize_scroll_and_zoom() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        for name in ["zlib-manual.pdf", "base14-outline-annot.pdf"] {
            let path = corpus.join(name);
            let (host, wake_rx) = RecordingHost::new(1600.0, 1200.0);
            let mut canvas = PageCanvas::new(host, 144.0 / 72.0);
            canvas.open(Some(&path));
            let (tiles, ink_pixels) =
                pump_until_drawn(&mut canvas, &wake_rx, Duration::from_secs(15));
            assert!(tiles > 0, "{name}: expected visible tiles to be drawn");
            assert!(
                ink_pixels > 100,
                "{name}: expected non-blank PDF text/ink pixels, got {ink_pixels}"
            );
            // Resize larger (e.g. maximized 4K pane), scroll, and zoom in.
            canvas.resize(3000, 1986, 144.0 / 72.0);
            let (resized_tiles, resized_ink) =
                pump_until_drawn(&mut canvas, &wake_rx, Duration::from_secs(15));
            assert!(
                resized_tiles >= tiles && resized_ink > 100,
                "{name}: resized 3000x1986 viewport should draw full non-blank tiles ({resized_tiles} tiles, {resized_ink} ink px)"
            );
            let max_x1 = canvas
                .host()
                .draws
                .iter()
                .map(|(r, _)| r.x1)
                .fold(0.0_f32, f32::max);
            assert!(
                max_x1 > 2000.0,
                "{name}: tiles must span past 2000px on a 3000px viewport, got max_x1={max_x1} across {} draws",
                canvas.host().draws.len()
            );
            canvas.scroll_by(0.0, 300.0);
            canvas.zoom_step(ZoomChange::In);
            let (zoomed_tiles, zoomed_ink) =
                pump_until_drawn(&mut canvas, &wake_rx, Duration::from_secs(15));
            assert!(
                zoomed_tiles > 0 && zoomed_ink > 0,
                "{name}: scrolled/zoomed view should render non-blank tiles"
            );
            // Simulate device loss while tiles are in flight: next paint must recover and upload.
            canvas.host_mut().lose_device();
            assert!(!canvas.host().can_upload());
            let (recovered_tiles, recovered_ink) =
                pump_until_drawn(&mut canvas, &wake_rx, Duration::from_secs(15));
            assert!(
                recovered_tiles > 0 && recovered_ink > 0,
                "{name}: device-loss recovery should re-upload and draw non-blank tiles"
            );
        }
    }

    #[test]
    fn zoom_actions_emit_view_effective_zoom_immediately() {
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        let _ = canvas.host().take_events();

        // Ctrl++ / zoom_step immediately emits view with effectiveZoom == 125.0.
        canvas.zoom_step(ZoomChange::In);
        let events = canvas.host().take_events();
        let view = events
            .iter()
            .rev()
            .find(|(name, _)| name == "view")
            .map(|(_, data)| data)
            .expect("zoom_step must immediately emit view");
        let pct = view["effectiveZoom"].as_f64().expect("effectiveZoom");
        assert!((pct - 125.0).abs() < 0.2, "expected 125%, got {pct}");

        // Ctrl+mouse wheel (zoom_about) immediately emits updated effectiveZoom.
        canvas.zoom_about(1.2, 400.0, 500.0);
        let events = canvas.host().take_events();
        let view = events
            .iter()
            .rev()
            .find(|(name, _)| name == "view")
            .map(|(_, data)| data)
            .expect("zoom_about must immediately emit view");
        let pct = view["effectiveZoom"].as_f64().expect("effectiveZoom");
        assert!((pct - 150.0).abs() < 0.5, "expected ~150%, got {pct}");

        // Direct set_zoom_percent immediately emits exact effectiveZoom.
        canvas.set_zoom_percent(213.0);
        let events = canvas.host().take_events();
        let view = events
            .iter()
            .rev()
            .find(|(name, _)| name == "view")
            .map(|(_, data)| data)
            .expect("set_zoom_percent must immediately emit view");
        let pct = view["effectiveZoom"].as_f64().expect("effectiveZoom");
        assert!((pct - 213.0).abs() < 0.2, "expected 213%, got {pct}");

        // Ctrl+- / zoom_step Out immediately steps down.
        canvas.zoom_step(ZoomChange::Out);
        let events = canvas.host().take_events();
        let view = events
            .iter()
            .rev()
            .find(|(name, _)| name == "view")
            .map(|(_, data)| data)
            .expect("zoom_step Out must immediately emit view");
        let pct = view["effectiveZoom"].as_f64().expect("effectiveZoom");
        assert!((pct - 200.0).abs() < 0.2, "expected 200%, got {pct}");
    }

    #[test]
    fn write_mode_subpixel_drag_draws_live_commits_ink_and_retains_without_flicker() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let doc = Arc::new(Document::open(&path).expect("corpus pdf opens"));
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        canvas.document = Some(doc);
        canvas.set_write_mode(true);
        let _ = canvas.host().take_events();

        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        let limits = ClickLimits {
            time: 500,
            width: 4,
            height: 4,
        };
        let x0 = page0.x0 + 100.25;
        let y0 = page0.y0 + 120.75;
        assert!(canvas.mouse_down_f32(x0, y0, 10, limits));
        assert!(canvas.is_active_inking());

        canvas.mouse_moved_f32(Some((x0 + 20.5, y0 + 8.25)));
        canvas.mouse_moved_f32(Some((x0 + 44.75, y0 + 19.5)));
        canvas.paint();
        assert!(
            !canvas.host().polylines.is_empty(),
            "live stroke must render immediately during active drag"
        );

        assert!(canvas.mouse_up_f32(x0 + 60.5, y0 + 25.0));
        assert!(!canvas.is_active_inking());
        let events = canvas.host().take_events();
        assert!(
            events.iter().any(|(name, _)| name == "ink"),
            "pen_up must emit committed ink event"
        );
        assert_eq!(
            canvas.ink.len(),
            1,
            "finished stroke stays retained until fresh tiles arrive"
        );

        // Even once marked committed, stroke remains drawn while tiles are not yet fresh.
        canvas.ink[0].committed = true;
        canvas.paint();
        assert_eq!(
            canvas.ink.len(),
            1,
            "committed stroke must remain visible until replacement tiles are fresh"
        );
        assert!(
            !canvas.host().polylines.is_empty(),
            "committed stroke must still paint while tiles refresh"
        );
    }

    #[test]
    fn selected_popup_bounds_handles_single_group_lasso_union_and_active_drags() {
        use ecclesia_features::annotate::lasso::GROUP;

        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let doc = Arc::new(Document::open(&path).expect("corpus pdf opens"));
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        canvas.document = Some(doc);
        canvas.set_external_markbar(true);

        // Single selected annotation.
        let single = serde_json::json!({
            "page": 0,
            "items": [
                { "id": "a1", "bounds": [20.0, 30.0, 120.0, 80.0], "grips": [], "locked": false }
            ]
        });
        canvas.set_selected(Some(&single));
        let (page, id, count, rect) = canvas.selected_popup_bounds().expect("single bounds");
        assert_eq!((page, id, count), (0, "a1", 1));
        assert_eq!(
            rect,
            PageRect {
                x0: 20.0,
                y0: 30.0,
                x1: 120.0,
                y1: 80.0,
            }
        );

        // Multi-item lasso selection with leading GROUP box item.
        let grouped = serde_json::json!({
            "page": 0,
            "items": [
                {
                    "id": GROUP,
                    "bounds": [10.0, 20.0, 220.0, 180.0],
                    "grips": [["corner", 0, 10.0, 20.0], ["corner", 2, 220.0, 180.0]],
                    "locked": false
                },
                { "id": "a1", "bounds": [10.0, 20.0, 100.0, 90.0], "grips": [], "locked": false },
                { "id": "a2", "bounds": [120.0, 100.0, 220.0, 180.0], "grips": [], "locked": false }
            ]
        });
        canvas.set_selected(Some(&grouped));
        let (page, id, count, rect) = canvas.selected_popup_bounds().expect("group bounds");
        assert_eq!((page, id, count), (0, GROUP, 2));
        assert_eq!(
            rect,
            PageRect {
                x0: 10.0,
                y0: 20.0,
                x1: 220.0,
                y1: 180.0,
            }
        );

        // External popup emits `{page, id, count}` for the multi-annotation selection.
        let _ = canvas.host().take_events();
        canvas.update_external_popup();
        let events = canvas.host().take_events();
        let popup = events
            .iter()
            .rev()
            .find(|(name, _)| name == "selectionPopup")
            .map(|(_, data)| data)
            .expect("selectionPopup emitted for group");
        assert_eq!(popup["visible"], true);
        assert_eq!(popup["annotation"]["page"], 0);
        assert_eq!(popup["annotation"]["id"], GROUP);
        assert_eq!(popup["annotation"]["count"], 2);

        // While dragging a grip on the selection, popup bounds must be suppressed.
        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        assert!(canvas.select_down((page0.x0 + 10.0) as i32, (page0.y0 + 20.0) as i32));
        assert!(
            canvas.selected_popup_bounds().is_none(),
            "popup bounds must be None while dragging"
        );
        canvas.select_cancel();
        assert!(canvas.selected_popup_bounds().is_some());

        // While drawing a lasso loop, popup bounds must be suppressed.
        canvas.set_lasso(true);
        assert!(canvas.marquee_down((page0.x0 + 300.0) as i32, (page0.y0 + 300.0) as i32));
        assert!(
            canvas.selected_popup_bounds().is_none(),
            "popup bounds must be None while lasso looping"
        );
        canvas.select_cancel();
        assert!(canvas.selected_popup_bounds().is_some());

        // While drawing a marquee box, popup bounds must be suppressed.
        canvas.set_lasso(false);
        assert!(canvas.marquee_down((page0.x0 + 300.0) as i32, (page0.y0 + 300.0) as i32));
        assert!(
            canvas.selected_popup_bounds().is_none(),
            "popup bounds must be None while marquee dragging"
        );
        canvas.select_cancel();

        // Multi-item selection without a GROUP prefix unions all items' bounds.
        let ungrouped = serde_json::json!({
            "page": 0,
            "items": [
                { "id": "b1", "bounds": [15.0, 25.0, 60.0, 70.0], "grips": [], "locked": false },
                { "id": "b2", "bounds": [40.0, 10.0, 150.0, 95.0], "grips": [], "locked": false }
            ]
        });
        canvas.set_selected(Some(&ungrouped));
        let (page, id, count, rect) = canvas.selected_popup_bounds().expect("union bounds");
        assert_eq!((page, id, count), (0, "b1", 2));
        assert_eq!(
            rect,
            PageRect {
                x0: 15.0,
                y0: 10.0,
                x1: 150.0,
                y1: 95.0,
            }
        );
    }

    #[test]
    fn report_margin_always_tracks_visible_fixed_pages_deduplicates_skips_inking_and_clears() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let doc = Arc::new(Document::open(&path).expect("corpus pdf opens"));
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        canvas.document = Some(doc);
        let _ = canvas.host().take_events();

        // Even with the side margin column hidden (`margin` prop false), paint emits page maps with w/h.
        canvas.paint();
        let events = canvas.host().take_events();
        let margins: Vec<_> = events.iter().filter(|(name, _)| name == "margin").collect();
        assert_eq!(margins.len(), 1, "first paint emits visible margin maps");
        let pages = margins[0].1["pages"].as_array().expect("pages array");
        assert!(!pages.is_empty());
        assert_eq!(pages[0]["page"], 0);
        assert_eq!(pages[0]["w"], 600.0);
        assert_eq!(pages[0]["h"], 800.0);
        assert_eq!(pages[0]["m"].as_array().expect("matrix").len(), 6);

        // Second paint without viewport movement emits zero duplicate margin events.
        canvas.paint();
        let events = canvas.host().take_events();
        assert!(
            !events.iter().any(|(name, _)| name == "margin"),
            "unchanged viewport must not re-emit margin"
        );

        // Scrolling changes transforms -> emits updated margin synchronously BEFORE paint() so
        // overlays move in same-frame lockstep, and paint() deduplicates with zero extra events.
        canvas.scroll_by(0.0, 120.0);
        let events = canvas.host().take_events();
        assert_eq!(
            events.iter().filter(|(name, _)| name == "margin").count(),
            1,
            "scroll_by must emit updated margin synchronously before paint"
        );
        canvas.paint();
        let events = canvas.host().take_events();
        assert_eq!(
            events.iter().filter(|(name, _)| name == "margin").count(),
            0,
            "paint after synchronous scroll_by margin sync must not emit a duplicate event"
        );

        // During active pen drawing, paint skips report_margin completely (0-latency ink path).
        canvas.set_write_mode(true);
        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        let limits = ClickLimits {
            time: 500,
            width: 4,
            height: 4,
        };
        assert!(canvas.mouse_down_f32(page0.x0 + 50.0, page0.y0 + 50.0, 10, limits));
        assert!(canvas.is_active_inking());
        canvas.scroll_by(0.0, 20.0);
        let _ = canvas.host().take_events();
        canvas.paint();
        let events = canvas.host().take_events();
        assert!(
            !events.iter().any(|(name, _)| name == "margin"),
            "active inking paint must skip report_margin"
        );
        assert!(canvas.mouse_up_f32(page0.x0 + 60.0, page0.y0 + 60.0));
        let _ = canvas.host().take_events();

        // Closing the document clears cached maps and emits `{"pages": []}` once.
        canvas.close();
        let events = canvas.host().take_events();
        let close_margins: Vec<_> = events.iter().filter(|(name, _)| name == "margin").collect();
        assert_eq!(close_margins.len(), 1);
        assert_eq!(close_margins[0].1["pages"], serde_json::json!([]));

        // A second close / paint with no document does not emit spurious empty margin events.
        canvas.close();
        canvas.paint();
        let events = canvas.host().take_events();
        assert!(
            !events.iter().any(|(name, _)| name == "margin"),
            "already-empty margin must not re-emit on close or empty paint"
        );
    }

    #[test]
    fn report_pages_uses_compact_default_size_for_uniform_and_huge_documents() {
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        // Synthetic 100,000-page uniform layout (like a 100k-page PDF).
        let sizes = vec![
            PageSize {
                width: 612.0,
                height: 792.0,
            };
            100_000
        ];
        canvas.layout = Layout::continuous(&sizes);
        let _ = canvas.host().take_events();
        canvas.report_pages(None);
        let events = canvas.host().take_events();
        let pages_ev = events
            .iter()
            .find(|(name, _)| name == "pages")
            .expect("pages event emitted");
        assert_eq!(pages_ev.1["count"], 100_000);
        assert!(
            pages_ev.1["sizes"].is_null(),
            "huge/uniform documents must omit per-page sizes array"
        );
        assert_eq!(pages_ev.1["defaultSize"], serde_json::json!([612.0, 792.0]));
    }

    #[test]
    fn ink_bake_debounce_rounds_deadline_up_and_recovers_after_early_wake_or_erase() {
        use std::sync::atomic::Ordering;

        let (mut canvas, wake_rx) = synthetic_canvas(800.0, 1000.0);

        // Sub-millisecond deadline offset rounds up so the timer thread never wakes before deadline.
        let epoch = canvas.started_epoch;
        assert_eq!(canvas.ink_bake_target_ms(epoch), 1);
        assert_eq!(
            canvas.ink_bake_target_ms(epoch + Duration::from_nanos(1_234_000_000)),
            1_234
        );
        assert_eq!(
            canvas.ink_bake_target_ms(epoch + Duration::from_nanos(1_234_000_001)),
            1_235
        );

        // An un-armed future deadline in `jobs_done` re-arms the debounce thread, and when that
        // thread wakes the canvas, `is_ink_bake_due()` is immediately true.
        let deadline = Instant::now() + Duration::from_millis(60);
        canvas.ink_bake_deadline = Some(deadline);
        canvas.ink_bake_timer_armed.store(false, Ordering::SeqCst);
        canvas.jobs_done();
        assert!(
            wake_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "jobs_done must re-arm an un-armed future ink-bake deadline and wake canvas"
        );
        assert!(
            canvas.is_ink_bake_due(),
            "woken ink bake must already satisfy Instant::now() >= deadline"
        );

        // If a pending deadline expires while active erasing or an empty stroke is in progress,
        // `jobs_done` must not spin-arm a timer thread, and pen-up must wake the pending bake.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let doc = Arc::new(Document::open(&path).expect("corpus pdf opens"));
        canvas.document = Some(doc);
        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        let eraser_sample = PenSample {
            id: 9,
            x: page0.x0 + 50.0,
            y: page0.y0 + 50.0,
            pressure: Some(0.5),
            tilt: None,
            time: Some(1.0),
            contact: true,
            eraser: true,
            input: 0,
        };
        assert!(canvas.pen_down(&eraser_sample));
        assert!(canvas.is_active_inking());
        canvas.ink_bake_deadline = Some(canvas.started_epoch);
        canvas.ink_bake_timer_armed.store(false, Ordering::SeqCst);
        while wake_rx.try_recv().is_ok() {}
        canvas.jobs_done();
        assert!(
            !canvas.ink_bake_timer_armed.load(Ordering::Acquire),
            "jobs_done must not re-arm while actively erasing"
        );
        assert!(!canvas.is_ink_bake_due());

        canvas.pen_up();
        assert!(!canvas.is_active_inking());
        assert!(canvas.is_ink_bake_due());
        assert!(
            wake_rx.try_recv().is_ok(),
            "ending an eraser pass must wake an already-due ink bake"
        );

        // Ending an empty pen stroke with an already-due bake also wakes the canvas.
        let empty_pen = PenSample {
            id: 10,
            x: page0.x0 + 60.0,
            y: page0.y0 + 60.0,
            pressure: Some(0.5),
            tilt: None,
            time: Some(2.0),
            contact: false,
            eraser: false,
            input: 0,
        };
        assert!(canvas.pen_down(&empty_pen));
        assert!(canvas.is_active_inking());
        canvas.jobs_done();
        while wake_rx.try_recv().is_ok() {}
        canvas.pen_up();
        assert!(!canvas.is_active_inking());
        assert!(canvas.is_ink_bake_due());
        assert!(
            wake_rx.try_recv().is_ok(),
            "ending an empty pen stroke must wake an already-due ink bake"
        );
    }

    #[test]
    fn pen_down_and_pen_contact_respect_editable_docs_shapes_and_laser() {
        use ecclesia_features::annotate::shapes::Kind;

        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        let sample = PenSample {
            id: 7,
            x: page0.x0 + 60.0,
            y: page0.y0 + 60.0,
            pressure: Some(0.5),
            tilt: None,
            time: Some(1.0),
            contact: true,
            eraser: false,
            input: 0,
        };

        // Non-editable document (EPUB) must reject pen strokes so none are orphaned in `self.ink`.
        let epub_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/formats.epub");
        let epub = Arc::new(Document::open(&epub_path).expect("corpus epub opens"));
        assert!(!epub.is_editable());
        canvas.document = Some(epub);
        assert!(!canvas.can_mark());
        assert!(!canvas.pen_down(&sample));
        assert!(!canvas.is_active_inking());
        assert!(canvas.ink.is_empty());

        // Editable PDF accepts normal pen strokes and emits `penContact`.
        let pdf_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let pdf = Arc::new(Document::open(&pdf_path).expect("corpus pdf opens"));
        canvas.document = Some(pdf);
        let _ = canvas.host().take_events();
        canvas.pen_contact();
        assert!(
            canvas
                .host()
                .take_events()
                .iter()
                .any(|(name, _)| name == "penContact"),
            "normal stylus contact must emit penContact"
        );
        assert!(canvas.pen_down(&sample));
        assert!(canvas.is_active_inking());
        canvas.pen_up();
        canvas.cancel_ink_bake();
        let _ = canvas.host().take_events();

        // Drawing tools (shapes / coordinate graphs) must not be hijacked by stylus ink or `penContact`.
        canvas.set_drawing(Some(Kind::Rectangle));
        canvas.pen_contact();
        assert!(
            !canvas
                .host()
                .take_events()
                .iter()
                .any(|(name, _)| name == "penContact"),
            "active drawing tool must suppress penContact auto-switch"
        );
        assert!(!canvas.pen_down(&sample));
        assert!(!canvas.is_active_inking());

        // Write-mode laser pointer must not be hijacked by stylus ink or `penContact`.
        canvas.set_drawing(None);
        canvas.set_present_tool(Some("laser"));
        canvas.pen_contact();
        assert!(
            !canvas
                .host()
                .take_events()
                .iter()
                .any(|(name, _)| name == "penContact"),
            "active laser tool must suppress penContact auto-switch"
        );
        assert!(!canvas.pen_down(&sample));
        assert!(!canvas.is_active_inking());
    }

    #[test]
    fn pen_pointer_hides_os_cursor_invalidates_union_rect_and_clears_on_disarm_or_leave() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let doc = Arc::new(Document::open(&path).expect("corpus pdf opens"));
        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        canvas.document = Some(doc);

        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        let px = page0.x0 + 180.0;
        let py = page0.y0 + 220.0;

        // Reading mode: pen pointer is inactive and OS cursor stays visible.
        canvas.mouse_moved_f32(Some((px, py)));
        assert!(!canvas.should_show_pen_pointer());
        assert_ne!(canvas.cursor(), Cursor::Hidden);
        assert_ne!(canvas.cursor_at(px as i32, py as i32), Cursor::Hidden);

        // Arm write mode + configure penPointer via JSON prop.
        canvas.set_prop("writeMode", Some(&serde_json::json!(true)));
        canvas.set_prop(
            "penPointer",
            Some(&serde_json::json!({ "style": "stylus_nib", "sizePx": 16.0 })),
        );
        assert_eq!(
            canvas.pen_pointer,
            PenPointerConfig::new(PenPointerStyle::StylusNib, 16.0)
        );
        let _ = canvas.host().take_invalidated_rects();

        // Moving over the page arms hover tracking, hides OS cursor, and requests dirty-rect paint.
        canvas.mouse_moved_f32(Some((px, py)));
        assert!(canvas.should_show_pen_pointer());
        assert_eq!(canvas.cursor(), Cursor::Hidden);
        assert_eq!(canvas.cursor_at(px as i32, py as i32), Cursor::Hidden);
        let first_rects = canvas.host().take_invalidated_rects();
        assert_eq!(first_rects.len(), 1);
        assert!(first_rects[0].x0 < px && first_rects[0].x1 > px);
        assert!(first_rects[0].y0 < py && first_rects[0].y1 > py);

        // Moving to a second point invalidates the union covering BOTH old and new positions.
        let px2 = px + 40.0;
        let py2 = py + 30.0;
        canvas.mouse_moved_f32(Some((px2, py2)));
        let move_rects = canvas.host().take_invalidated_rects();
        assert_eq!(move_rects.len(), 1);
        assert!(move_rects[0].x0 < px && move_rects[0].x1 > px2);
        assert!(move_rects[0].y0 < py && move_rects[0].y1 > py2);

        // Paint renders the GPU pen pointer primitives.
        canvas.paint();
        assert!(
            canvas.host().pointer_draws > 0,
            "paint must draw pen pointer primitives while armed and hovering"
        );

        // Switching to eraser disarms pen pointer and restores crosshair cursor immediately.
        canvas.set_prop("eraser", Some(&serde_json::json!("stroke")));
        assert!(!canvas.should_show_pen_pointer());
        assert!(canvas.pen_hover_pos.is_none());
        assert_eq!(canvas.cursor(), Cursor::Cross);
        assert_eq!(canvas.cursor_at(px2 as i32, py2 as i32), Cursor::Cross);
        canvas.paint();
        assert_eq!(canvas.host().pointer_draws, 0);

        // Clearing eraser and re-entering canvas restores GPU pen pointer.
        canvas.set_prop("eraser", None);
        canvas.mouse_moved_f32(Some((px, py)));
        assert!(canvas.should_show_pen_pointer());
        assert_eq!(canvas.cursor(), Cursor::Hidden);

        // Leaving canvas clears hover position and stops drawing the pointer.
        canvas.mouse_moved_f32(None);
        assert!(!canvas.should_show_pen_pointer());
        assert!(canvas.pen_hover_pos.is_none());
        assert_ne!(canvas.cursor(), Cursor::Hidden);

        // Re-hover then disable writeMode -> restores normal OS cursor immediately.
        canvas.mouse_moved_f32(Some((px, py)));
        assert!(canvas.should_show_pen_pointer());
        canvas.set_prop("writeMode", Some(&serde_json::json!(false)));
        assert!(!canvas.should_show_pen_pointer());
        assert!(canvas.pen_hover_pos.is_none());
        assert_ne!(canvas.cursor(), Cursor::Hidden);
        assert_ne!(canvas.cursor_at(px as i32, py as i32), Cursor::Hidden);

        // Closing document clears hover state even if writeMode remains true.
        canvas.set_prop("writeMode", Some(&serde_json::json!(true)));
        canvas.mouse_moved_f32(Some((px, py)));
        assert!(canvas.should_show_pen_pointer());
        canvas.close();
        assert!(!canvas.should_show_pen_pointer());
        assert!(canvas.pen_hover_pos.is_none());
    }

    #[test]
    fn laser_pointer_lifecycle_modes_cursor_hiding_and_invalidation() {
        use crate::page::laser::{LaserConfig, LaserMode};

        let (mut canvas, _wake_rx) = synthetic_canvas(800.0, 1000.0);
        let page0 = canvas
            .viewport
            .to_screen(&canvas.layout.page(0).expect("page 0"));
        let x0 = page0.x0 + 120.0;
        let y0 = page0.y0 + 140.0;
        let limits = ClickLimits {
            time: 400,
            width: 4,
            height: 4,
        };

        // Arm optical laser pointer with default Solid mode.
        canvas.set_prop("presentTool", Some(&serde_json::json!("laser")));
        canvas.set_prop(
            "laserConfig",
            Some(&serde_json::json!({
                "mode": "solid",
                "color": "#f44336",
                "widthPx": 10.0,
                "disappearAfterSecs": 0.2,
            })),
        );
        assert_eq!(
            canvas.present.laser_config,
            LaserConfig::new(LaserMode::Solid, 0xf4_4336, 10.0, 0.2)
        );
        let _ = canvas.host().take_invalidated_rects();

        // Hover hides OS cursor and invalidates only a compact dirty rect around the pointer.
        canvas.mouse_moved_f32(Some((x0, y0)));
        assert_eq!(canvas.cursor(), Cursor::Hidden);
        assert_eq!(canvas.cursor_at(x0 as i32, y0 as i32), Cursor::Hidden);
        let hover_rects = canvas.host().take_invalidated_rects();
        assert_eq!(hover_rects.len(), 1);
        assert!(hover_rects[0].x0 < x0 && hover_rects[0].x1 > x0);
        assert!(hover_rects[0].y0 < y0 && hover_rects[0].y1 > y0);

        // Hovering never adds a stroke and never triggers idle animation loop.
        assert!(canvas.present.laser_strokes.is_empty());
        assert!(!canvas.present_animating());

        // Press-and-drag records a stroke and consumes input cleanly.
        assert!(canvas.mouse_down_f32(x0, y0, 10, limits));
        assert!(canvas.is_laser_drawing());
        assert!(canvas.selection.is_none());
        canvas.mouse_moved_f32(Some((x0 + 30.0, y0 + 20.0)));
        canvas.mouse_moved_f32(Some((x0 + 60.0, y0 + 40.0)));
        assert_eq!(canvas.present.laser_strokes.len(), 1);
        assert_eq!(canvas.present.laser_strokes[0].points.len(), 3);
        assert!(canvas.present.laser_strokes[0].finished_at.is_none());

        // While held down, stroke NEVER expires even far beyond disappear_after_secs.
        let future = Instant::now() + Duration::from_secs(30);
        assert!(!canvas.prune_expired_laser_strokes(future));
        assert_eq!(canvas.present.laser_strokes.len(), 1);

        // Paint draws both the solid stroke and the live optical cursor.
        canvas.paint();
        assert_eq!(canvas.host().laser_strokes_drawn.len(), 1);
        assert_eq!(
            canvas.host().laser_strokes_drawn[0].1.mode,
            LaserMode::Solid
        );
        assert_eq!(canvas.host().laser_cursors_drawn.len(), 1);

        // Releasing starts the disappearance countdown from lift.
        assert!(canvas.mouse_up_f32(x0 + 70.0, y0 + 45.0));
        assert!(!canvas.is_laser_drawing());
        let lifted_at = canvas.present.laser_strokes[0]
            .finished_at
            .expect("release stamps finished_at");
        assert!(!canvas.prune_expired_laser_strokes(lifted_at + Duration::from_millis(150)));
        assert_eq!(canvas.present.laser_strokes.len(), 1);

        // Switching mode lets existing finished strokes keep their original mode until expiry.
        canvas.set_prop(
            "laserConfig",
            Some(&serde_json::json!({
                "mode": "dot",
                "color": "#f44336",
                "widthPx": 10.0,
                "disappearAfterSecs": 0.2,
            })),
        );
        assert_eq!(canvas.present.laser_strokes.len(), 1);
        assert_eq!(canvas.present.laser_strokes[0].mode, LaserMode::Solid);

        // Expires once disappear_after_secs elapses after release.
        assert!(canvas.prune_expired_laser_strokes(lifted_at + Duration::from_millis(250)));
        assert!(canvas.present.laser_strokes.is_empty());

        // Dot mode retains only the latest pressed/dragged position with no trail accumulation.
        assert!(canvas.mouse_down_f32(x0, y0, 20, limits));
        canvas.mouse_moved_f32(Some((x0 + 25.0, y0 + 15.0)));
        canvas.mouse_moved_f32(Some((x0 + 80.0, y0 + 55.0)));
        assert_eq!(canvas.present.laser_strokes.len(), 1);
        assert_eq!(canvas.present.laser_strokes[0].mode, LaserMode::Dot);
        assert_eq!(
            canvas.present.laser_strokes[0].points,
            vec![(x0 + 80.0, y0 + 55.0)]
        );

        // Pressing Escape (leave_modes) cancels the active stroke cleanly.
        canvas.leave_modes();
        assert!(!canvas.is_laser_drawing());
        assert!(canvas.present.laser_strokes.is_empty());

        // Hollow mode + changing laser color clears active/waiting strokes immediately.
        canvas.set_prop(
            "laserConfig",
            Some(&serde_json::json!({
                "mode": "hollow",
                "color": "#2196f3",
                "widthPx": 12.0,
                "disappearAfterSecs": 5.0,
            })),
        );
        assert!(canvas.mouse_down_f32(x0, y0, 30, limits));
        assert!(canvas.mouse_up_f32(x0 + 40.0, y0 + 10.0));
        assert_eq!(canvas.present.laser_strokes.len(), 1);
        canvas.set_prop(
            "laserConfig",
            Some(&serde_json::json!({
                "mode": "hollow",
                "color": "#4caf50",
                "widthPx": 12.0,
                "disappearAfterSecs": 5.0,
            })),
        );
        assert!(
            canvas.present.laser_strokes.is_empty(),
            "color change must clear laser strokes"
        );

        // Viewport scroll / zoom clears stale screen-space strokes cleanly.
        assert!(canvas.mouse_down_f32(x0, y0, 40, limits));
        assert!(canvas.mouse_up_f32(x0 + 15.0, y0 + 15.0));
        assert_eq!(canvas.present.laser_strokes.len(), 1);
        canvas.scroll_by(0.0, 24.0);
        assert!(canvas.present.laser_strokes.is_empty());

        assert!(canvas.mouse_down_f32(x0, y0, 50, limits));
        assert!(canvas.mouse_up_f32(x0 + 15.0, y0 + 15.0));
        assert_eq!(canvas.present.laser_strokes.len(), 1);
        canvas.zoom_step(ZoomChange::In);
        assert!(canvas.present.laser_strokes.is_empty());

        // Leaving canvas restores visible OS cursor.
        canvas.mouse_moved_f32(None);
        assert_ne!(canvas.cursor(), Cursor::Hidden);
    }

    #[test]
    #[ignore = "local stress test: set ECCLESIA_STRESS_DOC_PATH to a huge PDF/EPUB/CBZ/HTML/FB2"]
    fn stress_open_and_render_large_document() {
        use super::open_document;
        use ecclesia_core::formats::{self, ReflowStyle};
        use ecclesia_core::shared::pool;
        use std::path::PathBuf;

        let Some(raw_path) = std::env::var_os("ECCLESIA_STRESS_DOC_PATH") else {
            return;
        };
        let path = PathBuf::from(raw_path);
        assert!(path.exists(), "missing stress file: {}", path.display());

        let t0 = Instant::now();
        let reflow = formats::reflow_pages(884.0, 684.0, formats::DEFAULT_FONT_SIZE);
        let opened = open_document(&path, PageBox::Crop, reflow, ReflowStyle::default())
            .expect("open_document succeeds");
        let t_open = t0.elapsed();
        let count = opened.bounds.len();
        assert!(count > 0, "document has 0 pages");

        let (mut canvas, _wake_rx) = synthetic_canvas(1200.0, 900.0);
        canvas.bounds = opened.bounds;
        canvas.bounds_approximate = opened.bounds_approximate;
        canvas.document = Some(Arc::clone(&opened.document));
        let t_layout_start = Instant::now();
        canvas.layout = Layout::new(&canvas.shown_sizes(), canvas.view.spec);
        canvas.viewport.resize(1200.0, 900.0, &canvas.layout);
        canvas.report_pages(opened.labels);
        let t_layout = t_layout_start.elapsed();

        let events = canvas.host().take_events();
        let pages_ev = events
            .iter()
            .find(|(name, _)| name == "pages")
            .expect("pages event");
        assert_eq!(pages_ev.1["count"], count);
        let sizes_is_compact = pages_ev.1["sizes"].is_null();

        // Render Page 0, Middle Page, and Last Page through real MuPDF display lists.
        let t_render_start = Instant::now();
        let mupdf = opened.document.mupdf().expect("mupdf handle");
        let probes = [0usize, count / 2, count.saturating_sub(1)];
        let mut rendered_pages = 0usize;
        for page_idx in probes {
            let guard = mupdf.lock().expect("mupdf lock");
            let page = guard.load_page(page_idx).expect("load probe page");
            let list = page.display_list_without(&[], None).expect("display list");
            let bounds = list.bounds().expect("bounds");
            assert!(bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0);
            rendered_pages += 1;
        }
        let t_render = t_render_start.elapsed();

        // Render Home cover thumbnail for Page 0.
        let cover_out = std::env::temp_dir().join(format!(
            "ecclesia-doc-stress-cover-{}.png",
            std::process::id()
        ));
        let t_cover_start = Instant::now();
        let cover_path = ecclesia_core::thumbnail::render_cover(
            pool(),
            &opened.document,
            Arc::clone(&mupdf),
            0,
            530,
            750,
            false,
            cover_out,
        )
        .wait()
        .expect("cover render")
        .expect("cover write");
        let t_cover = t_cover_start.elapsed();
        let cover_len = std::fs::read(&cover_path).expect("cover png").len();
        let _ = std::fs::remove_file(&cover_path);

        eprintln!(
            "[doc stress] file={} pages={} open={:.2}ms layout+event={:.2}ms (compact_sizes={}) 3_probe_renders={:.2}ms ({} pages) cover={:.2}ms ({} B)",
            path.file_name().unwrap_or_default().to_string_lossy(),
            count,
            t_open.as_secs_f64() * 1000.0,
            t_layout.as_secs_f64() * 1000.0,
            sizes_is_compact,
            t_render.as_secs_f64() * 1000.0,
            rendered_pages,
            t_cover.as_secs_f64() * 1000.0,
            cover_len,
        );
    }

    #[test]
    fn locked_pdf_emits_password_required_and_renders_after_unlocked_command() {
        use ecclesia_core::crypto::{
            EncryptionAlgorithm, MetadataEncryption, PdfPermissions, SecurityPolicy, encrypt_pdf,
        };

        let dir = std::env::temp_dir().join(format!(
            "ecclesia-canvas-locked-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/base14-outline-annot.pdf");
        let plain = std::fs::read(&src).expect("read corpus pdf");
        let policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: "secret".to_owned(),
            owner_password: "owner-secret".to_owned(),
            permissions: PdfPermissions::allow_all(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        let encrypted = encrypt_pdf(&plain, &policy).expect("encrypt pdf");
        let locked_path = dir.join("protected.pdf");
        std::fs::write(&locked_path, &encrypted).expect("write encrypted pdf");

        let (host, wake_rx) = RecordingHost::new(800.0, 1000.0);
        let mut canvas = PageCanvas::new(host, 96.0 / 72.0);
        canvas.open(Some(&locked_path));
        wake_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("open_document completed");
        canvas.jobs_done();
        canvas.paint();

        let events = canvas.host().take_events();
        let pw_event = events
            .iter()
            .rev()
            .find(|(name, _)| name == "passwordRequired")
            .expect("passwordRequired event must be emitted for locked PDF");
        assert_eq!(pw_event.1["locked"], true);
        assert!(
            pw_event.1["path"]
                .as_str()
                .is_some_and(|p| p.ends_with("protected.pdf")),
            "passwordRequired must include locked PDF path: {}",
            pw_event.1
        );
        let pages_event = events
            .iter()
            .rev()
            .find(|(name, _)| name == "pages")
            .expect("pages event emitted for locked PDF");
        assert_eq!(pages_event.1["count"], 0);
        assert!(
            canvas.lists.is_empty(),
            "locked PDF must not schedule display lists"
        );
        assert!(
            canvas.host().draws.is_empty(),
            "locked PDF must not draw tiles"
        );

        // Unlock shared document and dispatch the `unlocked` canvas command.
        let doc = canvas.document.clone().expect("locked document stored");
        assert!(doc.unlock("secret").expect("unlock succeeds"));
        let _ = canvas.host().take_events();
        canvas.command("unlocked", &JsonValue::Null);
        let (tiles, ink_pixels) = pump_until_drawn(&mut canvas, &wake_rx, Duration::from_secs(15));
        assert!(
            tiles > 0 && ink_pixels > 0,
            "unlocked PDF must render tiles"
        );

        let events = canvas.host().take_events();
        let unlocked_ev = events
            .iter()
            .rev()
            .find(|(name, _)| name == "passwordRequired")
            .expect("passwordRequired unlocked event emitted");
        assert_eq!(unlocked_ev.1["locked"], false);
        let real_pages = events
            .iter()
            .rev()
            .find(|(name, _)| name == "pages")
            .expect("real pages event emitted after unlock");
        assert_eq!(real_pages.1["count"], 2);

        canvas.close();
        drop(doc);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_to_facing_layout_resets_hover_and_loads_hover_on_second_page() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/base14-outline-annot.pdf");
        let (host, wake_rx) = RecordingHost::new(1400.0, 900.0);
        let mut canvas = PageCanvas::new(host, 96.0 / 72.0);
        canvas.open(Some(&src));
        let (tiles, _) = pump_until_drawn(&mut canvas, &wake_rx, Duration::from_secs(15));
        assert!(tiles > 0, "initial single-page view must draw tiles");

        // Switch to 2-page Facing mode (`Ctrl+7`) and fit both pages on screen.
        canvas.command("layoutFacing", &JsonValue::Null);
        canvas.command("fitPage", &JsonValue::Null);
        assert!(!canvas.over_text);
        assert!(canvas.hovered.is_none());

        // Pump until display lists, tiles, links, and texts finish loading for both facing pages.
        let deadline = Instant::now() + Duration::from_secs(10);
        canvas.paint();
        while Instant::now() < deadline
            && (canvas.texts.get(0).is_none() || canvas.texts.get(1).is_none())
        {
            let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            canvas.jobs_done();
            canvas.paint();
        }
        assert!(
            canvas.texts.get(0).is_some() && canvas.texts.get(1).is_some(),
            "facing view must load text for both visible pages"
        );

        // Verify a failed display list on one page does not permanently block links/texts loading.
        canvas.lists.insert(0, super::List::Failed);
        canvas.links.clear();
        canvas.texts.clear();
        canvas.paint();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && canvas.texts.get(1).is_none() {
            let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            canvas.jobs_done();
            canvas.paint();
        }
        assert!(
            canvas.texts.get(1).is_some(),
            "List::Failed on page 0 must not block text loading for page 1"
        );
        canvas.close();
    }
}
