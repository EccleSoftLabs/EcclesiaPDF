//! Thumbnails (plan R.5), the view: the sidebar's grid of pages, each drawn small with its label under it, the
//! reader's active page highlighted in a bold crimson frame and badge; a press goes there. Supports expanding
//! up to 4 columns and resizing page thumbnails interactively with `Ctrl+Scroll` (or `Ctrl+=` / `Ctrl+-` / `Ctrl+0`).
//! Only the rows near the list's viewport exist and are rendered, on the shared render workers below the tiles on
//! screen; each rendered page is kept on disk, named by the file, page and revision, so reopening the file shows
//! them at once.
//!
//! shortcut: the cache folder is never trimmed; the library's housekeeping (K.20) bounds it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ecclesia_core::document::{Document, SharedMupdf};
use ecclesia_core::shared::{pool, registry};
use ecclesia_core::thumbnail;
use ecclesia_features::read::thumbnails::{self, RENDER_WIDTH};
use nsh_base::{button, theme};
use nsh_core::color::{transparent_black, white};
use nsh_core::element::SharedString;
use nsh_core::prelude::*;

use crate::goto::PageState;
use crate::tabs::TabState;

/// Reference Letter-sheet aspect ratio (`width`, `height`) and width clamps for page thumbnails.
const LETTER_RATIO: f32 = 176.0 / 136.0;
const MIN_TILE_WIDTH: f32 = 84.0;
const MAX_TILE_WIDTH: f32 = 420.0;
/// Base per-column width step at 100% thumbnail scale (1→2 at 310, 2→3 at 470, 3→4 at 630).
const BASE_COLUMN_STRIDE: f32 = 155.0;
/// Maximum number of thumbnail columns shown side by side in the expanded Pages sidebar.
const MAX_COLUMNS: usize = 4;
/// Minimum, default, maximum, and step for `Ctrl+Zoom` thumbnail scaling in the Pages sidebar.
pub(crate) const THUMB_SCALE_MIN: f32 = 0.60;
pub(crate) const THUMB_SCALE_DEFAULT: f32 = 1.0;
pub(crate) const THUMB_SCALE_MAX: f32 = 2.20;
pub(crate) const THUMB_SCALE_STEP: f32 = 0.15;

/// Bold crimson active-page highlight border color (high contrast in both Light and Dark themes).
fn active_page_red() -> Hsla {
    Hsla::parse_hex("#dc2626").expect("valid hex color")
}

/// Soft warm crimson highlight tint behind the active page tile card.
fn active_page_tint() -> Hsla {
    let mut c = active_page_red();
    c.a = 0.12;
    c
}

/// How many page thumbnails fit per row for a left drawer of `drawer_width` points at `scale` (`1..=4`).
pub(crate) fn columns_for_width_and_scale(drawer_width: f32, scale: f32) -> usize {
    let s = scale.clamp(THUMB_SCALE_MIN, THUMB_SCALE_MAX);
    // At scale == 1.0: 2 cols at >= 310, 3 cols at >= 470, 4 cols at >= 630.
    let two = (BASE_COLUMN_STRIDE * 2.0 * s).max(200.0);
    let three = ((BASE_COLUMN_STRIDE * 3.0 + 5.0) * s).max(300.0);
    let four = ((BASE_COLUMN_STRIDE * 4.0 + 10.0) * s).max(400.0);
    if drawer_width >= four {
        MAX_COLUMNS
    } else if drawer_width >= three {
        3
    } else if drawer_width >= two {
        2
    } else {
        1
    }
}

/// How many page thumbnails fit per row for a left drawer of `drawer_width` points at default scale (`1..=4`).
#[cfg(test)]
pub(crate) fn columns_for_width(drawer_width: f32) -> usize {
    columns_for_width_and_scale(drawer_width, THUMB_SCALE_DEFAULT)
}

