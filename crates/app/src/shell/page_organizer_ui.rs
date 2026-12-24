//! Full-workspace Page Organizer (`O.1`, `O.2`, `O.3`, `R.18`).
//!
//! Replaces the cramped text-chip modal with a spacious in-window Organize Pages workspace:
//! - Top header bar with document name, live page/selection counters, Undo/Redo, thumbnail zoom
//!   (`-` / `100%` / `+`), primary `Save Organized PDF…` button, and Close.
//! - Left vertical tools rail (`SELECT PAGES`, `INSERT`, `PAGE OPTIONS`,
//!   `EXTRACT, SPLIT & MERGE`, `CROP & LABELS`).
//! - Main virtualized real-thumbnail grid rendering live MuPDF page previews off-thread from
//!   [`PageOrganizer::bytes`], supporting multi-selection (`Click`, `Ctrl+Click`, `Shift+Click`,
//!   checkboxes, quick filters, and page-range input), per-page hover quick actions, and
//!   pointer drag-and-drop reordering with a vertical insertion indicator.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine as _;
use ecclesia_core::page_ops::{
    MergeSource, OutlineSynthesis, PageApplyScope, PageCommand, PageLabelRange, PageLabelStyle,
    PageOrganizer, PageRotationDelta, SplitStrategy, auto_crop_to_content, extract_pages,
    insert_pages_from, merge_pdfs, split_pdf,
};
use ecclesia_features::read::thumbnails;
use ecclesia_mupdf::{Background, Matrix, PageBox};
use nsh_base::{button, input, theme};
use nsh_core::color::{transparent_black, white};
use nsh_core::element::{AdaptiveColor, SharedString};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;

use super::app_menu::{ShellIcon, check_mark, close_x_button, shell_icon};
use crate::bookmarks::field;
use crate::panes::Panes;
use crate::scroll_bar::popup_scroll;
use crate::settings::{Live, write_atomically};
use crate::workspaces::Workspaces;

/// Thumbnail pixel width rendered by MuPDF for organizer cards (sharp up to 180% zoom).
const ORG_THUMB_RENDER_WIDTH: u32 = 320;
/// Minimum, default, maximum, and step for organizer thumbnail zoom.
pub(crate) const ORG_SCALE_MIN: f32 = 0.60;
pub(crate) const ORG_SCALE_DEFAULT: f32 = 1.00;
pub(crate) const ORG_SCALE_MAX: f32 = 1.80;
pub(crate) const ORG_SCALE_STEP: f32 = 0.15;
/// Horizontal/vertical gap between organizer page cards in points.
const GRID_GAP_PX: f32 = 18.0;
/// Horizontal canvas padding on each side of the thumbnail grid.
const GRID_PAD_X_PX: f32 = 24.0;
/// Width of the left organizer tools rail.
const LEFT_RAIL_WIDTH_PX: f32 = 256.0;
/// Pointer drag threshold in points before a press turns into a page reorder drag.
const DRAG_THRESHOLD_PX: f32 = 6.0;

/// Crisp organizer selection blue (`#1a73e8`).
fn organizer_accent_blue() -> Hsla {
    Hsla::parse_hex("#1a73e8").expect("valid hex color")
}

/// Soft translucent selection blue wash behind selected page cards.
fn organizer_accent_tint() -> Hsla {
    let mut c = organizer_accent_blue();
    c.a = 0.12;
    c
}

/// Subtle destructive tint on hover for Delete actions.
fn danger_red() -> Hsla {
    Hsla::parse_hex("#dc2626").expect("valid hex color")
}

/// Subtle destructive wash on hover for Delete buttons.
fn danger_red_tint() -> Hsla {
    let mut c = danger_red();
    c.a = 0.14;
    c
}

/// Metadata extracted cheaply from the live [`PageOrganizer`] PDF tree (without loading pages).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OrganizerPageMeta {
    /// Page crop-box width in points (with `/Rotate` already applied by MuPDF).
    pub(crate) width_pt: f32,
    /// Page crop-box height in points (with `/Rotate` already applied by MuPDF).
    pub(crate) height_pt: f32,
    /// Optional custom `/PageLabels` label (empty when the document has no custom label).
    pub(crate) custom_label: Option<String>,
}

impl OrganizerPageMeta {
    /// True when the page is wider than it is tall.
    #[must_use]
    pub(crate) fn is_landscape(&self) -> bool {
        self.width_pt > self.height_pt + 1.0
    }

    /// True when the page is taller than or roughly equal to its width.
    #[must_use]
    pub(crate) fn is_portrait(&self) -> bool {
        !self.is_landscape()
    }
}

/// Quick-selection filter presets in the `SELECT PAGES` section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectPreset {
    All,
    None,
    Even,
    Odd,
    Portrait,
    Landscape,
}

/// Responsive layout metrics for one row of the organizer thumbnail grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GridMetrics {
    /// Number of page cards rendered per row (`1..=10`).
    pub(crate) cols: usize,
    /// Card outer width in points.
    pub(crate) card_w: f32,
    /// Inner paper slot maximum width in points.
    pub(crate) paper_max_w: f32,
    /// Inner paper slot maximum height in points.
    pub(crate) paper_max_h: f32,
}

/// Computes responsive grid column count and card/paper box dimensions for `canvas_width` and `scale`.
#[must_use]
pub(crate) fn compute_grid_metrics(canvas_width: f32, scale: f32) -> GridMetrics {
    let s = scale.clamp(ORG_SCALE_MIN, ORG_SCALE_MAX);
    // Reserve padding + 16 px overlay scrollbar gutter.
    let usable = (canvas_width - GRID_PAD_X_PX * 2.0 - 16.0).max(160.0);
    let target_card_w = (176.0 * s).clamp(116.0, 310.0);
    let cols = ((usable + GRID_GAP_PX) / (target_card_w + GRID_GAP_PX))
        .floor()
        .clamp(1.0, 10.0) as usize;
    let total_gaps = GRID_GAP_PX * cols.saturating_sub(1) as f32;
    let card_w = ((usable - total_gaps) / cols as f32)
        .floor()
        .clamp(110.0, 340.0);
    let paper_max_w = (card_w - 26.0).max(84.0);
    let paper_max_h = (paper_max_w * 1.28).round();
    GridMetrics {
        cols,
        card_w,
        paper_max_w,
        paper_max_h,
    }
}

/// Parses a 1-based page range string such as `"1-3, 5, 8-10"` into sorted 0-based page indices.
/// Invalid tokens are ignored; reversed ranges like `"5-3"` are normalized to `3..=5`; out-of-range
/// numbers are clamped to `1..=page_count`.
#[must_use]
pub(crate) fn parse_page_range(spec: &str, page_count: usize) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    if page_count == 0 {
        return out;
    }
    for token in spec.split([',', ';']) {
        let part = token.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a, b)) = part.split_once('-') {
            let Ok(start_1) = a.trim().parse::<usize>() else {
                continue;
            };
            let Ok(end_1) = b.trim().parse::<usize>() else {
                continue;
            };
            if start_1 == 0 && end_1 == 0 {
                continue;
            }
            let lo = start_1.min(end_1).clamp(1, page_count);
            let hi = start_1.max(end_1).clamp(1, page_count);
            for one_based in lo..=hi {
                out.insert(one_based - 1);
            }
        } else if let Ok(num) = part.parse::<usize>()
            && (1..=page_count).contains(&num)
        {
            out.insert(num - 1);
        }
    }
    out
}

/// Computes the 0-based page selection matching `preset` against `meta`.
#[must_use]
pub(crate) fn select_by_preset(
    preset: SelectPreset,
    meta: &[OrganizerPageMeta],
) -> BTreeSet<usize> {
    match preset {
        SelectPreset::All => (0..meta.len()).collect(),
        SelectPreset::None => BTreeSet::new(),
        // Displayed 2, 4, 6... (0-based odd indices).
        SelectPreset::Even => (0..meta.len()).filter(|i| i % 2 == 1).collect(),
        // Displayed 1, 3, 5... (0-based even indices).
        SelectPreset::Odd => (0..meta.len()).filter(|i| i % 2 == 0).collect(),
        SelectPreset::Portrait => meta
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.is_portrait().then_some(i))
            .collect(),
        SelectPreset::Landscape => meta
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.is_landscape().then_some(i))
            .collect(),
    }
}

/// Formats the centered caption beneath page thumbnail `index`.
/// Shows `"1"` normally, or `"A-1 (1)"` when a distinct custom PDF `/PageLabels` label exists.
#[must_use]
pub(crate) fn format_page_caption(index: usize, meta: Option<&OrganizerPageMeta>) -> String {
    let physical = (index + 1).to_string();
    match meta.and_then(|m| m.custom_label.as_deref()) {
        Some(custom) if !custom.is_empty() && custom != physical => {
            format!("{custom} ({physical})")
        }
        _ => physical,
    }
}

