//! Margin notes and nearest-margin callout overlays (A.11): whenever a fixed-page document is open, the canvas
//! tells the app where each visible page is (`margin`: `{pages: [{page, m: [a, b, c, d, e, f], w, h}]}`, each map
//! from the page's points to the app's pixels from the canvas's top-left corner, plus page width and height in
//! points), ONLY when those maps actually change, so margin cards and nearest-margin callout icons stay aligned as
//! pages scroll and zoom. The model is `ecclesia-features`' `annotate::margin`.

use ecclesia_features::annotate::margin::ToScreen;
use ecclesia_mupdf::PagePoint;

use super::PageCanvas;
use crate::page::host::Host;
use crate::page::placement::Placement;

/// Last-reported visible page transforms and page sizes, plus whether the app's side margin column is shown.
#[derive(Debug, Default)]
pub(super) struct Margin {
    /// Whether the app's side margin column is shown (the `margin` prop).
    shown: bool,
    /// Last reported `(page, to_screen, page_width_pt, page_height_pt)` list (`None`: nothing reported yet).
    reported: Option<Vec<(usize, ToScreen, f32, f32)>>,
}

impl<H: Host> PageCanvas<H> {
    /// Whether the app shows its margin column (the `margin` prop). Turning it on forces a fresh report on the next
    /// frame so the column immediately receives current visible page geometry.
    pub(crate) fn set_margin(&mut self, on: bool) {
        if on != self.margin.shown {
            self.margin.shown = on;
            if on {
                self.margin.reported = None;
            }
            self.invalidate();
        }
    }

    /// Synchronously emits updated margin geometry right after a viewport scroll, zoom, jump, or
    /// resize so NSH overlays (margin comment icons and cards) receive the new page transforms
    /// BEFORE NSH lays out and paints the same frame. Skipped during initial Page-0 load and
    /// active ink strokes; strictly deduplicated so the subsequent `paint()` emits zero duplicates.
    pub(super) fn sync_margin(&mut self) {
        if self.opened_at.is_none() && !self.is_active_inking() {
            self.report_margin();
        }
    }

    /// Reports where the shown fixed pages are whenever the visible page transforms or sizes changed,
    /// even when the side margin column (`self.margin.shown`) is hidden, so nearest-margin callout icons
    /// always have up-to-date page geometry. Strictly deduplicated to emit zero redundant events.
    pub(super) fn report_margin(&mut self) {
        let shown = self.shown_maps();
        if shown.is_empty() && self.margin.reported.as_ref().is_none_or(Vec::is_empty) {
            return;
        }
        if self.margin.reported.as_ref() == Some(&shown) {
            return;
        }
        let pages: Vec<_> = shown
            .iter()
            .map(|(page, map, w, h)| {
                serde_json::json!({
                    "page": page,
                    "m": map.to_json(),
                    "w": w,
                    "h": h,
                })
            })
            .collect();
        self.emit("margin", serde_json::json!({ "pages": pages }));
        self.margin.reported = Some(shown);
    }

    /// Clears cached margin geometry and emits an empty `margin` event if pages were previously reported.
    pub(super) fn clear_margin(&mut self) {
        let had_pages = self
            .margin
            .reported
            .take()
            .is_some_and(|reported| !reported.is_empty());
        if had_pages {
            self.emit("margin", serde_json::json!({ "pages": [] }));
        }
    }

    /// Each fixed page on screen, how its points map to the app's pixels, and its width/height in page points.
    /// A reflowed book (R.28) has no fixed-page margin geometry.
    fn shown_maps(&self) -> Vec<(usize, ToScreen, f32, f32)> {
        if self.reflow.is_some() {
            return Vec::new();
        }
        // Device pixels to the app's: the platform's pixels a point at 100 %, over the screen's.
        let to_app = self.host.ui_pixels_per_point() / self.viewport.pixels_per_point();
        let visible = self.viewport.visible();
        self.layout
            .pages_in(&visible)
            .filter_map(|(page, _)| {
                let bounds = self.bounds.get(page)?;
                let placement =
                    Placement::of_page(&self.layout, &self.bounds, self.view.rotation, page)?;
                let screen = |x: f32, y: f32| {
                    let (lx, ly) = placement.to_layout(PagePoint { x, y });
                    let (sx, sy) = self.viewport.to_screen_point(lx, ly);
                    (sx * to_app, sy * to_app)
                };
                Some((
                    page,
                    ToScreen::through(screen(0.0, 0.0), screen(1.0, 0.0), screen(0.0, 1.0)),
                    bounds.width(),
                    bounds.height(),
                ))
            })
            .collect()
    }
}