/// Steps `scale_sig` by `steps * THUMB_SCALE_STEP` (clamped to `[THUMB_SCALE_MIN, THUMB_SCALE_MAX]`).
/// When zooming in on a single-column drawer that is narrower than the newly scaled thumbnail target,
/// smoothly widens `drawer_width` (up to `max_drawer_width`) so `Ctrl+Zoom` visibly enlarges pages immediately.
pub(crate) fn step_thumbnail_scale(
    scale_sig: Signal<f32>,
    drawer_width: Option<Signal<f32>>,
    max_drawer_width: f32,
    steps: f32,
) {
    let cur = scale_sig.get_untracked();
    let next = (cur + steps * THUMB_SCALE_STEP).clamp(THUMB_SCALE_MIN, THUMB_SCALE_MAX);
    scale_sig.set(next);
    if steps > 0.0
        && let Some(width_sig) = drawer_width
    {
        let max_w = max_drawer_width.max(180.0);
        let cur_w = width_sig.get_untracked().clamp(180.0, max_w);
        let desired_single_drawer = (226.0 * next + 34.0).clamp(cur_w, max_w);
        if desired_single_drawer > cur_w + 1.0 && columns_for_width_and_scale(cur_w, next) == 1 {
            width_sig.set(desired_single_drawer.round().min(max_w));
        }
    }
}

/// Thumbnail frame box `(width, height)` for `cols` columns inside `drawer_width` at `scale`,
/// filling each column cleanly while keeping the Letter aspect ratio and never overflowing horizontally.
fn cell_box_scaled(drawer_width: f32, cols: usize, scale: f32) -> (f32, f32) {
    let cols_f = cols.max(1) as f32;
    let gaps = 6.0 * cols.saturating_sub(1) as f32;
    // Account for 3 px trailing resize gutter, 12 px outer horizontal padding (6 px each side), ~7 px scrollbar,
    // and 12 px active-ring/frame padding per tile.
    let avail = ((drawer_width - 22.0 - gaps) / cols_f) - 12.0;
    let target_cap = (240.0 * scale.clamp(THUMB_SCALE_MIN, THUMB_SCALE_MAX))
        .clamp(MIN_TILE_WIDTH, MAX_TILE_WIDTH);
    let max_fit = avail.min(target_cap).max(MIN_TILE_WIDTH);
    let w = max_fit.min(avail.max(MIN_TILE_WIDTH)).floor();
    let h = (w * LETTER_RATIO).round();
    (w, h)
}

/// Maps a visible virtual-row range (`start_row..=end_row`) with `cols` pages per row to the inclusive page range.
fn page_range_for_rows(
    rows: std::ops::RangeInclusive<usize>,
    cols: usize,
    page_count: usize,
) -> Option<std::ops::RangeInclusive<usize>> {
    if page_count == 0 || cols == 0 {
        return None;
    }
    let first = (*rows.start()).saturating_mul(cols).min(page_count - 1);
    let last = (*rows.end())
        .saturating_add(1)
        .saturating_mul(cols)
        .saturating_sub(1)
        .min(page_count - 1);
    Some(first..=last)
}

/// The document thumbnails are made from, found once its pages are reported.
struct Source {
    document: Arc<Document>,
    mupdf: SharedMupdf,
    /// The file's identity, for the cache names.
    key: u64,
    folder: PathBuf,
}

/// The rendered thumbnails and the renders under way.
#[derive(Clone, Copy)]
pub(crate) struct Thumbnails {
    /// Each rendered page's file.
    ready: Signal<HashMap<usize, SharedString>>,
    /// The renders under way, by page: dropping one cancels it.
    running: Stored<HashMap<usize, Spawned<()>>>,
    source: Stored<Option<Source>>,
    /// Active document path being opened asynchronously so duplicate opens are coalesced.
    opening_for: Stored<Option<PathBuf>>,
    /// Async open task handle; replaced/cancelled immediately when switching away.
    opening_task: Stored<Option<Spawned<()>>>,
    /// Requested pages waiting while [`Self::opening_task`] opens the document off-thread.
    pending_pages: Stored<Vec<usize>>,
    tabs: TabState,
}