/// Reads lightweight per-page dimensions and `/PageLabels` directly from `pdf_bytes`.
///
/// Caps eager per-page box probing at 4,096 pages (seeding remaining pages from Page 0) and
/// eager `/PageLabels` extraction at 20,000 pages so 100k+ page PDFs open rapidly.
fn inspect_pdf_pages(pdf_bytes: &[u8]) -> Vec<OrganizerPageMeta> {
    const MAX_EAGER_BOXES: usize = 4_096;
    const MAX_EAGER_LABELS: usize = 20_000;

    let Ok(doc) = ecclesia_mupdf::Document::from_bytes(pdf_bytes, "application/pdf") else {
        return Vec::new();
    };
    let count = doc.page_count().unwrap_or(0);
    if count == 0 {
        return Vec::new();
    }
    let labels = if count <= MAX_EAGER_LABELS {
        doc.page_labels().ok().flatten()
    } else {
        None
    };
    let first_dim = doc
        .page_box(0, PageBox::Crop)
        .ok()
        .map_or((612.0, 792.0), |r| {
            ((r.x1 - r.x0).abs().max(1.0), (r.y1 - r.y0).abs().max(1.0))
        });
    let probe = count.min(MAX_EAGER_BOXES);
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let (w, h) = if idx == 0 {
            first_dim
        } else if idx < probe {
            doc.page_box(idx, PageBox::Crop)
                .ok()
                .map_or(first_dim, |r| {
                    ((r.x1 - r.x0).abs().max(1.0), (r.y1 - r.y0).abs().max(1.0))
                })
        } else {
            first_dim
        };
        let custom_label = labels.as_ref().and_then(|v| v.get(idx).cloned());
        out.push(OrganizerPageMeta {
            width_pt: w,
            height_pt: h,
            custom_label,
        });
    }
    out
}

/// Returns the organizer's process-scoped temp cache directory for rendered thumbnail PNGs.
fn thumb_cache_dir() -> PathBuf {
    std::env::temp_dir()
        .join("ecclesiapdf-organizer-thumbs")
        .join(format!("pid-{}", std::process::id()))
}

/// Monochrome vector icons for the Organize Pages workspace, tinted to theme color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrgIcon {
    RotateLeft,
    RotateRight,
    InsertBlank,
    InsertFile,
    Extract,
    Split,
    Merge,
    Duplicate,
    Crop,
    Uncrop,
    Labels,
    Undo,
    Redo,
    MoveEarlier,
    MoveLater,
    ZoomIn,
    ZoomOut,
    OrganizeBadge,
}

impl OrgIcon {
    fn svg(self) -> &'static str {
        match self {
            Self::RotateLeft => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/></svg>"##
            }
            Self::RotateRight => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-3-6.7L21 8"/><path d="M21 3v5h-5"/></svg>"##
            }
            Self::InsertBlank => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="12" y1="11" x2="12" y2="17"/><line x1="9" y1="14" x2="15" y2="14"/></svg>"##
            }
            Self::InsertFile => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><path d="M12 18v-6"/><path d="M9 15l3 3 3-3"/></svg>"##
            }
            Self::Extract => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><path d="M12 12v6"/><path d="M9 15l3-3 3 3"/></svg>"##
            }
            Self::Split => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="7" height="16" rx="1.5"/><rect x="14" y="4" width="7" height="16" rx="1.5"/><line x1="12" y1="2" x2="12" y2="22" stroke-dasharray="2 2"/></svg>"##
            }
            Self::Merge => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="8" height="10" rx="1.5"/><rect x="13" y="10" width="8" height="10" rx="1.5"/><path d="M11 9h4a2 2 0 0 1 2 2v1"/></svg>"##
            }
            Self::Duplicate => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>"##
            }
            Self::Crop => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 2v14a2 2 0 0 0 2 2h14"/><path d="M18 22V8a2 2 0 0 0-2-2H2"/></svg>"##
            }
            Self::Uncrop => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 3 21 3 21 9"/><polyline points="9 21 3 21 3 15"/><line x1="21" y1="3" x2="14" y2="10"/><line x1="3" y1="21" x2="10" y2="14"/></svg>"##
            }
            Self::Labels => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20.59 13.41l-7.17 7.17a2 2 0 0 1-2.83 0L2 12V2h10l8.59 8.59a2 2 0 0 1 0 2.82z"/><line x1="7" y1="7" x2="7.01" y2="7"/></svg>"##
            }
            Self::Undo => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 14L4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/></svg>"##
            }
            Self::Redo => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 14l5-5-5-5"/><path d="M20 9H9.5a5.5 5.5 0 0 0 0 11H13"/></svg>"##
            }
            Self::MoveEarlier => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>"##
            }
            Self::MoveLater => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"##
            }
            Self::ZoomIn => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>"##
            }
            Self::ZoomOut => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="5" y1="12" x2="19" y2="12"/></svg>"##
            }
            Self::OrganizeBadge => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="8" rx="1.2"/><rect x="14" y="3" width="7" height="8" rx="1.2"/><rect x="3" y="14" width="7" height="7" rx="1.2"/><rect x="14" y="14" width="7" height="7" rx="1.2"/></svg>"##
            }
        }
    }

    fn uri(self) -> String {
        static CACHE: [OnceLock<String>; 18] = [
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
        ];
        CACHE[self as usize]
            .get_or_init(|| {
                format!(
                    "data:image/svg+xml;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(self.svg().as_bytes())
                )
            })
            .clone()
    }
}

fn org_icon(
    icon: OrgIcon,
    size: f32,
    tint: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    image(icon.uri())
        .w(px(size))
        .h(px(size))
        .flex_shrink(0.0)
        .object_fit(ResizeMode::Contain)
        .tint_color(tint)
        .accessibility_elements_hidden(true)
}

/// Active background thumbnail worker state for one `org_rev` snapshot.
struct ThumbWorkerState {
    rev: u64,
    bytes: Arc<Vec<u8>>,
    doc: Option<Arc<Mutex<ecclesia_mupdf::Document>>>,
    queue: VecDeque<usize>,
    queued_set: HashSet<usize>,
    running: bool,
    task: Option<Spawned<()>>,
}

impl ThumbWorkerState {
    fn empty() -> Self {
        Self {
            rev: 0,
            bytes: Arc::new(Vec::new()),
            doc: None,
            queue: VecDeque::new(),
            queued_set: HashSet::new(),
            running: false,
            task: None,
        }
    }
}

/// Reactive state owned by [`super::pro_pdf_ui::ProPdfUiState`] for the full-workspace
/// Organize Pages workspace.
#[derive(Clone, Copy)]
pub(crate) struct OrganizerUiState {
    organizer: Stored<Option<PageOrganizer>>,
    org_rev: Signal<u64>,
    doc_name: Signal<String>,
    page_meta: Signal<Vec<OrganizerPageMeta>>,
    selected: Signal<BTreeSet<usize>>,
    anchor: Signal<Option<usize>>,
    thumb_scale: Signal<f32>,
    canvas_width: Signal<f32>,
    range_input: Signal<String>,
    page_label_prefix: Signal<String>,
    page_label_style: Signal<PageLabelStyle>,
    split_chunk_pages: Signal<String>,
    status: Signal<String>,
    drag_pages: Signal<Option<Vec<usize>>>,
    drag_drop_before: Signal<Option<usize>>,
    drag_origin: Stored<Option<(usize, Option<Point<Points>>)>>,
    thumbs_ready: Signal<HashMap<(u64, usize), SharedString>>,
    thumb_worker: Stored<ThumbWorkerState>,
}

impl OrganizerUiState {
    /// Allocates empty organizer workspace state.
    pub(crate) fn new() -> Self {
        Self {
            organizer: stored(None),
            org_rev: signal(0),
            doc_name: signal(String::new()),
            page_meta: signal(Vec::new()),
            selected: signal(BTreeSet::new()),
            anchor: signal(None),
            thumb_scale: signal(ORG_SCALE_DEFAULT),
            canvas_width: signal(960.0),
            range_input: signal(String::new()),
            page_label_prefix: signal("A-".to_owned()),
            page_label_style: signal(PageLabelStyle::Decimal),
            split_chunk_pages: signal("5".to_owned()),
            status: signal(String::new()),
            drag_pages: signal(None),
            drag_drop_before: signal(None),
            drag_origin: stored(None),
            thumbs_ready: signal(HashMap::new()),
            thumb_worker: stored(ThumbWorkerState::empty()),
        }
    }

    /// Loads `path` into the organizer session and selects `initial_page`.
    pub(crate) fn load_document(self, path: &Path, initial_page: usize) {
        self.clear_drag();
        self.status.set(String::new());
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.doc_name.set(name);
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(org) = PageOrganizer::new(bytes)
        {
            let meta = inspect_pdf_pages(org.bytes());
            let count = meta.len();
            let mut sel = BTreeSet::new();
            if count > 0 {
                let first = initial_page.min(count - 1);
                sel.insert(first);
                self.anchor.set(Some(first));
            } else {
                self.anchor.set(None);
            }
            self.organizer.with(|slot| *slot = Some(org));
            self.page_meta.set(meta);
            self.selected.set(sel);
            self.bump_rev_and_reset_thumbs();
        } else {
            self.organizer.with(|slot| *slot = None);
            self.page_meta.set(Vec::new());
            self.selected.set(BTreeSet::new());
            self.anchor.set(None);
            self.stop_thumb_worker();
        }
    }

    /// Releases background thumbnail tasks and temporary PNGs when closing the workspace.
    pub(crate) fn on_close(self) {
        self.clear_drag();
        self.stop_thumb_worker();
        self.thumbs_ready.set(HashMap::new());
        let dir = thumb_cache_dir();
        let _ = std::fs::remove_dir_all(dir);
    }

    fn clear_drag(self) {
        self.drag_pages.set(None);
        self.drag_drop_before.set(None);
        self.drag_origin.with(|slot| *slot = None);
    }

    fn stop_thumb_worker(self) {
        self.thumb_worker.with(|w| {
            w.task = None;
            w.running = false;
            w.queue.clear();
            w.queued_set.clear();
            w.doc = None;
        });
    }

    fn bump_rev_and_reset_thumbs(self) {
        let next_rev = self.org_rev.get_untracked().wrapping_add(1).max(1);
        let bytes = self
            .organizer
            .with(|opt| opt.as_ref().map(|o| o.bytes().to_vec()).unwrap_or_default());
        self.org_rev.set(next_rev);
        self.thumbs_ready.set(HashMap::new());
        self.thumb_worker.with(|w| {
            w.task = None;
            w.running = false;
            w.rev = next_rev;
            w.bytes = Arc::new(bytes);
            w.doc = None;
            w.queue.clear();
            w.queued_set.clear();
        });
        // Prime the first screenful of thumbnails immediately so page 1..=16 appear right away.
        let count = self.page_meta.with_untracked(Vec::len);
        if count > 0 {
            let initial_end = count.saturating_sub(1).min(15);
            self.request_thumbs(0..=initial_end);
        }
    }

    /// Re-reads page metadata after an organizer mutation, clamping selection cleanly.
    fn sync_after_mutation(self, next_selection: Option<BTreeSet<usize>>) {
        let meta = self.organizer.with(|opt| {
            opt.as_ref()
                .map_or_else(Vec::new, |o| inspect_pdf_pages(o.bytes()))
        });
        let count = meta.len();
        self.page_meta.set(meta);
        let mut sel = next_selection.unwrap_or_else(|| self.selected.get_untracked());
        sel.retain(|&p| p < count);
        if sel.is_empty() && count > 0 {
            sel.insert(0);
        }
        let first = sel.iter().next().copied();
        self.selected.set(sel);
        self.anchor.set(first);
        self.bump_rev_and_reset_thumbs();
    }

    /// Queues visible + nearby pages for asynchronous MuPDF thumbnail rendering.
    fn request_thumbs(self, shown: std::ops::RangeInclusive<usize>) {
        let count = self.page_meta.with_untracked(Vec::len);
        let Some(wanted) = thumbnails::wanted(shown, count) else {
            return;
        };
        let rev = self.org_rev.get_untracked();
        if rev == 0 {
            return;
        }
        let mut need_start = false;
        self.thumb_worker.with(|w| {
            if w.rev != rev {
                return;
            }
            // Prioritize newly visible pages at the front of the render queue.
            for page in wanted.rev() {
                let already_ready = self
                    .thumbs_ready
                    .with_untracked(|m| m.contains_key(&(rev, page)));
                if !already_ready && w.queued_set.insert(page) {
                    w.queue.push_front(page);
                }
            }
            if !w.running && !w.queue.is_empty() {
                w.running = true;
                need_start = true;
            }
        });
        if need_start {
            self.pump_thumb_worker(rev);
        }
    }

    /// Streams queued thumbnail PNG renders off-thread one page at a time for instant progressive paint.
    fn pump_thumb_worker(self, rev: u64) {
        let task = spawn(async move {
            let folder = thumb_cache_dir();
            let _ = std::fs::create_dir_all(&folder);
            loop {
                if self.org_rev.get_untracked() != rev {
                    return;
                }
                let next_step = self.thumb_worker.with(|w| {
                    if w.rev != rev {
                        return None;
                    }
                    let page = w.queue.pop_front()?;
                    w.queued_set.remove(&page);
                    Some((page, w.doc.clone(), Arc::clone(&w.bytes)))
                });
                let Some((page, existing_doc, bytes)) = next_step else {
                    self.thumb_worker.with(|w| {
                        if w.rev == rev {
                            w.running = false;
                            w.task = None;
                        }
                    });
                    return;
                };
                if self
                    .thumbs_ready
                    .with_untracked(|m| m.contains_key(&(rev, page)))
                {
                    continue;
                }
                let out_path = folder.join(format!("r{rev}-p{page}.png"));
                let render_res = blocking(move || {
                    let doc_arc = match existing_doc {
                        Some(d) => d,
                        None => {
                            let opened =
                                ecclesia_mupdf::Document::from_bytes(&bytes, "application/pdf")
                                    .ok()?;
                            Arc::new(Mutex::new(opened))
                        }
                    };
                    let png = {
                        let guard = doc_arc.lock().ok()?;
                        let p = guard.load_page(page).ok()?;
                        let bounds = p.bounds().ok()?;
                        let pw = (bounds.x1 - bounds.x0).abs().max(1.0);
                        let ph = (bounds.y1 - bounds.y0).abs().max(1.0);
                        let scale = (ORG_THUMB_RENDER_WIDTH as f32 / pw.max(ph)).clamp(0.15, 2.5);
                        p.render(&Matrix::scale(scale, scale), Background::White)
                            .ok()?
                            .to_png()
                            .ok()?
                    };
                    write_atomically(&out_path, &png).ok()?;
                    Some((doc_arc, out_path))
                })
                .await;

                if self.org_rev.get_untracked() != rev {
                    return;
                }
                if let Ok(Some((doc_arc, path))) = render_res {
                    self.thumb_worker.with(|w| {
                        if w.rev == rev && w.doc.is_none() {
                            w.doc = Some(doc_arc);
                        }
                    });
                    let uri = SharedString::from(path.to_string_lossy().into_owned());
                    self.thumbs_ready.update(|map| {
                        map.insert((rev, page), uri);
                    });
                }
            }
        });
        self.thumb_worker.with(|w| {
            if w.rev == rev {
                w.task = Some(task);
            }
        });
    }

    fn thumb_file(self, rev: u64, page: usize) -> Option<SharedString> {
        self.thumbs_ready.with(|map| map.get(&(rev, page)).cloned())
    }

    fn can_undo(self) -> bool {
        let _rev = self.org_rev.get();
        self.organizer
            .with(|opt| opt.as_ref().is_some_and(PageOrganizer::can_undo))
    }

    fn can_redo(self) -> bool {
        let _rev = self.org_rev.get();
        self.organizer
            .with(|opt| opt.as_ref().is_some_and(PageOrganizer::can_redo))
    }

    fn selected_vec(self) -> Vec<usize> {
        self.selected
            .with_untracked(|s| s.iter().copied().collect())
    }

    fn execute_command(
        self,
        label: &'static str,
        cmd: PageCommand,
        next_selection: Option<BTreeSet<usize>>,
        success_status: Option<String>,
    ) {
        let result = self
            .organizer
            .with(|opt| opt.as_mut().map(|org| org.execute(label, cmd)).transpose());
        match result {
            Ok(Some(())) => {
                self.status.set(success_status.unwrap_or_default());
                self.sync_after_mutation(next_selection);
            }
            Ok(None) => {}
            Err(err) => self.status.set(err.to_string()),
        }
    }

    fn select_click(self, idx: usize, ctrl: bool, shift: bool) {
        let count = self.page_meta.with_untracked(Vec::len);
        if idx >= count {
            return;
        }
        if shift {
            let anchor = self.anchor.get_untracked().unwrap_or(idx).min(count - 1);
            let lo = anchor.min(idx);
            let hi = anchor.max(idx);
            let range: BTreeSet<usize> = (lo..=hi).collect();
            self.selected.set(range);
        } else if ctrl {
            self.selected.update(|sel| {
                if !sel.remove(&idx) {
                    sel.insert(idx);
                }
            });
            self.anchor.set(Some(idx));
        } else {
            let mut sel = BTreeSet::new();
            sel.insert(idx);
            self.selected.set(sel);
            self.anchor.set(Some(idx));
        }
    }

    fn toggle_checkbox(self, idx: usize) {
        self.selected.update(|sel| {
            if !sel.remove(&idx) {
                sel.insert(idx);
            }
        });
        self.anchor.set(Some(idx));
    }

    fn apply_preset(self, preset: SelectPreset) {
        let sel = self
            .page_meta
            .with_untracked(|meta| select_by_preset(preset, meta));
        let first = sel.iter().next().copied();
        self.selected.set(sel);
        self.anchor.set(first);
    }

    fn apply_range_input(self) {
        let raw = self.range_input.get_untracked();
        let count = self.page_meta.with_untracked(Vec::len);
        let sel = parse_page_range(&raw, count);
        let first = sel.iter().next().copied();
        self.selected.set(sel);
        self.anchor.set(first);
    }

    fn step_zoom(self, delta_steps: f32) {
        let cur = self.thumb_scale.get_untracked();
        let next = (cur + delta_steps * ORG_SCALE_STEP).clamp(ORG_SCALE_MIN, ORG_SCALE_MAX);
        self.thumb_scale.set((next * 100.0).round() / 100.0);
    }

    fn undo(self) {
        let changed = self
            .organizer
            .with(|opt| opt.as_mut().and_then(PageOrganizer::undo).is_some());
        if changed {
            self.status.set(String::new());
            self.sync_after_mutation(None);
        }
    }

    fn redo(self) {
        let changed = self
            .organizer
            .with(|opt| opt.as_mut().and_then(PageOrganizer::redo).is_some());
        if changed {
            self.status.set(String::new());
            self.sync_after_mutation(None);
        }
    }

    fn rotate_pages(self, pages: Vec<usize>, delta: PageRotationDelta) {
        if pages.is_empty() {
            return;
        }
        self.execute_command("rotate", PageCommand::Rotate { pages, delta }, None, None);
    }

    fn move_single_earlier(self, idx: usize) {
        if idx == 0 {
            return;
        }
        let mut sel = BTreeSet::new();
        sel.insert(idx - 1);
        self.execute_command(
            "reorder",
            PageCommand::DragReorder {
                selected: vec![idx],
                drop_before: idx - 1,
            },
            Some(sel),
            None,
        );
    }