impl Thumbnails {
    pub(crate) fn new(tabs: TabState) -> Self {
        let thumbs = Self {
            ready: signal(HashMap::new()),
            running: stored(HashMap::new()),
            source: stored(None),
            opening_for: stored(None),
            opening_task: stored(None),
            pending_pages: stored(Vec::new()),
            tabs,
        };
        // Immediately hibernate the previous document's thumbnail source and cancel in-flight
        // thumbnail renders whenever the active tab changes or closes.
        effect(move || {
            let _shown = tabs.shown_path();
            untracked(|| thumbs.reset());
        });
        thumbs
    }

    fn reset(self) {
        self.running.with(HashMap::clear);
        self.opening_task.with(|task| *task = None);
        self.opening_for.with(|for_path| *for_path = None);
        self.pending_pages.with(Vec::clear);
        self.source.with(|source| *source = None);
        self.ready.set(HashMap::new());
    }

    /// Takes the canvas's `pages` event: a document (or none) was opened, so every thumbnail goes.
    pub(crate) fn on_canvas_event(self, event: &NativeEvent) {
        if &*event.name == "pages" {
            self.reset();
        }
    }

    /// The list shows rows `shown` of `count`: render what is near them, cancel what isn't.
    fn request(self, shown: std::ops::RangeInclusive<usize>, count: usize) {
        let Some(wanted) = thumbnails::wanted(shown, count) else {
            return;
        };
        self.running
            .with(|running| running.retain(|page, _| wanted.contains(page)));
        self.pending_pages
            .with(|pending| pending.retain(|page| wanted.contains(page)));
        for page in wanted {
            let known = self.ready.with(|ready| ready.contains_key(&page))
                || self.running.with(|running| running.contains_key(&page));
            if !known {
                self.start(page);
            }
        }
    }

    /// Shows page `page`'s thumbnail from the disk cache, or starts rendering it without blocking
    /// the UI thread on document parsing.
    fn start(self, page: usize) {
        let Some(shown) = untracked(|| self.tabs.shown_path()) else {
            return;
        };
        if self.source.with(|source| source.is_none()) {
            self.pending_pages.with(|pending| {
                if !pending.contains(&page) {
                    pending.push(page);
                }
            });
            let already_opening = self
                .opening_for
                .with(|for_path| for_path.as_ref() == Some(&shown));
            if !already_opening {
                self.opening_for
                    .with(|for_path| *for_path = Some(shown.clone()));
                let open_path = shown.clone();
                let folder = data_dir()
                    .unwrap_or_else(std::env::temp_dir)
                    .join("thumbnails");
                let task = spawn(async move {
                    let opened = blocking(move || open_source(Some(open_path), folder)).await;
                    let Ok(Some(src)) = opened else {
                        self.opening_for.with(|for_path| *for_path = None);
                        return;
                    };
                    if untracked(|| self.tabs.shown_path()).as_ref() != Some(&shown) {
                        return;
                    }
                    self.source.with(|slot| *slot = Some(src));
                    self.opening_for.with(|for_path| *for_path = None);
                    let pages = self.pending_pages.with(std::mem::take);
                    for p in pages {
                        self.start(p);
                    }
                });
                self.opening_task.with(|slot| *slot = Some(task));
            }
            return;
        }
        let job = self.source.with(|source| {
            let source = source.as_mut()?;
            let name = thumbnails::file_name(
                source.key,
                page,
                source.document.revision(page),
                RENDER_WIDTH,
            );
            let path = source.folder.join(name);
            if path.is_file() {
                return Some(Err(path));
            }
            let mupdf = Arc::clone(&source.mupdf);
            let job = thumbnail::render(pool(), &source.document, mupdf, page, RENDER_WIDTH, path);
            Some(Ok(job))
        });
        let ready = self.ready;
        let show = move |path: &Path| {
            let path = SharedString::from(path.to_string_lossy().into_owned());
            ready.update(|ready| {
                ready.insert(page, path);
            });
        };
        match job {
            None => {}
            Some(Err(cached)) => show(&cached),
            Some(Ok(job)) => {
                let task = spawn(async move {
                    match job.await {
                        Ok(Ok(path)) => show(&path),
                        Ok(Err(err)) => {
                            log::warn!("thumbnail of page {page}: cannot save it: {err}")
                        }
                        Err(err) if !err.is_aborted() => {
                            log::warn!("thumbnail of page {page}: {err}");
                        }
                        Err(_) => {}
                    }
                });
                self.running.with(|running| {
                    running.insert(page, task);
                });
            }
        }
    }