    fn move_single_later(self, idx: usize) {
        let count = self.page_meta.with_untracked(Vec::len);
        if idx + 1 >= count {
            return;
        }
        let mut sel = BTreeSet::new();
        sel.insert(idx + 1);
        self.execute_command(
            "reorder",
            PageCommand::DragReorder {
                selected: vec![idx],
                drop_before: idx + 2,
            },
            Some(sel),
            None,
        );
    }

    fn duplicate_pages(self, pages: Vec<usize>) {
        if pages.is_empty() {
            return;
        }
        self.execute_command("duplicate", PageCommand::Duplicate(pages), None, None);
    }

    fn delete_pages(self, pages: Vec<usize>) {
        let count = self.page_meta.with_untracked(Vec::len);
        if pages.is_empty() || pages.len() >= count {
            return;
        }
        let first_del = pages[0];
        let new_count = count - pages.len();
        let mut next_sel = BTreeSet::new();
        if new_count > 0 {
            next_sel.insert(first_del.min(new_count - 1));
        }
        self.execute_command("delete", PageCommand::Delete(pages), Some(next_sel), None);
    }

    fn insert_blank_after_selection(self) {
        let count = self.page_meta.with_untracked(Vec::len);
        let last_sel = self
            .selected
            .with_untracked(|s| s.iter().next_back().copied());
        let at_index = last_sel.map_or(count, |p| (p + 1).min(count));
        let (w, h) = self.page_meta.with_untracked(|meta| {
            let ref_idx = last_sel.unwrap_or_else(|| count.saturating_sub(1));
            meta.get(ref_idx)
                .map_or((612.0, 792.0), |m| (m.width_pt, m.height_pt))
        });
        let mut next_sel = BTreeSet::new();
        next_sel.insert(at_index);
        self.execute_command(
            "insert-blank",
            PageCommand::InsertBlank {
                at_index,
                width_pt: w,
                height_pt: h,
            },
            Some(next_sel),
            None,
        );
    }

    fn commit_drag_reorder(self, drop_before: usize) {
        let Some(dragged) = self.drag_pages.get_untracked() else {
            self.clear_drag();
            return;
        };
        self.clear_drag();
        let count = self.page_meta.with_untracked(Vec::len);
        if dragged.is_empty() || drop_before > count {
            return;
        }
        // Dropping onto the exact same position is a no-op.
        if dragged.len() == 1 && (drop_before == dragged[0] || drop_before == dragged[0] + 1) {
            return;
        }
        let before_count = dragged.iter().filter(|&&i| i < drop_before).count();
        let dest_start = drop_before.saturating_sub(before_count);
        let next_sel: BTreeSet<usize> = (dest_start..dest_start + dragged.len()).collect();
        self.execute_command(
            "drag-reorder",
            PageCommand::DragReorder {
                selected: dragged,
                drop_before,
            },
            Some(next_sel),
            None,
        );
    }
}

/// Mounts the full-workspace Organize Pages view inside the main window.
pub(crate) fn organizer_workspace(
    org: OrganizerUiState,
    close: impl Fn() + Copy + 'static,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    // Bind Escape globally while Organize Pages is open (even when a sidebar input has focus).
    let always = KeyOptions {
        when: nsh_core::keymap::When::Always,
        ..KeyOptions::default()
    };
    on_key_with("escape", always, move |_| {
        if org.drag_pages.get_untracked().is_some() {
            org.clear_drag();
        } else {
            close();
        }
    });
    on_key("mod+a", move |_| org.apply_preset(SelectPreset::All));
    on_key("mod+z", move |_| org.undo());
    on_key("mod+y", move |_| org.redo());
    on_key("mod+shift+z", move |_| org.redo());
    on_key("mod+=", move |_| org.step_zoom(1.0));
    on_key("mod+plus", move |_| org.step_zoom(1.0));
    on_key("mod+-", move |_| org.step_zoom(-1.0));
    on_key("mod+0", move |_| org.thumb_scale.set(ORG_SCALE_DEFAULT));

    // Async file actions (Insert from PDF, Extract Selected, Split, Merge, Save Organized PDF).
    let insert_from_pdf = move || {
        let Some(current_bytes) = org
            .organizer
            .with(|opt| opt.as_ref().map(|o| o.bytes().to_vec()))
        else {
            return;
        };
        let count = org.page_meta.with_untracked(Vec::len);
        let at_index = org
            .selected
            .with_untracked(|s| s.iter().next_back().map_or(count, |p| (p + 1).min(count)));
        let dialog = OpenDialog::files()
            .title(t!("pro.org.insert_pick"))
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = answer.await else {
                return;
            };
            let Some(src_path) = paths.into_iter().next() else {
                return;
            };
            let res = blocking(move || {
                let src_bytes = std::fs::read(&src_path).map_err(|e| e.to_string())?;
                let added = ecclesia_mupdf::Document::from_bytes(&src_bytes, "application/pdf")
                    .and_then(|d| d.page_count())
                    .unwrap_or(0);
                let merged = insert_pages_from(&current_bytes, &src_bytes, &[], at_index)
                    .map_err(|e| e.to_string())?;
                Ok::<(Vec<u8>, usize), String>((merged, added))
            })
            .await;
            match res {
                Ok(Ok((merged, added))) => {
                    let applied = org.organizer.with(|opt| {
                        opt.as_mut()
                            .map(|o| o.apply_bytes("insert-pdf", merged))
                            .transpose()
                    });
                    match applied {
                        Ok(Some(())) => {
                            let next_sel: BTreeSet<usize> =
                                (at_index..at_index + added.max(1)).collect();
                            org.status.set(t!("pro.org.inserted_done", count = added));
                            org.sync_after_mutation(Some(next_sel));
                        }
                        Ok(None) => {}
                        Err(err) => org.status.set(err.to_string()),
                    }
                }
                Ok(Err(err)) => org.status.set(err),
                Err(err) => org.status.set(err.to_string()),
            }
        });
    };

    let extract_selected = move || {
        let pages = org.selected_vec();
        if pages.is_empty() {
            return;
        }
        let Some(current_bytes) = org
            .organizer
            .with(|opt| opt.as_ref().map(|o| o.bytes().to_vec()))
        else {
            return;
        };
        let dialog = SaveDialog::new()
            .title(t!("pro.org.extract_save"))
            .file_name("extracted-pages.pdf")
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            let count = pages.len();
            let res =
                blocking(move || extract_pages(&current_bytes, &pages).map_err(|e| e.to_string()))
                    .await;
            match res {
                Ok(Ok(out)) => {
                    if write_atomically(&dest, &out).is_ok() {
                        org.status.set(t!("pro.org.extracted_done", count = count));
                        workspaces.open_paths(vec![dest]);
                    }
                }
                Ok(Err(err)) => org.status.set(err),
                Err(err) => org.status.set(err.to_string()),
            }
        });
    };

    let split_pdf_action = move || {
        let bytes_opt = org
            .organizer
            .with(|opt| opt.as_ref().map(|o| o.bytes().to_vec()))
            .or_else(|| {
                panes
                    .active()
                    .tabs
                    .shown_path()
                    .and_then(|p| std::fs::read(p).ok())
            });
        let Some(bytes) = bytes_opt else {
            return;
        };
        let chunk: usize = org
            .split_chunk_pages
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(5)
            .max(1);
        let dialog = OpenDialog::folders().title(t!("pro.org.split_folder"));
        let answer = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(dirs)) = answer.await else {
                return;
            };
            let Some(out_dir) = dirs.into_iter().next() else {
                return;
            };
            let res = blocking(move || {
                let parts =
                    split_pdf(&bytes, &SplitStrategy::EveryN(chunk)).map_err(|e| e.to_string())?;
                for (idx, part) in parts.iter().enumerate() {
                    let dest = out_dir.join(format!("{}-{}.pdf", part.label, idx + 1));
                    write_atomically(&dest, &part.bytes).map_err(|e| e.to_string())?;
                }
                Ok::<usize, String>(parts.len())
            })
            .await;
            match res {
                Ok(Ok(count)) => org.status.set(t!("pro.org.split_done", count = count)),
                Ok(Err(err)) => org.status.set(err),
                Err(err) => org.status.set(err.to_string()),
            }
        });
    };

    let merge_pdfs_action = move || {
        let dialog = OpenDialog::files()
            .title(t!("pro.org.merge_pick"))
            .multiple(true)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = answer.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            let save_dialog = SaveDialog::new()
                .title(t!("pro.org.merge_save"))
                .file_name("merged.pdf")
                .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
            let Ok(Some(dest)) = pick_save_path(save_dialog).await else {
                return;
            };
            let res = blocking(move || {
                let sources: Vec<MergeSource> = paths
                    .iter()
                    .filter_map(|p| {
                        let bytes = std::fs::read(p).ok()?;
                        let title = p.file_stem()?.to_string_lossy().into_owned();
                        Some(MergeSource {
                            title,
                            bytes,
                            page_indices: None,
                        })
                    })
                    .collect();
                merge_pdfs(&sources, OutlineSynthesis::PerFile).map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(out)) => {
                    if write_atomically(&dest, &out).is_ok() {
                        org.status.set(t!("pro.saved"));
                        workspaces.open_paths(vec![dest]);
                    }
                }
                Ok(Err(err)) => org.status.set(err),
                Err(err) => org.status.set(err.to_string()),
            }
        });
    };

    let auto_crop_action = move || {
        let Some(bytes) = org
            .organizer
            .with(|opt| opt.as_ref().map(|o| o.bytes().to_vec()))
        else {
            return;
        };
        let selected = org.selected_vec();
        let total = org.page_meta.with_untracked(Vec::len);
        let scope = if selected.is_empty() || selected.len() == total {
            PageApplyScope::All
        } else {
            PageApplyScope::Explicit(selected)
        };
        spawn(async move {
            let res = blocking(move || {
                auto_crop_to_content(&bytes, 12.0, &scope).map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(cropped)) => {
                    let applied = org.organizer.with(|opt| {
                        opt.as_mut()
                            .map(|o| o.apply_bytes("auto-crop", cropped))
                            .transpose()
                    });
                    match applied {
                        Ok(Some(())) => {
                            org.status.set(String::new());
                            org.sync_after_mutation(None);
                        }
                        Ok(None) => {}
                        Err(err) => org.status.set(err.to_string()),
                    }
                }
                Ok(Err(err)) => org.status.set(err),
                Err(err) => org.status.set(err.to_string()),
            }
        });
    };

    let save_organized = move || {
        let Some(bytes) = org
            .organizer
            .with(|opt| opt.as_ref().map(|o| o.bytes().to_vec()))
        else {
            return;
        };
        let suggested = {
            let cur = org.doc_name.get_untracked();
            if let Some(stem) = cur.strip_suffix(".pdf") {
                format!("{stem}-organized.pdf")
            } else {
                "organized.pdf".to_owned()
            }
        };
        let dialog = SaveDialog::new()
            .title(t!("pro.org.save"))
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && write_atomically(&dest, &bytes).is_ok()
            {
                org.status.set(t!("pro.saved"));
                workspaces.open_paths(vec![dest]);
            }
        });
    };

    view()
        .absolute()
        .inset_0()
        .z_index(30)
        .flex_1()
        .size_full()
        .direction(move || live.read(crate::l10n::direction))
        .bg(move || theme().background)
        .overflow_hidden()
        .on_mouse_up(move |_: &MouseEvent| {
            if org.drag_pages.get_untracked().is_some() || org.drag_origin.with(|o| o.is_some()) {
                org.clear_drag();
            }
        })
        .child(header_bar(org, save_organized, close))
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex_row()
                .overflow_hidden()
                .child(left_tools_rail(
                    org,
                    insert_from_pdf,
                    extract_selected,
                    split_pdf_action,
                    merge_pdfs_action,
                    auto_crop_action,
                ))
                .child(thumbnail_workspace_canvas(org)),
        )
}

/// Top Organize Pages header bar: title, file/count badges, Undo/Redo, zoom, Save, Close.
fn header_bar(
    org: OrganizerUiState,
    save_organized: impl Fn() + Copy + 'static,
    close: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let header_divider = || {
        view()
            .w(px(1.0))
            .h(px(20.0))
            .mx(px(4.0))
            .bg(move || theme().border)
    };

    view()
        .h(px(50.0))
        .w_full()
        .flex_shrink(0.0)
        .flex_row()
        .items_center()
        .justify_between()
        .px_4()
        .gap_3()
        .bg(move || theme().card)
        .border_b_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .min_w(px(0.0))
                .flex_1()
                .child(
                    view()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .items_center()
                        .justify_center()
                        .bg(organizer_accent_blue)
                        .child(org_icon(OrgIcon::OrganizeBadge, 15.0, move || {
                            white().into()
                        })),
                )
                .child(
                    text(move || t!("pro.org.title"))
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(when(
                    move || !org.doc_name.get().is_empty(),
                    move || {
                        text(move || org.doc_name.get())
                            .text_size(px(12.0))
                            .truncate()
                            .max_w(px(280.0))
                            .text_color(move || theme().muted_foreground)
                    },
                ))
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(10.0))
                        .bg(move || theme().secondary)
                        .child(
                            text(move || {
                                let count = org.page_meta.with(Vec::len);
                                t!("pro.org.pages_count", count = count)
                            })
                            .text_size(px(11.5))
                            .tabular_nums()
                            .text_color(move || theme().secondary_foreground),
                        ),
                )
                .child(when(
                    move || org.selected.with(|s| !s.is_empty()),
                    move || {
                        view()
                            .px(px(8.0))
                            .py(px(2.5))
                            .rounded(px(10.0))
                            .bg(organizer_accent_tint)
                            .child(
                                text(move || {
                                    let sel = org.selected.with(BTreeSet::len);
                                    t!("pro.org.selected_count", count = sel)
                                })
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .tabular_nums()
                                .text_color(organizer_accent_blue),
                            )
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .flex_shrink(0.0)
                .child(header_icon_button(
                    OrgIcon::Undo,
                    t!("command.undo"),
                    move || org.can_undo(),
                    move || org.undo(),
                ))
                .child(header_icon_button(
                    OrgIcon::Redo,
                    t!("command.redo"),
                    move || org.can_redo(),
                    move || org.redo(),
                ))
                .child(header_divider())
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().background)
                        .child(
                            button()
                                .accessibility_label(t!("pro.org.zoom_out"))
                                .on_press(move || org.step_zoom(-1.0))
                                .cursor(Cursor::Pointer)
                                .w(px(28.0))
                                .h(px(28.0))
                                .items_center()
                                .justify_center()
                                .rounded_l(px(5.0))
                                .hover(|s| s.bg(move || theme().accent))
                                .child(org_icon(OrgIcon::ZoomOut, 13.0, move || {
                                    theme().foreground
                                })),
                        )
                        .child(
                            button()
                                .accessibility_label(t!("pro.org.zoom_reset"))
                                .on_press(move || org.thumb_scale.set(ORG_SCALE_DEFAULT))
                                .cursor(Cursor::Pointer)
                                .h(px(28.0))
                                .px(px(8.0))
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(move || theme().accent))
                                .child(
                                    text(move || {
                                        format!(
                                            "{}%",
                                            (org.thumb_scale.get() * 100.0).round() as i32
                                        )
                                    })
                                    .text_size(px(12.0))
                                    .tabular_nums()
                                    .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            button()
                                .accessibility_label(t!("pro.org.zoom_in"))
                                .on_press(move || org.step_zoom(1.0))
                                .cursor(Cursor::Pointer)
                                .w(px(28.0))
                                .h(px(28.0))
                                .items_center()
                                .justify_center()
                                .rounded_r(px(5.0))
                                .hover(|s| s.bg(move || theme().accent))
                                .child(org_icon(OrgIcon::ZoomIn, 13.0, move || theme().foreground)),
                        ),
                )
                .child(header_divider())
                .child(
                    button()
                        .accessibility_label(t!("pro.org.save"))
                        .on_press(save_organized)
                        .cursor(Cursor::Pointer)
                        .h(px(32.0))
                        .px_3p5()
                        .rounded(px(6.0))
                        .items_center()
                        .justify_center()
                        .bg(organizer_accent_blue)
                        .hover(|s| s.opacity(0.9))
                        .active(|s| s.opacity(0.8))
                        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                        .child(
                            text(move || t!("pro.org.save"))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(white),
                        ),
                )
                .child(close_x_button(t!("action.close"), 30.0, 12.0, 6.0, close)),
        )
}

fn header_icon_button(
    icon: OrgIcon,
    label: String,
    enabled: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(label.clone())
        .disabled(move || !enabled())
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .h(px(30.0))
        .px_2p5()
        .gap_1p5()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .bg(transparent_black)
        .hover(|s| s.bg(move || theme().accent))
        .style_when(move || !enabled(), |s| s.opacity(0.42))
        .child(org_icon(icon, 14.0, move || theme().foreground))
        .child(
            text(label)
                .text_size(px(12.0))
                .text_color(move || theme().foreground),
        )
}