    /// Page `page`'s file, once rendered.
    fn file(self, page: usize) -> Option<SharedString> {
        self.ready.with(|ready| ready.get(&page).cloned())
    }
}

/// Prepares `path`'s MuPDF handle and its thumbnail folder; it reads nothing until a thumbnail is rendered.
fn open_source(path: Option<PathBuf>, folder: PathBuf) -> Option<Source> {
    let path = path?;
    if ecclesia_core::markdown_pdf::is_markdown_path(&path) {
        return None;
    }
    let resolved = crate::expdf::resolve_open_path(&path);
    let opened = registry()
        .open(&resolved)
        .and_then(|document| Ok((document.mupdf()?, document)));
    let (mupdf, document) = match opened {
        Ok(opened) => opened,
        Err(err) => {
            log::warn!("thumbnails: cannot open {}: {err}", path.display());
            return None;
        }
    };
    Some(Source {
        key: document.id().key(),
        document,
        mupdf,
        folder,
    })
}

/// The sidebar's grid of pages: 1 to 4 pages per row depending on `drawer_width` and `thumb_scale`,
/// supporting `Ctrl+Scroll` and `Ctrl+=`/`Ctrl+-`/`Ctrl+0` resizing and a bold red active-page frame.
pub(crate) fn thumbnail_list(
    thumbs: Thumbnails,
    pages: PageState,
    drawer_width: Option<Signal<f32>>,
    thumb_scale: Option<Signal<f32>>,
    max_drawer_width: impl Fn() -> f32 + Copy + 'static,
    go: impl Fn(usize) + Copy + 'static,
) -> impl IntoElement {
    let scale_sig = thumb_scale.unwrap_or_else(|| signal(THUMB_SCALE_DEFAULT));
    let effective_width = move || {
        let max_w = max_drawer_width().max(180.0);
        drawer_width.map_or(260.0, |w| w.get().clamp(180.0, max_w))
    };
    let initial_cols =
        columns_for_width_and_scale(untracked(effective_width), scale_sig.get_untracked());
    let cols_sig = signal(initial_cols);
    effect(move || {
        let w = effective_width();
        let s = scale_sig.get();
        let next = columns_for_width_and_scale(w, s);
        if cols_sig.get_untracked() != next {
            cols_sig.set(next);
        }
    });

    let focused = signal(false);
    let holder = element_ref();
    holder.on_focus_in(move || focused.set(true));
    holder.on_focus_out(move || focused.set(false));
    cleanup(move || focused.set(false));
    effect(move || {
        if !focused.get() {
            return;
        }
        on_key("mod+=", move |_: &str| {
            step_thumbnail_scale(scale_sig, drawer_width, untracked(max_drawer_width), 1.0);
        });
        on_key("mod+plus", move |_: &str| {
            step_thumbnail_scale(scale_sig, drawer_width, untracked(max_drawer_width), 1.0);
        });
        on_key("mod+-", move |_: &str| {
            step_thumbnail_scale(scale_sig, drawer_width, untracked(max_drawer_width), -1.0);
        });
        on_key("mod+0", move |_: &str| {
            scale_sig.set(THUMB_SCALE_DEFAULT);
        });
    });

    view()
        .element_ref(&holder)
        .flex_1()
        .min_h(px(0.0))
        .on_wheel(move |event: &WheelEvent| {
            if !(event.modifiers.ctrl || event.modifiers.cmd) {
                return;
            }
            let dy = match event.delta {
                WheelDelta::Points(pt) => pt.y.0,
                WheelDelta::Lines(pt) => pt.y,
            };
            if dy < -0.01 {
                step_thumbnail_scale(scale_sig, drawer_width, untracked(max_drawer_width), 1.0);
            } else if dy > 0.01 {
                step_thumbnail_scale(scale_sig, drawer_width, untracked(max_drawer_width), -1.0);
            }
        })
        .child(dynamic(move || {
            let cols = cols_sig.get();
            untracked(move || {
                virtual_list(
                    move || pages.count().div_ceil(cols),
                    move |at: Position| {
                        grid_row(at, cols, effective_width, scale_sig, thumbs, pages, go)
                    },
                )
                .on_viewable_items_change(move |items: &ViewableItems| {
                    let count = pages.count();
                    if let Some(shown_pages) = page_range_for_rows(items.indices(), cols, count) {
                        thumbs.request(shown_pages, count);
                    }
                })
                .label(t!("thumbnails.title"))
                .py_2()
                .flex_1()
                .into_element()
            })
        }))
}