/// Left vertical Organize Pages tools panel.
fn left_tools_rail(
    org: OrganizerUiState,
    insert_from_pdf: impl Fn() + Copy + 'static,
    extract_selected: impl Fn() + Copy + 'static,
    split_pdf_action: impl Fn() + Copy + 'static,
    merge_pdfs_action: impl Fn() + Copy + 'static,
    auto_crop_action: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let has_selection = move || org.selected.with(|s| !s.is_empty());
    let can_delete = move || {
        let sel = org.selected.with(BTreeSet::len);
        let total = org.page_meta.with(Vec::len);
        sel > 0 && sel < total
    };
    let has_pages = move || org.page_meta.with(|m| !m.is_empty());

    let rail_content = view()
        .w_full()
        .p_3()
        .gap_3p5()
        // Section 1: Select pages
        .child(
            view()
                .gap_2()
                .child(rail_section_header(t!("pro.org.section_select")))
                .child(
                    view()
                        .flex_row()
                        .gap_1p5()
                        .child(select_chip(t!("pro.org.select_all"), move || {
                            org.apply_preset(SelectPreset::All);
                        }))
                        .child(select_chip(t!("pro.org.select_none"), move || {
                            org.apply_preset(SelectPreset::None);
                        }))
                        .child(select_chip(t!("pro.org.select_even"), move || {
                            org.apply_preset(SelectPreset::Even);
                        })),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_1p5()
                        .child(select_chip(t!("pro.org.select_odd"), move || {
                            org.apply_preset(SelectPreset::Odd);
                        }))
                        .child(select_chip(t!("pro.org.select_portrait"), move || {
                            org.apply_preset(SelectPreset::Portrait);
                        }))
                        .child(select_chip(t!("pro.org.select_landscape"), move || {
                            org.apply_preset(SelectPreset::Landscape);
                        })),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(
                            view().flex_1().min_w(px(0.0)).child(
                                field(
                                    input()
                                        .value(move || org.range_input.get())
                                        .on_change(move |v: &str| {
                                            org.range_input.set(v.to_owned());
                                        })
                                        .on_submit(move |_: &str| org.apply_range_input())
                                        .placeholder(t!("pro.org.range_placeholder"))
                                        .label(t!("pro.org.section_select")),
                                )
                                .min_h(px(28.0))
                                .h(px(28.0))
                                .px_2()
                                .text_size(px(12.0)),
                            ),
                        )
                        .child(
                            button()
                                .accessibility_label(t!("pro.org.range_apply"))
                                .on_press(move || org.apply_range_input())
                                .cursor(Cursor::Pointer)
                                .h(px(28.0))
                                .px_2p5()
                                .rounded(px(6.0))
                                .items_center()
                                .justify_center()
                                .bg(move || theme().secondary)
                                .hover(|s| s.bg(move || theme().accent))
                                .child(
                                    text(move || t!("pro.org.range_apply"))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().secondary_foreground),
                                ),
                        ),
                ),
        )
        .child(rail_divider())
        // Section 2: Insert
        .child(
            view()
                .gap_1()
                .child(rail_section_header(t!("pro.org.section_insert")))
                .child(rail_action_row(
                    OrgIcon::InsertBlank,
                    t!("pro.org.insert_blank"),
                    has_pages,
                    false,
                    move || org.insert_blank_after_selection(),
                ))
                .child(rail_action_row(
                    OrgIcon::InsertFile,
                    t!("pro.org.insert_from_pdf"),
                    has_pages,
                    false,
                    insert_from_pdf,
                )),
        )
        .child(rail_divider())
        // Section 3: Page options
        .child(
            view()
                .gap_1()
                .child(rail_section_header(t!("pro.org.section_edit")))
                .child(rail_action_row(
                    OrgIcon::RotateLeft,
                    t!("pro.org.rotate_ccw"),
                    has_selection,
                    false,
                    move || {
                        org.rotate_pages(org.selected_vec(), PageRotationDelta::CounterClockwise90)
                    },
                ))
                .child(rail_action_row(
                    OrgIcon::RotateRight,
                    t!("pro.org.rotate_cw"),
                    has_selection,
                    false,
                    move || org.rotate_pages(org.selected_vec(), PageRotationDelta::Clockwise90),
                ))
                .child(rail_action_row(
                    OrgIcon::Duplicate,
                    t!("pro.org.duplicate"),
                    has_selection,
                    false,
                    move || org.duplicate_pages(org.selected_vec()),
                ))
                .child(rail_trash_row(
                    t!("pro.org.delete"),
                    can_delete,
                    move || org.delete_pages(org.selected_vec()),
                )),
        )
        .child(rail_divider())
        // Section 4: Extract, Split & Merge
        .child(
            view()
                .gap_1()
                .child(rail_section_header(t!("pro.org.section_split_merge")))
                .child(rail_action_row(
                    OrgIcon::Extract,
                    t!("pro.org.extract"),
                    has_selection,
                    false,
                    extract_selected,
                ))
                .child(rail_action_row(
                    OrgIcon::Split,
                    t!("pro.org.split"),
                    has_pages,
                    false,
                    split_pdf_action,
                ))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px_2()
                        .py(px(2.0))
                        .gap_2()
                        .child(
                            text(move || t!("pro.org.split_chunk"))
                                .text_size(px(11.5))
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            view().w(px(64.0)).child(
                                field(
                                    input()
                                        .value(move || org.split_chunk_pages.get())
                                        .on_change(move |v: &str| {
                                            org.split_chunk_pages.set(v.to_owned());
                                        })
                                        .placeholder("5")
                                        .label(t!("pro.org.split_chunk")),
                                )
                                .min_h(px(26.0))
                                .h(px(26.0))
                                .px_2()
                                .text_size(px(12.0)),
                            ),
                        ),
                )
                .child(rail_action_row(
                    OrgIcon::Merge,
                    t!("pro.org.merge"),
                    || true,
                    false,
                    merge_pdfs_action,
                )),
        )
        .child(rail_divider())
        // Section 5: Crop & Labels
        .child(
            view()
                .gap_1p5()
                .child(rail_section_header(t!("pro.org.section_crop_labels")))
                .child(rail_action_row(
                    OrgIcon::Crop,
                    t!("pro.org.auto_crop"),
                    has_pages,
                    false,
                    auto_crop_action,
                ))
                .child(rail_action_row(
                    OrgIcon::Uncrop,
                    t!("pro.org.uncrop"),
                    has_pages,
                    false,
                    move || {
                        let sel = org.selected_vec();
                        let total = org.page_meta.with_untracked(Vec::len);
                        let scope = if sel.is_empty() || sel.len() == total {
                            PageApplyScope::All
                        } else {
                            PageApplyScope::Explicit(sel)
                        };
                        org.execute_command("uncrop", PageCommand::Uncrop(scope), None, None);
                    },
                ))
                .child(
                    view()
                        .mt(px(4.0))
                        .p_2()
                        .gap_2()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().background)
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .child(org_icon(OrgIcon::Labels, 13.0, move || {
                                    theme().muted_foreground
                                }))
                                .child(
                                    text(move || t!("pro.org.label_prefix"))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            field(
                                input()
                                    .value(move || org.page_label_prefix.get())
                                    .on_change(move |v: &str| {
                                        org.page_label_prefix.set(v.to_owned());
                                    })
                                    .placeholder(t!("pro.org.label_prefix_placeholder"))
                                    .label(t!("pro.org.label_prefix")),
                            )
                            .min_h(px(28.0))
                            .h(px(28.0))
                            .px_2()
                            .text_size(px(12.0)),
                        )
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
                                .child(label_style_chip(
                                    "1,2,3",
                                    PageLabelStyle::Decimal,
                                    org.page_label_style,
                                ))
                                .child(label_style_chip(
                                    "I,II",
                                    PageLabelStyle::UpperRoman,
                                    org.page_label_style,
                                ))
                                .child(label_style_chip(
                                    "i,ii",
                                    PageLabelStyle::LowerRoman,
                                    org.page_label_style,
                                ))
                                .child(label_style_chip(
                                    "A,B",
                                    PageLabelStyle::UpperAlpha,
                                    org.page_label_style,
                                )),
                        )
                        .child(
                            button()
                                .accessibility_label(t!("pro.org.apply_labels"))
                                .disabled(move || !has_pages())
                                .on_press(move || {
                                    let prefix = org.page_label_prefix.get_untracked();
                                    let style = org.page_label_style.get_untracked();
                                    org.execute_command(
                                        "page-labels",
                                        PageCommand::SetPageLabels(vec![PageLabelRange {
                                            start_page: 0,
                                            style,
                                            prefix,
                                            start_number: 1,
                                        }]),
                                        None,
                                        None,
                                    );
                                })
                                .cursor(Cursor::Pointer)
                                .h(px(28.0))
                                .w_full()
                                .rounded(px(6.0))
                                .items_center()
                                .justify_center()
                                .bg(move || theme().secondary)
                                .hover(|s| s.bg(move || theme().accent))
                                .child(
                                    text(move || t!("pro.org.apply_labels"))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().secondary_foreground),
                                ),
                        ),
                ),
        )
        // Status banner when present
        .child(when(
            move || !org.status.get().is_empty(),
            move || {
                view()
                    .p_2()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().secondary)
                    .child(
                        text(move || org.status.get())
                            .text_size(px(11.5))
                            .text_color(move || theme().secondary_foreground),
                    )
            },
        ));

    view()
        .w(px(LEFT_RAIL_WIDTH_PX))
        .h_full()
        .flex_shrink(0.0)
        .bg(move || theme().sidebar)
        .border_r_1()
        .border_color(move || theme().border)
        .overflow_hidden()
        .child(popup_scroll(rail_content).flex_1().min_h(px(0.0)))
}

fn rail_section_header(label: String) -> impl IntoElement {
    text(label)
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().muted_foreground)
        .px(px(4.0))
}

fn rail_divider() -> impl IntoElement {
    view().h(px(1.0)).w_full().bg(move || theme().border)
}

fn select_chip(label: String, on_press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .accessibility_label(label.clone())
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .flex_1()
        .h(px(26.0))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.8))
        .child(
            text(label)
                .text_size(px(11.5))
                .text_color(move || theme().foreground),
        )
}

fn label_style_chip(
    label: &'static str,
    style: PageLabelStyle,
    active: Signal<PageLabelStyle>,
) -> impl IntoElement {
    let is_active = move || active.get() == style;
    button()
        .accessibility_label(label)
        .on_press(move || active.set(style))
        .cursor(Cursor::Pointer)
        .flex_1()
        .h(px(24.0))
        .rounded(px(5.0))
        .items_center()
        .justify_center()
        .bg(move || {
            if is_active() {
                AdaptiveColor::from(organizer_accent_blue())
            } else {
                theme().secondary
            }
        })
        .hover(|s| s.opacity(0.9))
        .child(
            text(label)
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if is_active() {
                        white().into()
                    } else {
                        theme().secondary_foreground
                    }
                }),
        )
}

fn rail_action_row(
    icon: OrgIcon,
    label: String,
    enabled: impl Fn() -> bool + Copy + 'static,
    destructive: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(label.clone())
        .disabled(move || !enabled())
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(px(32.0))
        .px_2()
        .gap_2p5()
        .flex_row()
        .items_center()
        .rounded(px(6.0))
        .bg(transparent_black)
        .hover(move |s| {
            if destructive {
                s.bg(danger_red_tint)
            } else {
                s.bg(move || theme().sidebar_accent)
            }
        })
        .active(|s| s.opacity(0.8))
        .style_when(move || !enabled(), |s| s.opacity(0.42))
        .child(org_icon(icon, 15.0, move || {
            if destructive {
                danger_red().into()
            } else {
                theme().sidebar_foreground
            }
        }))
        .child(text(label).text_size(px(12.5)).text_color(move || {
            if destructive {
                danger_red().into()
            } else {
                theme().sidebar_foreground
            }
        }))
}

fn rail_trash_row(
    label: String,
    enabled: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(label.clone())
        .disabled(move || !enabled())
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(px(32.0))
        .px_2()
        .gap_2p5()
        .flex_row()
        .items_center()
        .rounded(px(6.0))
        .bg(transparent_black)
        .hover(|s| s.bg(danger_red_tint))
        .active(|s| s.opacity(0.8))
        .style_when(move || !enabled(), |s| s.opacity(0.42))
        .child(shell_icon(ShellIcon::Trash, 15.0, move || {
            danger_red().into()
        }))
        .child(text(label).text_size(px(12.5)).text_color(danger_red))
}

/// Main scrollable thumbnail grid canvas with live column reflow, `Ctrl+Scroll` zoom,
/// multi-selection, and drag-and-drop page reordering.
fn thumbnail_workspace_canvas(org: OrganizerUiState) -> impl IntoElement {
    let cols_sig = signal(
        compute_grid_metrics(
            org.canvas_width.get_untracked(),
            org.thumb_scale.get_untracked(),
        )
        .cols,
    );
    effect(move || {
        let w = org.canvas_width.get();
        let s = org.thumb_scale.get();
        let next = compute_grid_metrics(w, s).cols;
        if cols_sig.get_untracked() != next {
            cols_sig.set(next);
        }
    });

    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(move || theme().muted)
        .overflow_hidden()
        .on_layout(move |frame: &Bounds<Points>| {
            let w = frame.size.width.0;
            if w > 120.0 && (org.canvas_width.get_untracked() - w).abs() > 2.0 {
                org.canvas_width.set(w);
            }
        })
        .on_wheel(move |event: &WheelEvent| {
            if !(event.modifiers.ctrl || event.modifiers.cmd) {
                return;
            }
            let dy = match event.delta {
                WheelDelta::Points(pt) => pt.y.0,
                WheelDelta::Lines(pt) => pt.y,
            };
            if dy < -0.01 {
                org.step_zoom(1.0);
            } else if dy > 0.01 {
                org.step_zoom(-1.0);
            }
        })
        // Top contextual guidance / active drag strip
        .child(
            view()
                .h(px(30.0))
                .w_full()
                .flex_shrink(0.0)
                .px_5()
                .flex_row()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(move || theme().border)
                .bg(move || {
                    if org.drag_pages.with(Option::is_some) {
                        AdaptiveColor::from(organizer_accent_tint())
                    } else {
                        theme().background
                    }
                })
                .child(
                    text(move || {
                        if let Some(dragged) = org.drag_pages.get() {
                            t!("pro.org.dragging", count = dragged.len())
                        } else {
                            t!("pro.org.hint")
                        }
                    })
                    .text_size(px(11.5))
                    .truncate()
                    .text_color(move || {
                        if org.drag_pages.with(Option::is_some) {
                            organizer_accent_blue().into()
                        } else {
                            theme().muted_foreground
                        }
                    }),
                ),
        )
        .child(when(
            move || org.page_meta.with(Vec::is_empty),
            move || {
                view().flex_1().items_center().justify_center().p_6().child(
                    text(move || t!("pro.org.empty"))
                        .text_size(px(14.0))
                        .text_color(move || theme().muted_foreground),
                )
            },
        ))
        .child(when(
            move || org.page_meta.with(|m| !m.is_empty()),
            move || {
                view().flex_1().min_h(px(0.0)).child(dynamic(move || {
                    let cols = cols_sig.get();
                    untracked(move || {
                        list(
                            move || org.page_meta.with(Vec::len).div_ceil(cols),
                            move |at: Position| organizer_grid_row(at, cols, org),
                        )
                        .on_viewable_items_change(move |items: &ViewableItems| {
                            let count = org.page_meta.with_untracked(Vec::len);
                            if count == 0 {
                                return;
                            }
                            let rows = items.indices();
                            let first = (*rows.start()).saturating_mul(cols).min(count - 1);
                            let last = (*rows.end())
                                .saturating_add(1)
                                .saturating_mul(cols)
                                .saturating_sub(1)
                                .min(count - 1);
                            org.request_thumbs(first..=last);
                        })
                        .label(t!("pro.org.title"))
                        .py_5()
                        .flex_1()
                        .into_element()
                    })
                }))
            },
        ))
}

/// One virtualized row of `cols` page cards.
fn organizer_grid_row(at: Position, cols: usize, org: OrganizerUiState) -> impl IntoElement {
    let mut row = view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(GRID_GAP_PX))
        .px(px(GRID_PAD_X_PX))
        .pb(px(GRID_GAP_PX));

    for col in 0..cols {
        let page_index = move || at.index().saturating_mul(cols).saturating_add(col);
        row = row.child(view().flex_1().min_w(px(0.0)).child(when(
            move || page_index() < org.page_meta.with(Vec::len),
            move || organizer_page_card(page_index, org),
        )));
    }
    row
}