/// One virtual row containing `cols` page tiles (or trailing spacers on an incomplete last row).
fn grid_row(
    at: Position,
    cols: usize,
    effective_width: impl Fn() -> f32 + Copy + 'static,
    scale_sig: Signal<f32>,
    thumbs: Thumbnails,
    pages: PageState,
    go: impl Fn(usize) + Copy + 'static,
) -> impl IntoElement {
    let mut row = view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(6.0))
        .px(px(6.0));
    for col in 0..cols {
        let page_index = move || at.index().saturating_mul(cols).saturating_add(col);
        row = row.child(view().flex_1().min_w(px(0.0)).child(when(
            move || page_index() < pages.count(),
            move || {
                page_tile(
                    page_index,
                    cols,
                    effective_width,
                    scale_sig,
                    thumbs,
                    pages,
                    go,
                )
            },
        )));
    }
    row
}

/// One page tile: its frame (white until rendered), bold crimson active-page highlight box & badge, then its label.
fn page_tile(
    index: impl Fn() -> usize + Copy + 'static,
    cols: usize,
    effective_width: impl Fn() -> f32 + Copy + 'static,
    scale_sig: Signal<f32>,
    thumbs: Thumbnails,
    pages: PageState,
    go: impl Fn(usize) + Copy + 'static,
) -> impl IntoElement {
    let current = move || pages.current() == index();
    let box_dims = move || cell_box_scaled(effective_width(), cols, scale_sig.get());
    let size = move || {
        let (width, height) = pages.size(index());
        let (max_w, max_h) = box_dims();
        thumbnails::frame(width, height, max_w, max_h)
    };
    let label = move || {
        let page = pages.describe(index());
        let name = if current() {
            t!("thumbnails.page_current", page = page)
        } else {
            t!("thumbnails.page", page = page)
        };
        Some(SharedString::from(name))
    };
    let picture = view()
        .w(move || px(size().0))
        .h(move || px(size().1))
        // Paper: what the rendered page is drawn on, so nothing flashes when it arrives.
        .bg(white())
        .border_1()
        .border_color(move || {
            if current() {
                white().into()
            } else {
                theme().border
            }
        })
        .shadow_sm()
        .overflow_hidden()
        .child(when(
            move || thumbs.file(index()).is_some(),
            move || {
                image(move || thumbs.file(index()).unwrap_or_default())
                    .object_fit(ResizeMode::Contain)
                    .size_full()
            },
        ));
    // Bold crimson highlight box around the active page (3px solid crimson frame with subtle white inner cushion).
    let ring = view()
        .p(px(3.0))
        .rounded(px(5.0))
        .bg(move || {
            if current() {
                active_page_red()
            } else {
                transparent_black()
            }
        })
        .child(
            view()
                .p(px(1.0))
                .rounded(px(2.0))
                .bg(move || {
                    if current() {
                        white()
                    } else {
                        transparent_black()
                    }
                })
                .child(picture),
        );
    let frame_box = view()
        .w(move || px(box_dims().0 + 10.0))
        .h(move || px(box_dims().1 + 10.0))
        .items_center()
        .justify_center()
        .child(ring);
    let caption = view()
        .px(px(8.0))
        .py(px(1.5))
        .rounded(px(10.0))
        .bg(move || {
            if current() {
                active_page_red()
            } else {
                transparent_black()
            }
        })
        .child(
            text(move || pages.label(index()))
                .text_size(px(12.0))
                .tabular_nums()
                .truncate()
                .max_w(move || px(box_dims().0))
                .style_when(current, |s| s.font_weight(FontWeight::BOLD))
                .text_color(move || {
                    if current() {
                        white().into()
                    } else {
                        theme().muted_foreground
                    }
                }),
        );
    button()
        .accessibility_label(label)
        .on_press(move || go(index()))
        .cursor(Cursor::Pointer)
        .w_full()
        .py_2()
        .gap_1()
        .rounded(px(8.0))
        .items_center()
        .bg(move || {
            if current() {
                active_page_tint()
            } else {
                transparent_black()
            }
        })
        .hover(|s| s.bg(move || theme().sidebar_accent))
        .active(|s| s.opacity(0.8))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(frame_box)
        .child(caption)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_scale_from_one_to_four_with_drawer_width_and_zoom() {
        assert_eq!(columns_for_width(180.0), 1);
        assert_eq!(columns_for_width(260.0), 1);
        assert_eq!(columns_for_width(309.0), 1);
        assert_eq!(columns_for_width(310.0), 2);
        assert_eq!(columns_for_width(469.0), 2);
        assert_eq!(columns_for_width(470.0), 3);
        assert_eq!(columns_for_width(629.0), 3);
        assert_eq!(columns_for_width(630.0), 4);
        assert_eq!(columns_for_width(980.0), 4);
        // Zooming out packs more columns (up to 4) into a narrower drawer.
        assert_eq!(columns_for_width_and_scale(480.0, 0.70), 4);
        // Zooming in reduces column count so each thumbnail grows larger.
        assert_eq!(columns_for_width_and_scale(630.0, 1.50), 2);
        // 30% sidebar widths at 1280px (384), 1920px (576), and 2560px (768) support 2-4 columns across zoom scales.
        assert_eq!(columns_for_width_and_scale(384.0, 1.0), 2);
        assert_eq!(columns_for_width_and_scale(384.0, 0.70), 3);
        assert_eq!(columns_for_width_and_scale(576.0, 0.85), 4);
        assert_eq!(columns_for_width_and_scale(576.0, 1.0), 3);
        assert_eq!(columns_for_width_and_scale(576.0, 1.30), 2);
        assert_eq!(columns_for_width_and_scale(768.0, 1.0), 4);
        assert_eq!(columns_for_width_and_scale(768.0, 1.30), 3);
        assert_eq!(columns_for_width_and_scale(768.0, 1.90), 2);
    }

    #[test]
    fn cell_box_fits_columns_within_drawer_width() {
        for (width, cols) in [
            (260.0, 1),
            (310.0, 2),
            (384.0, 2),
            (470.0, 3),
            (576.0, 3),
            (630.0, 4),
            (768.0, 4),
        ] {
            let (bw, bh) = cell_box_scaled(width, cols, THUMB_SCALE_DEFAULT);
            assert!(
                (MIN_TILE_WIDTH..=MAX_TILE_WIDTH).contains(&bw),
                "bw={bw} for ({width}, {cols})"
            );
            assert!(
                bw * (cols as f32) < width,
                "row must fit inside drawer: {bw}*{cols} vs {width}"
            );
            assert!(bh > bw, "portrait aspect preserved: {bw}x{bh}");
        }
        let (bw_default, _) = cell_box_scaled(260.0, 1, THUMB_SCALE_DEFAULT);
        assert!(
            bw_default >= 210.0,
            "expected wide 1-col thumbnail, got {bw_default}"
        );
        // Zooming in on a wider drawer grows thumbnail width well beyond 240px.
        let (bw_zoomed, _) = cell_box_scaled(420.0, 1, 1.6);
        assert!(
            bw_zoomed > 340.0,
            "expected zoomed thumbnail > 340, got {bw_zoomed}"
        );
    }

    #[test]
    fn row_range_maps_to_exact_clamped_page_range() {
        assert_eq!(page_range_for_rows(0..=1, 4, 10), Some(0..=7));
        assert_eq!(page_range_for_rows(2..=3, 3, 10), Some(6..=9));
        assert_eq!(page_range_for_rows(0..=0, 2, 1), Some(0..=0));
        assert_eq!(page_range_for_rows(0..=0, 2, 0), None);
    }
}