/// One page thumbnail card:
/// - Vertical blue drop-line indicator on the left edge when a drag hovers over this slot.
/// - Clean top 26 px action strip (revealed on hover/selection) with top-left checkbox + quick actions.
/// - Crisp white paper sheet with real MuPDF thumbnail image sized proportionally to the page box.
/// - Centered page number / custom label pill underneath.
fn organizer_page_card(
    index: impl Fn() -> usize + Copy + 'static,
    org: OrganizerUiState,
) -> impl IntoElement {
    let hovered = signal(false);
    let is_selected = move || {
        let i = index();
        org.selected.with(|s| s.contains(&i))
    };
    let is_being_dragged = move || {
        let i = index();
        org.drag_pages
            .with(|opt| opt.as_ref().is_some_and(|v| v.contains(&i)))
    };
    let is_drop_target = move || org.drag_drop_before.get() == Some(index());
    let show_controls = move || hovered.get() || is_selected();

    let metrics = move || compute_grid_metrics(org.canvas_width.get(), org.thumb_scale.get());
    let paper_size = move || {
        let m = metrics();
        let (pw, ph) = org.page_meta.with(|list| {
            list.get(index())
                .map_or((612.0, 792.0), |p| (p.width_pt, p.height_pt))
        });
        thumbnails::frame(pw, ph, m.paper_max_w, m.paper_max_h)
    };

    // Card header bar (checkbox on left, quick actions on right) - reserved height prevents layout shift.
    let card_header = view()
        .h(px(26.0))
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(2.0))
        .child(when(show_controls, move || {
            let checked = is_selected;
            button()
                .accessibility_label(move || {
                    Some(SharedString::from(t!(
                        "pro.org.select_page_checkbox",
                        page = index() + 1
                    )))
                })
                .on_press(move || org.toggle_checkbox(index()))
                .cursor(Cursor::Pointer)
                .w(px(18.0))
                .h(px(18.0))
                .rounded(px(4.0))
                .items_center()
                .justify_center()
                .border_1()
                .border_color(move || {
                    if checked() {
                        organizer_accent_blue().into()
                    } else {
                        theme().border
                    }
                })
                .bg(move || {
                    if checked() {
                        AdaptiveColor::from(organizer_accent_blue())
                    } else {
                        theme().card
                    }
                })
                .child(when(checked, move || {
                    check_mark(11.0, move || white().into())
                }))
        }))
        .child(when(show_controls, move || {
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .px(px(3.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .bg(move || theme().card)
                .border_1()
                .border_color(move || theme().border)
                .shadow_sm()
                .child(card_quick_icon(
                    OrgIcon::RotateLeft,
                    t!("pro.org.rotate_ccw"),
                    move || org.rotate_pages(vec![index()], PageRotationDelta::CounterClockwise90),
                ))
                .child(card_quick_icon(
                    OrgIcon::RotateRight,
                    t!("pro.org.rotate_cw"),
                    move || org.rotate_pages(vec![index()], PageRotationDelta::Clockwise90),
                ))
                .child(card_quick_icon(
                    OrgIcon::MoveEarlier,
                    t!("pro.org.move_up"),
                    move || org.move_single_earlier(index()),
                ))
                .child(card_quick_icon(
                    OrgIcon::MoveLater,
                    t!("pro.org.move_down"),
                    move || org.move_single_later(index()),
                ))
                .child(card_quick_icon(
                    OrgIcon::Duplicate,
                    t!("pro.org.duplicate"),
                    move || org.duplicate_pages(vec![index()]),
                ))
                .child(card_quick_trash(move || {
                    org.delete_pages(vec![index()]);
                }))
        }));

    // Paper sheet containing the real MuPDF rendered PNG thumbnail.
    let paper_sheet = view()
        .w(move || px(paper_size().0))
        .h(move || px(paper_size().1))
        .bg(white())
        .rounded(px(2.0))
        .border_1()
        .border_color(move || {
            if is_selected() {
                organizer_accent_blue().into()
            } else {
                theme().border
            }
        })
        .shadow_md()
        .overflow_hidden()
        .child(when(
            move || org.thumb_file(org.org_rev.get(), index()).is_some(),
            move || {
                image(move || {
                    org.thumb_file(org.org_rev.get(), index())
                        .unwrap_or_default()
                })
                .object_fit(ResizeMode::Contain)
                .size_full()
            },
        ));

    // Centered paper slot + page number caption: handles selection clicks and drag-to-reorder cleanly.
    let paper_interactive = view()
        .w_full()
        .items_center()
        .gap_2()
        .cursor(Cursor::Pointer)
        .on_press_down(move |_: &PressEvent| {
            org.drag_origin.with(|slot| *slot = Some((index(), None)));
        })
        .on_mouse_move(move |ev: &MouseEvent| {
            if ev.pressed_button == Some(MouseButton::Left) {
                if org.drag_pages.get_untracked().is_some() {
                    org.drag_drop_before.set(Some(index()));
                } else {
                    let origin = org.drag_origin.with(|slot| {
                        let (origin_idx, start_opt) = (*slot)?;
                        match start_opt {
                            Some(start_pos) => Some((origin_idx, start_pos)),
                            None => {
                                *slot = Some((origin_idx, Some(ev.position)));
                                None
                            }
                        }
                    });
                    if let Some((origin_idx, start_pos)) = origin {
                        let dx = ev.position.x.0 - start_pos.x.0;
                        let dy = ev.position.y.0 - start_pos.y.0;
                        if (dx * dx + dy * dy).sqrt() >= DRAG_THRESHOLD_PX {
                            let dragged = org.selected.with_untracked(|sel| {
                                if sel.contains(&origin_idx) && !sel.is_empty() {
                                    sel.iter().copied().collect()
                                } else {
                                    vec![origin_idx]
                                }
                            });
                            org.drag_pages.set(Some(dragged));
                            org.drag_drop_before.set(Some(index()));
                        }
                    }
                }
            }
        })
        .on_mouse_up(move |ev: &MouseEvent| {
            if ev.button != Some(MouseButton::Left) {
                return;
            }
            if org.drag_pages.get_untracked().is_some() {
                org.commit_drag_reorder(index());
            } else {
                let had_origin = org
                    .drag_origin
                    .with(|slot| slot.take().is_some_and(|(o, _)| o == index()));
                if had_origin {
                    org.select_click(
                        index(),
                        ev.modifiers.ctrl || ev.modifiers.cmd,
                        ev.modifiers.shift,
                    );
                }
            }
        })
        .child(
            view()
                .w(move || px(metrics().paper_max_w + 6.0))
                .h(move || px(metrics().paper_max_h + 6.0))
                .items_center()
                .justify_center()
                .child(paper_sheet),
        )
        .child(
            view()
                .px(px(9.0))
                .py(px(2.0))
                .rounded(px(10.0))
                .bg(move || {
                    if is_selected() {
                        organizer_accent_blue()
                    } else {
                        transparent_black()
                    }
                })
                .child(
                    text(move || {
                        let i = index();
                        org.page_meta
                            .with(|list| format_page_caption(i, list.get(i)))
                    })
                    .text_size(px(12.0))
                    .tabular_nums()
                    .truncate()
                    .max_w(move || px(metrics().paper_max_w))
                    .style_when(is_selected, |s| s.font_weight(FontWeight::SEMIBOLD))
                    .text_color(move || {
                        if is_selected() {
                            white().into()
                        } else {
                            theme().foreground
                        }
                    }),
                ),
        );

    // Outer card with optional vertical blue drag-insertion indicator on the left edge.
    view()
        .relative()
        .w_full()
        .p(px(8.0))
        .gap_1p5()
        .rounded(px(10.0))
        .border_2()
        .border_color(move || {
            if is_selected() {
                organizer_accent_blue().into()
            } else if hovered.get() {
                theme().border
            } else {
                transparent_black().into()
            }
        })
        .bg(move || {
            if is_selected() {
                AdaptiveColor::from(organizer_accent_tint())
            } else if hovered.get() {
                theme().card
            } else {
                AdaptiveColor::from(transparent_black())
            }
        })
        .style_when(is_being_dragged, |s| s.opacity(0.45))
        .on_mouse_enter(move |_: &MouseEvent| {
            hovered.set(true);
            if org.drag_pages.get_untracked().is_some() {
                org.drag_drop_before.set(Some(index()));
            }
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            hovered.set(false);
            if org.drag_drop_before.get_untracked() == Some(index()) {
                org.drag_drop_before.set(None);
            }
        })
        .child(when(is_drop_target, move || {
            view()
                .absolute()
                .left(px(-6.0))
                .top(px(8.0))
                .bottom(px(8.0))
                .w(px(3.5))
                .rounded(px(2.0))
                .bg(organizer_accent_blue)
                .pointer_events(PointerEvents::None)
        }))
        .child(card_header)
        .child(paper_interactive)
}

fn card_quick_icon(
    icon: OrgIcon,
    label: String,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(label)
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .w(px(20.0))
        .h(px(20.0))
        .rounded(px(4.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .child(org_icon(icon, 12.0, move || theme().foreground))
}

fn card_quick_trash(on_press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .accessibility_label(t!("pro.org.delete"))
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .w(px(20.0))
        .h(px(20.0))
        .rounded(px(4.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(danger_red_tint))
        .child(shell_icon(ShellIcon::Trash, 12.0, move || {
            danger_red().into()
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_meta() -> Vec<OrganizerPageMeta> {
        vec![
            OrganizerPageMeta {
                width_pt: 612.0,
                height_pt: 792.0,
                custom_label: None,
            },
            OrganizerPageMeta {
                width_pt: 792.0,
                height_pt: 612.0,
                custom_label: Some("A-1".to_owned()),
            },
            OrganizerPageMeta {
                width_pt: 595.0,
                height_pt: 842.0,
                custom_label: Some("3".to_owned()),
            },
            OrganizerPageMeta {
                width_pt: 842.0,
                height_pt: 595.0,
                custom_label: None,
            },
        ]
    }

    #[test]
    fn parse_page_range_handles_singles_ranges_reversed_and_clamping() {
        let got = parse_page_range("1-3, 5, 10-8, bad, 0, 99", 10);
        let expected: BTreeSet<usize> = [0, 1, 2, 4, 7, 8, 9].into_iter().collect();
        assert_eq!(got, expected);
        assert!(parse_page_range("1-3", 0).is_empty());
        assert!(parse_page_range("   ", 5).is_empty());
    }

    #[test]
    fn select_by_preset_matches_all_even_odd_portrait_and_landscape() {
        let meta = sample_meta();
        assert_eq!(
            select_by_preset(SelectPreset::All, &meta),
            [0, 1, 2, 3].into_iter().collect()
        );
        assert!(select_by_preset(SelectPreset::None, &meta).is_empty());
        assert_eq!(
            select_by_preset(SelectPreset::Odd, &meta),
            [0, 2].into_iter().collect()
        );
        assert_eq!(
            select_by_preset(SelectPreset::Even, &meta),
            [1, 3].into_iter().collect()
        );
        assert_eq!(
            select_by_preset(SelectPreset::Portrait, &meta),
            [0, 2].into_iter().collect()
        );
        assert_eq!(
            select_by_preset(SelectPreset::Landscape, &meta),
            [1, 3].into_iter().collect()
        );
    }

    #[test]
    fn compute_grid_metrics_scales_smoothly_across_widths_and_zoom() {
        let narrow = compute_grid_metrics(420.0, ORG_SCALE_DEFAULT);
        let desktop = compute_grid_metrics(1100.0, ORG_SCALE_DEFAULT);
        let zoomed_out = compute_grid_metrics(1100.0, ORG_SCALE_MIN);
        let zoomed_in = compute_grid_metrics(1100.0, ORG_SCALE_MAX);

        assert!(narrow.cols >= 1 && narrow.cols < desktop.cols);
        assert!(zoomed_out.cols > desktop.cols);
        assert!(zoomed_in.cols < desktop.cols);
        assert!(zoomed_in.paper_max_w > desktop.paper_max_w);
        assert!(desktop.paper_max_w > zoomed_out.paper_max_w);
    }

    #[test]
    fn format_page_caption_shows_custom_label_only_when_distinct() {
        let meta = sample_meta();
        assert_eq!(format_page_caption(0, meta.first()), "1");
        assert_eq!(format_page_caption(1, meta.get(1)), "A-1 (2)");
        assert_eq!(format_page_caption(2, meta.get(2)), "3");
        assert_eq!(format_page_caption(5, None), "6");
    }

    #[test]
    fn page_organizer_apply_bytes_supports_undo_and_redo() {
        let pdf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let bytes = std::fs::read(&pdf).expect("corpus pdf exists");
        let mut org = PageOrganizer::new(bytes.clone()).expect("organizer loads pdf");
        assert!(!org.can_undo());
        let dup = ecclesia_core::page_ops::duplicate_pages(&bytes, &[0]).expect("duplicate ok");
        org.apply_bytes("composite-test", dup)
            .expect("apply_bytes ok");
        assert!(org.can_undo());
        assert!(!org.can_redo());
        assert_eq!(org.undo().as_deref(), Some("composite-test"));
        assert!(!org.can_undo());
        assert!(org.can_redo());
        assert_eq!(org.redo().as_deref(), Some("composite-test"));
        assert!(org.can_undo());
    }
}
