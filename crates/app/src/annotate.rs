//! Annotating from the pages (plan A): the canvas's `markup` event (A.1) made into one undoable edit of the shown
//! document, and its `textEdit` event (A.2) into a proposed replacement or insertion, once the reader types the text
//! in a small dialog. Every tool's colour and opacity (A.3) are the settings' and the colour dialog's: `colors`. A
//! click on a markup (`pagePress`), or a markup made with the note tool, opens its note in the inspector (A.4):
//! `note`. The sticky-note, text-box and typewriter commands wait for a click on the page and put a sticky note (A.5)
//! or a text box (A.6) there, its note or text open in the inspector; the line, arrow, rectangle and ellipse commands
//! turn on the canvas's drawing tool (its `drawing` prop), and the shape it draws (`pageDraw`) becomes one (A.8, A.9).
//! The models are `ecclesia-features`'
//! `annotate::markup`, `annotate::replace`, `annotate::colors`, `annotate::notes`, `annotate::sticky` and
//! `annotate::freetext` and `annotate::shapes`.

pub(crate) mod callout;
pub(crate) mod colors;
mod exchange;
pub(crate) mod favorites;
mod flatten;
pub(crate) mod guides;
pub(crate) mod ink_tools;
mod inspector;
pub(crate) mod laser;
mod lasso;
mod layers;
mod list;
pub(crate) mod margin;
mod note;
pub(crate) mod pen_icons;
pub(crate) mod phase5;
mod select;
pub(crate) mod selection_popup;
mod stamps;
pub(crate) mod tag_index;
mod thread;
mod transfer;

pub(crate) use ecclesia_features::annotate::freetext::Kind;
pub(crate) use list::annotation_list;
pub(crate) use note::note_panel;

use ecclesia_core::annot::{
    Annotation, BlockHighlightShape, Markup, Style, TextStyle, page_annotations,
};
use ecclesia_core::edit::{Change, Operation};
use ecclesia_features::annotate::colors::{Tool as ColorTool, ToolStyle};
use ecclesia_features::annotate::edit;
use ecclesia_features::annotate::erase::Erased;
use ecclesia_features::annotate::freetext;
use ecclesia_features::annotate::ink::Inked;
use ecclesia_features::annotate::inspector as rules;
use ecclesia_features::annotate::margin::ToScreen;
use ecclesia_features::annotate::markup::{self, Marking};
use ecclesia_features::annotate::notes::{self, Target};
use ecclesia_features::annotate::polygons;
use ecclesia_features::annotate::replace::{self, Mode, Proposal};
use ecclesia_features::annotate::shapes::{self, Drawn};
use ecclesia_features::annotate::sticky::{self, Icon};
use ecclesia_features::annotate::tape;
use ecclesia_features::ink::eyedropper::{SampleArea, SampledColor};
use ecclesia_ink::erase::Eraser;
use ecclesia_mupdf::PagePoint;

use nsh_base::{input, theme};
use nsh_core::JsonValue;
use nsh_core::prelude::*;

use crate::bookmarks::{caption, field};
use crate::commands::CommandId;
use crate::editing::Editing;
use crate::list_dialog::{card, list_dialog};
use crate::settings::Live;
use crate::tabs::{Tone, action_button};

/// The settings' keys: a regular polygon's sides and a star's points (A.10).
pub(crate) const POLYGON_SIDES: &str = "polygon_sides";
pub(crate) const STAR_POINTS: &str = "star_points";

/// The count the setting `key` holds, within [`polygons::SIDES`]; [`polygons::DEFAULT_SIDES`] when unset.
fn sides(live: Live, key: &str) -> u8 {
    let (low, high) = (*polygons::SIDES.start(), *polygons::SIDES.end());
    live.read(|s| s.number(key))
        .filter(|n| n.is_finite())
        .map_or(polygons::DEFAULT_SIDES, |n| {
            n.round().clamp(f64::from(low), f64::from(high)) as u8
        })
}

/// What the next click on the pages puts there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placing {
    /// A sticky note (A.5).
    Sticky,
    /// A text box, typewriter text or a callout (A.6, A.7).
    Text(Kind),
    /// A line, an arrow (A.8), a rectangle or an ellipse (A.9), a regular polygon or a star dragged out on the page,
    /// or a polygon, a polyline or a cloud clicked corner by corner (A.10).
    Shape(shapes::Kind),
    /// The stamp chosen in the inspector (A.20).
    Stamp,
    /// A strip of tape dragged out over what it hides (H.4).
    Tape,
}

/// Whether `a` and `b` represent the same placing tool identity (ignoring side/point counts on
/// `shapes::Kind::Regular` and `shapes::Kind::Star` so a second click toggles them off even if settings changed).
fn same_placing_tool(a: Placing, b: Placing) -> bool {
    match (a, b) {
        (Placing::Sticky, Placing::Sticky)
        | (Placing::Stamp, Placing::Stamp)
        | (Placing::Tape, Placing::Tape) => true,
        (Placing::Text(k1), Placing::Text(k2)) => k1 == k2,
        (Placing::Shape(s1), Placing::Shape(s2)) => {
            std::mem::discriminant(&s1) == std::mem::discriminant(&s2)
        }
        _ => false,
    }
}

/// One pinned comment popup entry scoped to a document path and screen `(left, top)` position.
#[derive(Debug, Clone, PartialEq)]
struct PinnedComment {
    doc_path: std::path::PathBuf,
    target: Target,
    screen_pos: (f32, f32),
}

/// Pinned comment popups that stay visible on screen across scrolling, clicks, and other popups
/// until unpinned.
type PinnedCommentsList = Vec<PinnedComment>;

/// Which color channel of a clicked highlight, block highlight, or lasso selection the custom color dialog edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetColorSlot {
    /// Text markup color (highlight, underline, squiggly, or strikeout).
    Highlight,
    /// Block highlight background fill color.
    BlockFill,
    /// Block highlight border/edge color.
    BlockEdge,
    /// All currently selected / lassoed annotations.
    Selection,
}

/// A pane's annotating: its document's edits, the replacement or insertion waiting for its text, the tool whose
/// colour is being chosen, and the note open in the inspector.
#[derive(Clone, Copy)]
pub(crate) struct AnnotateState {
    editing: Editing,
    live: Live,
    /// The proposal the dialog asks the text of (A.2).
    asking: Signal<Option<replace::Request>>,
    /// The tool the colour dialog opened on (A.3).
    picking: Signal<Option<ColorTool>>,
    /// Optional clicked highlight target (or selection) and color channel being edited by the custom colour dialog.
    picking_target: Signal<Option<(Option<Target>, TargetColorSlot)>>,
    /// The note open in the inspector (A.4).
    noting: Signal<Option<note::Noting>>,
    /// Its text as typed, saved when the reader is done.
    draft: Signal<String>,
    /// Counts the notes opened, so the window shows the inspector for each one.
    reveals: Signal<u64>,
    /// What the next click on the page places (A.5, A.6), if anything.
    placing: Signal<Option<Placing>>,
    /// The pages in view, whose notes the margin column shows (A.11), and how each one's points map to the screen
    /// together with `(page_w, page_h)` in page points.
    shown_pages: Signal<Vec<usize>>,
    page_maps: Signal<Vec<(usize, ToScreen, f32, f32)>>,
    /// Most recently reported canvas viewport size in logical DIPs, used when opening callout cards from margin icons.
    last_viewport: Signal<(f32, f32)>,
    /// Optional callout icon queued when a reader picks one of the 9 callout types from the selection popup.
    pending_callout_icon: Signal<Option<callout::CommentKind>>,
    /// One-shot target whose inline Callout Card should stay open across the next `selectionPopup` round-trip.
    pending_open_callout: Signal<Option<Target>>,
    /// The annotations selected on the pages (A.13), all on one page.
    selected: Signal<Vec<Target>>,
    /// The annotation list (A.14).
    listing: list::Listing,
    /// The stamp the Stamp command places, and the reader's library of stamps (A.20).
    stamp: Signal<stamps::Choice>,
    stamps: Signal<Vec<ecclesia_features::annotate::stamps::Item>>,
    /// The saved pen open in the edit dialog (H.7), by its place on the bar.
    editing_pen: Signal<Option<usize>>,
    /// Whether the pen in hand is armed for writing (can be toggled off on a second click).
    pen_armed: Signal<bool>,
    /// Whether the Write-mode optical laser pointer is active.
    write_laser: Signal<bool>,
    /// Whether the inline Atelier pen customization popover is currently open.
    pen_popover_open: Signal<bool>,
    /// The eraser the pen uses instead of drawing (H.5); `None`: no eraser is active.
    eraser: Signal<Option<Eraser>>,
    /// The lasso is on (H.6): a drag on the pages draws a loop.
    lasso: Signal<bool>,
    /// Rectangular block selection mode is on: plain left-drag selects rectangular regions.
    block_select: Signal<bool>,
    /// The drawing guide on the page (H.11).
    guide: Signal<Option<guides::GuideKind>>,
    /// What the last stroke along the guide measured, in the reader's words.
    reading: Signal<Option<String>>,
    /// The zoom writing pad is on (H.12).
    zoom_pad: Signal<bool>,
    /// Active drawing layer for new ink and annotations (H.14).
    active_layer: Signal<String>,
    /// Last focused page index for page-level ink tools.
    current_page: Signal<usize>,
    /// Bulk ink restyle dialog open state (H.15).
    restyle_open: Signal<bool>,
    /// Fill & gradient dialog open state (H.16).
    fill_open: Signal<bool>,
    /// Eyedropper tool active state, sampling aperture, and latest sample + loupe (H.17).
    eyedropper_active: Signal<bool>,
    eyedropper_area: Signal<SampleArea>,
    eyedropper_sample: Signal<Option<(SampledColor, Vec<Option<SampledColor>>)>>,
    /// Saved color palettes dialog open state (H.18).
    palettes_open: Signal<bool>,
    /// Ink stroke replay dialog open state (H.22).
    replay_open: Signal<bool>,
    /// Annotation report export dialog open state (A.26).
    report_open: Signal<bool>,
    /// Annotation history timeline dialog open state (A.27).
    history_open: Signal<bool>,
    /// Pattern brush picker dialog open state (H.20).
    pattern_open: Signal<bool>,
    /// Symmetry axis dialog open state (H.21).
    symmetry_open: Signal<bool>,
    /// Searchable handwriting dialog open state (H.23).
    hw_search_open: Signal<bool>,
    /// Convert handwriting to text dialog open state (H.24).
    hw_convert_open: Signal<bool>,
    /// OCR to searchable PDF dialog open state (O.4).
    ocr_open: Signal<bool>,
    /// Floating text-selection pill anchor geometry reported by the canvas.
    selection_popup: Signal<Option<selection_popup::SelectionPopupAnchor>>,
    /// Active markup tool used when clicking one of the circular color swatches in the selection popup.
    active_markup_tool: Signal<selection_popup::ActiveMarkupTool>,
    /// Whether the inline quick-comment card below the clicked-highlight popup is open.
    popup_comment_open: Signal<bool>,
    /// Whether the inline quick-comment card below the clicked-highlight popup is in edit mode.
    popup_comment_editing: Signal<bool>,
    /// Pinned comment popups that stay visible on screen across scrolling, clicks, and other popups
    /// until unpinned.
    pinned_comments: Signal<PinnedCommentsList>,
    /// User-dragged page-space top-left positions `(doc_path, target, page_point)` for comment popups.
    comment_popup_positions: Signal<Vec<(std::path::PathBuf, Target, PagePoint)>>,
}

impl AnnotateState {
    pub(crate) fn new(editing: Editing, live: Live) -> Self {
        let state = Self {
            editing,
            live,
            asking: signal(None),
            picking: signal(None),
            picking_target: signal(None),
            noting: signal(None),
            draft: signal(String::new()),
            reveals: signal(0),
            placing: signal(None),
            shown_pages: signal(Vec::new()),
            page_maps: signal(Vec::new()),
            last_viewport: signal((1200.0, 800.0)),
            pending_callout_icon: signal(None),
            pending_open_callout: signal(None),
            selected: signal(Vec::new()),
            listing: list::Listing::new(),
            stamp: signal(stamps::Choice::default()),
            stamps: signal(Vec::new()),
            editing_pen: signal(None),
            pen_armed: signal(true),
            write_laser: signal(false),
            pen_popover_open: signal(false),
            eraser: signal(None),
            lasso: signal(false),
            block_select: signal(false),
            guide: signal(None),
            reading: signal(None),
            zoom_pad: signal(false),
            active_layer: signal(String::from("Ink")),
            current_page: signal(0),
            restyle_open: signal(false),
            fill_open: signal(false),
            eyedropper_active: signal(false),
            eyedropper_area: signal(SampleArea::SinglePixel),
            eyedropper_sample: signal(None),
            palettes_open: signal(false),
            replay_open: signal(false),
            report_open: signal(false),
            history_open: signal(false),
            pattern_open: signal(false),
            symmetry_open: signal(false),
            hw_search_open: signal(false),
            hw_convert_open: signal(false),
            ocr_open: signal(false),
            selection_popup: signal(None),
            active_markup_tool: signal(selection_popup::ActiveMarkupTool::default()),
            popup_comment_open: signal(false),
            popup_comment_editing: signal(false),
            pinned_comments: signal(Vec::new()),
            comment_popup_positions: signal(Vec::new()),
        };
        let prev_doc = stored(untracked(|| editing.shown_path()));
        effect(move || {
            let current = editing.shown_path();
            if prev_doc.with(|prev| *prev != current) {
                prev_doc.replace(current);
                untracked(|| state.on_document_changed());
            }
        });
        state
    }

    /// Flushes any open note/text-box draft back to its owning document and clears document-scoped
    /// annotation UI state when the pane switches tabs or closes the active document.
    fn on_document_changed(self) {
        if untracked(|| self.noting.with(Option::is_some)) {
            self.save_note();
            self.editing.save_now();
        }
        batch(move || {
            self.noting.set(None);
            self.draft.set(String::new());
            self.selected.set(Vec::new());
            self.placing.set(None);
            self.asking.set(None);
            if untracked(|| self.picking_target.with(Option::is_some)) {
                self.picking_target.set(None);
                self.picking.set(None);
            }
            self.pending_callout_icon.set(None);
            self.dismiss_selection_popup();
            self.shown_pages.set(Vec::new());
            self.page_maps.set(Vec::new());
            self.current_page.set(0);
        });
    }

    /// Current floating text-selection popup anchor (tracked).
    pub(crate) fn selection_popup_anchor(self) -> Option<selection_popup::SelectionPopupAnchor> {
        self.selection_popup.get()
    }

    /// Hides the floating text-selection popup and closes any open inline comment card immediately.
    pub(crate) fn dismiss_selection_popup(self) {
        self.pending_open_callout.set(None);
        self.popup_comment_open.set(false);
        self.popup_comment_editing.set(false);
        self.selection_popup.set(None);
    }

    /// Current document path key for scoping pinned and dragged comment popups.
    fn current_doc_path(self) -> Option<std::path::PathBuf> {
        self.editing.document().map(|doc| doc.path().to_path_buf())
    }

    /// Most recently observed canvas viewport `(width, height)` in logical pixels (tracked).
    pub(crate) fn viewport_size(self) -> (f32, f32) {
        self.last_viewport.get()
    }

    /// Whether `target` is pinned to stay visible on screen for the current document (tracked).
    pub(crate) fn is_comment_pinned(self, target: &Target) -> bool {
        let Some(doc_path) = self.current_doc_path() else {
            return false;
        };
        self.pinned_comments.with(|list| {
            list.iter()
                .any(|entry| entry.doc_path == doc_path && &entry.target == target)
        })
    }

    /// Pins or unpins `target` on screen for the current document at `screen_pos`. Returns the new pinned state.
    pub(crate) fn toggle_pin_comment(self, target: &Target, screen_pos: (f32, f32)) -> bool {
        let Some(doc_path) = self.current_doc_path() else {
            return false;
        };
        let mut now_pinned = false;
        self.pinned_comments.update(|list| {
            if let Some(idx) = list
                .iter()
                .position(|entry| entry.doc_path == doc_path && &entry.target == target)
            {
                list.remove(idx);
                now_pinned = false;
            } else {
                list.push(PinnedComment {
                    doc_path: doc_path.clone(),
                    target: target.clone(),
                    screen_pos,
                });
                now_pinned = true;
            }
        });
        now_pinned
    }

    /// Updates the saved screen `(left, top)` position of an already-pinned comment popup.
    pub(crate) fn set_pinned_comment_screen_pos(self, target: &Target, screen_pos: (f32, f32)) {
        let Some(doc_path) = self.current_doc_path() else {
            return;
        };
        self.pinned_comments.update(|list| {
            if let Some(entry) = list
                .iter_mut()
                .find(|entry| entry.doc_path == doc_path && &entry.target == target)
            {
                entry.screen_pos = screen_pos;
            }
        });
    }

    /// Returns all pinned comment targets and their screen `(left, top)` positions for the active document (tracked).
    pub(crate) fn pinned_comments_for_current_doc(self) -> Vec<(Target, (f32, f32))> {
        let Some(doc_path) = self.current_doc_path() else {
            return Vec::new();
        };
        self.pinned_comments.with(|list| {
            list.iter()
                .filter(|entry| entry.doc_path == doc_path)
                .map(|entry| (entry.target.clone(), entry.screen_pos))
                .collect()
        })
    }

    /// Returns the user-dragged page-space top-left position for `target`'s comment popup (tracked).
    pub(crate) fn comment_popup_pos(self, target: &Target) -> Option<PagePoint> {
        let doc_path = self.current_doc_path()?;
        self.comment_popup_positions.with(|list| {
            list.iter()
                .find(|(path, item, _)| *path == doc_path && item == target)
                .map(|(_, _, pt)| *pt)
        })
    }

    /// Saves or clears a user-dragged page-space top-left position for `target`'s comment popup.
    pub(crate) fn set_comment_popup_pos(self, target: &Target, pos: Option<PagePoint>) {
        let Some(doc_path) = self.current_doc_path() else {
            return;
        };
        self.comment_popup_positions.update(|list| {
            list.retain(|(path, item, _)| !(*path == doc_path && item == target));
            if let Some(pt) = pos {
                list.push((doc_path.clone(), target.clone(), pt));
            }
        });
    }

    /// Maps `target`'s saved dragged position (if any) into clamped logical viewport `(left, top)`.
    pub(crate) fn dragged_screen_pos_for_comment(
        self,
        target: &Target,
        width: f32,
        est_height: f32,
        view_w: f32,
        view_h: f32,
    ) -> Option<(f32, f32)> {
        let pt = self.comment_popup_pos(target)?;
        let (_, to_screen, _, _) = self
            .page_maps
            .with(|maps| maps.iter().find(|(p, ..)| *p == target.page).copied())?;
        let (sx, sy) = to_screen.apply(pt);
        let margin = 8.0_f32;
        let max_left = (view_w - width - margin).max(margin);
        let max_top = (view_h - est_height - margin).max(margin);
        Some((sx.clamp(margin, max_left), sy.clamp(margin, max_top)))
    }

    /// Converts a logical viewport top-left `(screen_x, screen_y)` back into PDF page points on `page`.
    pub(crate) fn invert_comment_popup_pos(
        self,
        page: usize,
        screen_x: f32,
        screen_y: f32,
    ) -> Option<PagePoint> {
        let (_, to_screen, _, _) = self
            .page_maps
            .with_untracked(|maps| maps.iter().find(|(p, ..)| *p == page).copied())?;
        callout::invert_to_screen(to_screen, screen_x, screen_y)
    }

    /// Removes any pinned state and dragged position recorded for `target` on the current document.
    pub(crate) fn prune_comment_popup_state(self, target: &Target) {
        let Some(doc_path) = self.current_doc_path() else {
            return;
        };
        self.pinned_comments.update(|list| {
            list.retain(|entry| !(entry.doc_path == doc_path && &entry.target == target));
        });
        self.comment_popup_positions
            .update(|list| list.retain(|(path, item, _)| !(*path == doc_path && item == target)));
    }

    /// Whether the current document is editable (tracked via edit revision).
    pub(crate) fn can_edit_document(self) -> bool {
        self.editing.can_edit()
    }

    /// Snapshot of currently visible page indices (tracked; only changes when pages enter/leave view).
    pub(crate) fn shown_pages_snapshot(self) -> Vec<usize> {
        self.shown_pages.get()
    }

    /// Snapshot of currently visible page transforms `(page, to_screen, page_w, page_h)` (tracked).
    pub(crate) fn page_maps_snapshot(self) -> Vec<(usize, ToScreen, f32, f32)> {
        self.page_maps.get()
    }

    /// Queues a callout comment kind for the next `markup` event triggered from the callout picker.
    pub(crate) fn set_pending_callout_icon(self, kind: Option<callout::CommentKind>) {
        self.pending_callout_icon.set(kind);
    }

    /// Computes a [`selection_popup::SelectionPopupAnchor`] for `annotation` using the latest visible
    /// page transform in `page_maps`, or `None` if its page is not currently mapped.
    fn anchor_for_annotation(
        self,
        annotation: &Annotation,
        view_w: f32,
        view_h: f32,
    ) -> Option<selection_popup::SelectionPopupAnchor> {
        let bounds = edit::bounds(annotation)?;
        let to_screen = untracked(|| {
            self.page_maps.with(|maps| {
                maps.iter()
                    .find(|(page, ..)| *page == annotation.page)
                    .map(|(_, map, ..)| *map)
            })
        })?;
        let corners = edit::corners(bounds).map(|pt| to_screen.apply(pt));
        let min_x = corners.iter().map(|p| p.0).reduce(f32::min)?;
        let max_x = corners.iter().map(|p| p.0).reduce(f32::max)?;
        let min_y = corners.iter().map(|p| p.1).reduce(f32::min)?;
        let max_y = corners.iter().map(|p| p.1).reduce(f32::max)?;
        Some(selection_popup::SelectionPopupAnchor {
            x: (min_x + max_x) * 0.5,
            top_y: min_y,
            bottom_y: max_y,
            view_w: view_w.max(360.0),
            view_h: view_h.max(240.0),
            editable: self.editing.can_edit(),
            block: annotation.block_highlight.is_some(),
            annotation: Some(Target {
                page: annotation.page,
                id: annotation.id.clone(),
            }),
            annotation_count: 1,
            selected_text: None,
        })
    }

    fn open_callout_card_inner(
        self,
        target: &Target,
        force_edit: bool,
        override_anchor: Option<selection_popup::SelectionPopupAnchor>,
    ) {
        let Some(annotation) = self.annotation(target) else {
            return;
        };
        let edit_mode = force_edit || annotation.contents.trim().is_empty();
        let (view_w, view_h) = untracked(|| self.last_viewport.get());
        let anchor = override_anchor
            .map(|mut custom| {
                custom.annotation = Some(target.clone());
                custom.annotation_count = 1;
                custom.editable = self.editing.can_edit();
                custom.block = annotation.block_highlight.is_some();
                custom
            })
            .or_else(|| self.anchor_for_annotation(&annotation, view_w, view_h))
            .or_else(|| {
                untracked(|| self.selection_popup.get()).map(|mut prev| {
                    prev.annotation = Some(target.clone());
                    prev.annotation_count = 1;
                    prev.editable = self.editing.can_edit();
                    prev.block = annotation.block_highlight.is_some();
                    prev
                })
            });
        let selection_changed = untracked(|| {
            self.selected
                .with(|sel| sel.as_slice() != std::slice::from_ref(target))
        });
        if selection_changed {
            self.selected.set(vec![target.clone()]);
            self.pending_open_callout.set(Some(target.clone()));
        } else {
            self.pending_open_callout.set(None);
        }
        if let Some(anchor) = anchor {
            self.selection_popup.set(Some(anchor));
        }
        // Disarm any active placement tool so saving or dismissing the card never places a stray
        // note/textbox or opens the right Inspector sidebar unexpectedly.
        self.placing.set(None);
        self.popup_comment_editing.set(edit_mode);
        self.popup_comment_open.set(true);
    }

    /// Selects `target` and opens its styled inline Callout Card directly over the page canvas
    /// (clean reading mode when non-empty, or edit mode when empty).
    pub(crate) fn open_callout_card(self, target: &Target) {
        self.open_callout_card_inner(target, false, None);
    }

    /// Selects `target` and opens its styled inline Callout Card directly in edit mode (used when
    /// double-clicking a margin comment icon or choosing Edit from its context menu).
    pub(crate) fn open_callout_card_editing(self, target: &Target) {
        self.open_callout_card_inner(target, true, None);
    }

    /// Whether the inline quick-comment card below the clicked-highlight popup is open (tracked).
    pub(crate) fn popup_comment_open(self) -> bool {
        self.popup_comment_open.get()
    }

    /// Opens or closes the inline quick-comment card below the clicked-highlight popup.
    pub(crate) fn set_popup_comment_open(self, open: bool) {
        if open {
            self.placing.set(None);
        } else {
            self.popup_comment_editing.set(false);
        }
        self.popup_comment_open.set(open);
    }

    /// Whether the inline quick-comment card below the clicked-highlight popup is in edit mode (tracked).
    pub(crate) fn popup_comment_editing(self) -> bool {
        self.popup_comment_editing.get()
    }

    /// Whether an inline note editor is open in the page margin column (tracked).
    pub(crate) fn is_margin_noting(self) -> bool {
        self.margin_shown() && self.noting.with(Option::is_some)
    }

    /// Switches the inline quick-comment card between clean reading mode (`false`) and edit mode (`true`).
    pub(crate) fn set_popup_comment_editing(self, editing: bool) {
        self.popup_comment_editing.set(editing);
    }

    /// Configured margin comment icon size in logical DIPs (tracked).
    pub(crate) fn margin_icon_size(self) -> f32 {
        callout::margin_icon_size(self.live)
    }

    /// Configured maximum zoom multiplier for comment icons and comment popups (tracked, default `2.0x`).
    pub(crate) fn comment_max_zoom_scale(self) -> f32 {
        callout::comment_max_zoom_scale(self.live)
    }

    /// Returns the live `ToScreen` scale (logical UI pixels per PDF point) for `page` when visible,
    /// falling back to the first visible page's scale when `page` is scrolled out of view (tracked).
    pub(crate) fn page_scale_for(self, page: usize) -> Option<f32> {
        self.page_maps.with(|maps| {
            maps.iter()
                .find(|(p, ..)| *p == page)
                .or_else(|| maps.first())
                .map(|&(_, to_screen, ..)| {
                    let [a, b, ..] = to_screen.m;
                    a.hypot(b)
                })
        })
    }

    /// Computes live zoom-scaled inline comment popup geometry for `page` inside a `view_w` viewport (tracked).
    pub(crate) fn comment_popup_metrics(
        self,
        page: usize,
        view_w: f32,
    ) -> callout::CommentPopupMetrics {
        callout::compute_comment_popup_metrics(
            callout::comment_popup_font_pt(self.live),
            callout::comment_popup_width(self.live),
            callout::comment_popup_scale_with_zoom(self.live),
            callout::comment_max_zoom_scale(self.live),
            self.page_scale_for(page),
            view_w,
        )
    }

    /// Recomputes a live screen anchor for `annotation` from current `page_maps` so open comment
    /// popups follow the highlight/icon cleanly as the user zooms or scrolls (tracked).
    pub(crate) fn live_anchor_for_annotation(
        self,
        annotation: &Annotation,
        fallback: &selection_popup::SelectionPopupAnchor,
    ) -> selection_popup::SelectionPopupAnchor {
        let Some((_, to_screen, _, _)) = self
            .page_maps
            .with(|maps| maps.iter().find(|(p, ..)| *p == annotation.page).copied())
        else {
            return fallback.clone();
        };
        let Some(bounds) = edit::bounds(annotation) else {
            return fallback.clone();
        };
        let (x, top_y, bottom_y) = if let Some(custom) = annotation.icon_pos {
            let (sx, sy) = to_screen.apply(custom);
            (sx, sy - 16.0, sy + 16.0)
        } else {
            let corners = [
                to_screen.apply(PagePoint {
                    x: bounds.x0,
                    y: bounds.y0,
                }),
                to_screen.apply(PagePoint {
                    x: bounds.x1,
                    y: bounds.y0,
                }),
                to_screen.apply(PagePoint {
                    x: bounds.x0,
                    y: bounds.y1,
                }),
                to_screen.apply(PagePoint {
                    x: bounds.x1,
                    y: bounds.y1,
                }),
            ];
            let left = corners.iter().map(|p| p.0).reduce(f32::min).unwrap_or(0.0);
            let right = corners.iter().map(|p| p.0).reduce(f32::max).unwrap_or(0.0);
            let top = corners.iter().map(|p| p.1).reduce(f32::min).unwrap_or(0.0);
            let bottom = corners.iter().map(|p| p.1).reduce(f32::max).unwrap_or(0.0);
            ((left + right) * 0.5, top, bottom)
        };
        selection_popup::SelectionPopupAnchor {
            x,
            top_y,
            bottom_y,
            ..fallback.clone()
        }
    }

    /// Configured comment icon pack (tracked; defaults to [`callout::CommentIconPack::ClassicGloss`]).
    pub(crate) fn comment_icon_pack(self) -> callout::CommentIconPack {
        callout::comment_icon_pack(self.live)
    }

    /// Whether long callout body text wraps flush-left underneath the top-left icon (tracked).
    pub(crate) fn dropcap_wrap_enabled(self) -> bool {
        callout::dropcap_wrap_enabled(self.live)
    }

    /// Whether comments show raw Markdown syntax instead of formatted bold/italic runs (tracked).
    pub(crate) fn callout_show_raw_syntax(self) -> bool {
        callout::show_raw_syntax(self.live)
    }

    /// Active markup mode used when clicking a swatch dot on the floating selection popup (tracked).
    pub(crate) fn active_markup_tool(self) -> selection_popup::ActiveMarkupTool {
        self.active_markup_tool.get()
    }

    /// Updates the active markup mode highlighted on the floating selection popup.
    pub(crate) fn set_active_markup_tool(self, tool: selection_popup::ActiveMarkupTool) {
        self.active_markup_tool.set(tool);
    }

    /// Live settings handle owned by this pane's annotation controller.
    pub(crate) fn live_settings(self) -> Live {
        self.live
    }

    /// Disarms all mutually exclusive pointer tools on this pane without affecting orthogonal overlays
    /// (`zoom_pad`, `guide`, or `margin_notes`).
    pub(crate) fn clear_pointer_tools(self) {
        self.eraser.set(None);
        self.lasso.set(false);
        self.placing.set(None);
        self.eyedropper_active.set(false);
        self.block_select.set(false);
        self.pen_armed.set(false);
        self.write_laser.set(false);
    }

    /// Arms the pen currently in hand, clearing any conflicting pointer tools.
    pub(crate) fn arm_pen(self) {
        self.clear_pointer_tools();
        self.write_laser.set(false);
        self.pen_armed.set(true);
    }

    /// Whether a pen is currently armed and no conflicting pointer tool is active.
    pub(crate) fn is_pen_armed(self) -> bool {
        self.pen_armed.get()
            && !self.write_laser.get()
            && self.eraser.get().is_none()
            && !self.lasso.get()
            && self.placing.get().is_none()
            && !self.eyedropper_active.get()
            && !self.block_select.get()
    }

    /// Whether the Write-mode optical laser pointer is currently active (tracked).
    #[must_use]
    pub(crate) fn is_write_laser(self) -> bool {
        self.write_laser.get()
    }

    /// Activates the Write-mode optical laser pointer without toggling it off if already active.
    pub(crate) fn activate_write_laser(self) {
        if !untracked(|| self.write_laser.get()) {
            self.clear_pointer_tools();
            self.write_laser.set(true);
        }
    }

    /// Disarms the Write-mode optical laser pointer if currently active.
    pub(crate) fn deactivate_write_laser(self) {
        if untracked(|| self.write_laser.get()) {
            self.write_laser.set(false);
        }
    }

    /// Updates whether the inline Atelier pen customization popover is open.
    pub(crate) fn set_pen_popover_open(self, open: bool) {
        let _ = self.pen_popover_open.try_set(open);
    }

    /// Whether the inline Atelier pen customization popover is currently open (tracked).
    #[must_use]
    pub(crate) fn is_pen_popover_open(self) -> bool {
        self.pen_popover_open.get()
    }

    /// Disarms all active drawing and pointer tools so dragging pans and selects normally.
    pub(crate) fn disarm_for_pan(self) {
        self.clear_pointer_tools();
    }

    /// Whether no Write-mode pointer tool is active, leaving the canvas in panning-hand mode (tracked).
    #[must_use]
    pub(crate) fn is_panning_hand(self) -> bool {
        !self.is_pen_armed()
            && !self.write_laser.get()
            && self.eraser.get().is_none()
            && !self.lasso.get()
            && self.placing.get().is_none()
            && !self.eyedropper_active.get()
            && !self.block_select.get()
    }

    /// Whether Lock Drawing Mode keeps the active shape tool armed across consecutive drags (tracked).
    #[must_use]
    pub(crate) fn lock_drawing_mode(self) -> bool {
        self.live
            .read(|s| s.flag(favorites::LOCK_DRAWING_MODE).unwrap_or(false))
    }

    /// Toggles Lock Drawing Mode in persistent settings.
    pub(crate) fn toggle_lock_drawing_mode(self) {
        self.live.change(|s| {
            let next = !s.flag(favorites::LOCK_DRAWING_MODE).unwrap_or(false);
            s.set_flag(favorites::LOCK_DRAWING_MODE, next.then_some(true));
        });
    }

    /// Whether Snap To Grid aligns dragged shapes and graphs to the page grid (tracked).
    #[must_use]
    pub(crate) fn snap_to_grid(self) -> bool {
        self.live
            .read(|s| s.flag(favorites::SNAP_TO_GRID).unwrap_or(false))
    }

    /// Toggles Snap To Grid in persistent settings.
    pub(crate) fn toggle_snap_to_grid(self) {
        self.live.change(|s| {
            let next = !s.flag(favorites::SNAP_TO_GRID).unwrap_or(false);
            s.set_flag(favorites::SNAP_TO_GRID, next.then_some(true));
        });
    }

    /// Whether Automatic Shapes (Ink to Shape) recognition is enabled while drawing (tracked).
    #[must_use]
    pub(crate) fn auto_shapes(self) -> bool {
        self.live
            .read(|s| s.flag(favorites::AUTO_SHAPES).unwrap_or(true))
    }

    /// Toggles Automatic Shapes (Ink to Shape) recognition in persistent settings.
    pub(crate) fn toggle_auto_shapes(self) {
        self.live.change(|s| {
            let next = !s.flag(favorites::AUTO_SHAPES).unwrap_or(true);
            s.set_flag(favorites::AUTO_SHAPES, (!next).then_some(false));
        });
    }

    /// The canvas's `snapToGrid` prop (tracked).
    #[must_use]
    pub(crate) fn snap_to_grid_prop(self) -> JsonValue {
        JsonValue::from(self.snap_to_grid())
    }

    /// The canvas's `autoShapes` prop (tracked).
    #[must_use]
    pub(crate) fn auto_shapes_prop(self) -> JsonValue {
        JsonValue::from(self.auto_shapes())
    }

    /// Arms or toggles off shape placement for `kind`, clearing conflicting pointer tools.
    pub(crate) fn place_shape(self, kind: shapes::Kind) {
        self.place(Placing::Shape(kind));
    }

    /// Currently armed shape kind, or `None` when no shape placement tool is active (tracked).
    #[must_use]
    pub(crate) fn active_shape(self) -> Option<shapes::Kind> {
        match self.placing.get() {
            Some(Placing::Shape(kind)) => Some(kind),
            _ => None,
        }
    }

    /// Whether any ink eraser mode is currently active (tracked).
    #[must_use]
    pub(crate) fn is_eraser_on(self) -> bool {
        self.eraser.get().is_some()
    }

    /// Toggles the default stroke eraser on, or turns off whichever eraser is currently active.
    pub(crate) fn toggle_default_eraser(self) {
        if untracked(|| self.eraser.get()).is_some() {
            self.eraser.set(None);
            self.pen_armed.set(false);
        } else {
            self.choose_eraser(Eraser::Stroke);
        }
    }

    /// Whether the straightedge ruler drawing guide is currently active on the page (tracked).
    #[must_use]
    pub(crate) fn is_ruler_on(self) -> bool {
        self.guide_on(guides::GuideKind::Ruler)
    }

    /// Toggles rectangular block selection mode on or off, disabling incompatible pointer tools when enabled.
    pub(crate) fn toggle_block_select(self) {
        if untracked(|| self.block_select.get()) {
            self.block_select.set(false);
        } else {
            self.clear_pointer_tools();
            self.block_select.set(true);
        }
    }

    /// Turns rectangular block selection mode off if currently active.
    pub(crate) fn clear_block_select(self) {
        if untracked(|| self.block_select.get()) {
            self.block_select.set(false);
        }
    }

    /// The canvas's `blockSelect` prop: whether plain left-drag performs rectangular block selection.
    pub(crate) fn block_select_prop(self) -> JsonValue {
        JsonValue::from(self.block_select.get())
    }

    /// Whether any ink or Phase 5 annotation/OCR dialog is currently open.
    pub(crate) fn any_ink_dialog_open(self) -> bool {
        self.restyle_open.get()
            || self.fill_open.get()
            || self.palettes_open.get()
            || self.replay_open.get()
            || self.report_open.get()
            || self.history_open.get()
            || self.pattern_open.get()
            || self.symmetry_open.get()
            || self.hw_search_open.get()
            || self.hw_convert_open.get()
            || self.ocr_open.get()
            || self.editing_pen.with(Option::is_some)
    }

    /// Whether the Report Export dialog is open (A.26).
    pub(crate) fn is_reporting(self) -> bool {
        self.report_open.get()
    }
    /// Whether the Annotation History dialog is open (A.27).
    pub(crate) fn is_history(self) -> bool {
        self.history_open.get()
    }
    /// Whether the Pattern Brush dialog is open (H.20).
    pub(crate) fn is_pattern(self) -> bool {
        self.pattern_open.get()
    }
    /// Whether the Symmetry dialog is open (H.21).
    pub(crate) fn is_symmetry(self) -> bool {
        self.symmetry_open.get()
    }
    /// Whether the Handwriting Search dialog is open (H.23).
    pub(crate) fn is_hw_searching(self) -> bool {
        self.hw_search_open.get()
    }
    /// Whether the Convert Handwriting dialog is open (H.24).
    pub(crate) fn is_hw_converting(self) -> bool {
        self.hw_convert_open.get()
    }
    /// Whether the OCR dialog is open (O.4).
    pub(crate) fn is_ocr(self) -> bool {
        self.ocr_open.get()
    }

    /// Whether the Restyle dialog is open (H.15).
    pub(crate) fn is_restyling(self) -> bool {
        self.restyle_open.get()
    }

    /// Whether the Fill dialog is open (H.16).
    pub(crate) fn is_filling(self) -> bool {
        self.fill_open.get()
    }

    /// Whether the Color Palettes dialog is open (H.18).
    pub(crate) fn is_palettes(self) -> bool {
        self.palettes_open.get()
    }

    /// Whether the Ink Replay dialog is open (H.22).
    pub(crate) fn is_replaying(self) -> bool {
        self.replay_open.get()
    }

    /// The sticky-note, text-box and typewriter commands (A.5, A.6): the next click on the pages places `what`; run
    /// again, it is called off.
    pub(crate) fn place(self, what: Placing) {
        if !self.editing.can_edit() {
            return;
        }
        if untracked(|| self.placing.get()).is_some_and(|cur| same_placing_tool(cur, what)) {
            self.placing.set(None);
            return;
        }
        self.clear_pointer_tools();
        self.close_note();
        let suppress_reveal =
            matches!(what, Placing::Shape(_)) && untracked(|| self.lock_drawing_mode());
        if !suppress_reveal {
            self.reveals.update(|count| *count += 1);
        }
        if matches!(what, Placing::Stamp) {
            self.load_stamps();
        }
        self.placing.set(Some(what));
    }

    /// Puts `what` where the click `data` (`pagePress`) landed, as one step of undo, and opens its note or text.
    fn put(self, what: Placing, data: &JsonValue) {
        self.placing.set(None);
        let Some((page, point)) = notes::parse_press(data) else {
            return;
        };
        let Some(document) = self.editing.document() else {
            return;
        };
        let bounds = {
            let Ok(shared) = document.mupdf() else {
                return;
            };
            let mupdf = shared.lock().expect("document lock poisoned");
            match mupdf.load_page(page).and_then(|loaded| loaded.bounds()) {
                Ok(bounds) => bounds,
                Err(err) => {
                    log::warn!("annotate: cannot read page {page}'s size: {err}");
                    return;
                }
            }
        };
        let (made, name, art) = match what {
            Placing::Shape(_) | Placing::Tape => return,
            Placing::Sticky => (
                sticky::place(
                    page,
                    point,
                    bounds,
                    Icon::default(),
                    Style::default(),
                    &author(),
                ),
                t!("sticky.name"),
                None,
            ),
            Placing::Text(kind) => (
                freetext::place(page, point, bounds, kind, TextStyle::default(), &author()),
                text_name(kind),
                None,
            ),
            Placing::Stamp => {
                let choice = untracked(|| self.stamp.get());
                match stamps::made(&choice, page, point, bounds, &author()) {
                    Ok((made, art)) => (made, t!("annotations.kind.stamp"), art),
                    Err(err) => {
                        crate::editing::show_message(t!("stamps.failed"), err.to_string());
                        return;
                    }
                }
            }
        };
        let target = Target {
            page,
            id: made.id.clone(),
        };
        // A stamp drawn from art is made and drawn in one operation, so one step of undo (A.20).
        let changes = self.place_changes(ecclesia_features::annotate::stamps::changes(made, art));
        let operation = Operation::new(name, changes);
        if self.editing.apply(&operation) {
            self.open_note(&target);
            // A text box left empty when the reader finishes is automatically discarded.
            self.noting
                .update(|noting| noting.iter_mut().for_each(|noting| noting.fresh = true));
        }
    }

    /// Deletes the open text box (A.6) or line (A.8), as one step of undo named `name`, and closes it.
    fn delete_open(self, name: String) {
        if let Some(noting) = untracked(|| self.noting.get())
            && untracked(|| self.editing.shown_resolved_path()).as_deref()
                == Some(noting.doc_path.as_path())
        {
            if self
                .annotation_in(&noting.doc_path, &noting.target)
                .is_some_and(|annotation| annotation.locked)
            {
                return;
            }
            if let Some(document) = self.editing.document_at(&noting.doc_path) {
                let change = Change::DeleteAnnotation {
                    page: noting.target.page,
                    id: noting.target.id.clone(),
                };
                self.editing
                    .apply_to(document, &Operation::new(name, vec![change]));
            }
        }
        self.noting.set(None);
        self.draft.set(String::new());
    }

    /// Turns the zoom writing pad on or off (H.12).
    pub(crate) fn toggle_zoom_pad(self) {
        self.zoom_pad.update(|on| *on = !*on);
    }

    /// The canvas's `zoomPad` prop.
    pub(crate) fn zoom_pad_prop(self) -> JsonValue {
        JsonValue::from(self.zoom_pad.get())
    }

    /// The canvas's `drawing` prop: the drawing tool on (A.8), or `null`.
    pub(crate) fn drawing_prop(self) -> JsonValue {
        match self.placing.get() {
            Some(Placing::Shape(kind)) => JsonValue::from(kind.to_string()),
            // Tape is dragged out as a rectangle is (H.4).
            Some(Placing::Tape) => JsonValue::from(shapes::Kind::Rectangle.to_string()),
            _ => JsonValue::Null,
        }
    }

    /// Toggles `eraser` on or off (H.5): clicking the active eraser disarms it without re-arming a pen.
    pub(crate) fn choose_eraser(self, eraser: Eraser) {
        if untracked(|| self.eraser.get()) == Some(eraser) {
            self.eraser.set(None);
            self.pen_armed.set(false);
        } else {
            self.clear_pointer_tools();
            self.eraser.set(Some(eraser));
        }
    }

    /// The canvas's `eraser` prop: the chosen eraser's name, or `null` while no eraser is active (H.5).
    pub(crate) fn eraser_prop(self) -> JsonValue {
        self.eraser
            .get()
            .map_or(JsonValue::Null, |eraser| JsonValue::from(eraser.name()))
    }

    /// Whether `id` is the tool now chosen, so its toolbar button shows pressed.
    pub(crate) fn is_on(self, id: CommandId) -> bool {
        match id {
            CommandId::Pen(kind) => self.is_pen_armed() && kind == self.kind_in_hand(),
            CommandId::Eraser(eraser) => self.eraser.get() == Some(eraser),
            CommandId::Lasso => self.lasso.get(),
            CommandId::BlockSelect => self.block_select.get(),
            CommandId::Tape => self.placing.get() == Some(Placing::Tape),
            CommandId::StickyNote => self.placing.get() == Some(Placing::Sticky),
            CommandId::TextBox => self.placing.get() == Some(Placing::Text(freetext::Kind::Box)),
            CommandId::Typewriter => {
                self.placing.get() == Some(Placing::Text(freetext::Kind::Typewriter))
            }
            CommandId::Callout => {
                self.placing.get() == Some(Placing::Text(freetext::Kind::Callout))
            }
            CommandId::Stamp => self.placing.get() == Some(Placing::Stamp),
            CommandId::Line => {
                matches!(self.placing.get(), Some(Placing::Shape(shapes::Kind::Line)))
            }
            CommandId::Arrow => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::Arrow))
            ),
            CommandId::Rectangle => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::Rectangle))
            ),
            CommandId::Ellipse => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::Ellipse))
            ),
            CommandId::Polygon => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::Polygon))
            ),
            CommandId::PolyLine => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::PolyLine))
            ),
            CommandId::Cloud => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::Cloud))
            ),
            CommandId::RegularPolygon => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::Regular(_)))
            ),
            CommandId::Star => matches!(
                self.placing.get(),
                Some(Placing::Shape(shapes::Kind::Star(_)))
            ),
            CommandId::ZoomPad => self.zoom_pad.get(),
            CommandId::Ruler => self.guide_on(guides::GuideKind::Ruler),
            CommandId::Protractor => self.guide_on(guides::GuideKind::Protractor),
            CommandId::Compass => self.guide_on(guides::GuideKind::Compass),
            CommandId::Eyedropper => self.eyedropper_active.get(),
            _ => false,
        }
    }

    /// The regular-polygon tool, with as many sides as the settings say (A.10).
    pub(crate) fn regular_polygon(self) -> shapes::Kind {
        shapes::Kind::Regular(sides(self.live, POLYGON_SIDES))
    }

    /// The star tool, with as many points as the settings say (A.10).
    pub(crate) fn star(self) -> shapes::Kind {
        shapes::Kind::Star(sides(self.live, STAR_POINTS))
    }

    /// The canvas drew a shape (`pageDraw`): commits all resulting annotations in one undoable
    /// operation, disarms the shape tool unless Lock Drawing Mode is active, and opens the
    /// inspector when Lock Drawing Mode is off.
    fn drawn(self, data: &JsonValue) {
        let taping = untracked(|| self.placing.get()) == Some(Placing::Tape);
        let locked = untracked(|| self.lock_drawing_mode());
        if taping || !locked {
            self.placing.set(None);
        }
        let Some(drawn) = Drawn::parse(data) else {
            log::warn!("pageDraw: a shape that doesn't parse: {data}");
            return;
        };
        let made_list = drawn.annotations(&author());
        if made_list.is_empty() {
            return;
        }
        // Tape (H.4): the rectangle dragged out becomes a strip over what it hides, with no note to open.
        if taping {
            if let Some(made) = made_list.into_iter().next()
                && let ecclesia_core::annot::Shape::Boxed(_, rect) = made.shape
            {
                let changes = self.place_changes(vec![Change::CreateAnnotation(tape::tape(
                    made.page,
                    rect,
                    &author(),
                ))]);
                self.editing
                    .apply(&Operation::new(t!("tape.edit"), changes));
            }
            return;
        }
        let target = made_list.first().map(|made| Target {
            page: made.page,
            id: made.id.clone(),
        });
        let name = shape_kind_name(drawn.kind);
        let raw_changes: Vec<Change> = made_list
            .into_iter()
            .map(Change::CreateAnnotation)
            .collect();
        let changes = self.place_changes(raw_changes);
        if self.editing.apply(&Operation::new(name, changes))
            && !locked
            && let Some(target) = target
        {
            self.open_note(&target);
        }
    }

    /// The canvas finished a pen stroke (`ink`, H.1): it becomes an ink annotation, one step of undo.
    fn inked(self, data: &JsonValue) {
        let Some(inked) = Inked::parse(data) else {
            log::warn!("ink: a stroke that doesn't parse: {data}");
            return;
        };
        self.current_page.set(inked.page);
        let made = inked.annotation(&author());
        let changes = self.place_changes(vec![Change::CreateAnnotation(made)]);
        self.editing.apply(&Operation::new(t!("ink.edit"), changes));
    }

    /// The eraser went over a page (`erase`, H.5): the ink it crossed is deleted or cut back, all one step of undo.
    fn erased(self, data: &JsonValue) {
        let Some(erased) = Erased::parse(data) else {
            log::warn!("erase: a pass that doesn't parse: {data}");
            return;
        };
        let Some(document) = self.editing.document() else {
            return;
        };
        let stack = self.layer_stack();
        let changes = {
            let Ok(shared) = document.mupdf() else {
                return;
            };
            let mupdf = shared.lock().expect("document lock poisoned");
            // Hidden or locked layers are never erased (A.22, H.14).
            stack.erase_changes(&erased, &layers::shown_on_page(&mupdf, erased.page))
        };
        if !changes.is_empty() {
            self.editing
                .apply(&Operation::new(t!("ink.erase"), changes));
        }
    }

    /// Makes `change` of the open note's annotation, as it is now, one step of undo named `name`.
    fn change_note(self, name: String, change: impl FnOnce(&Annotation) -> Option<Change>) {
        let Some(noting) = untracked(|| self.noting.get()) else {
            return;
        };
        if untracked(|| self.editing.shown_resolved_path()).as_deref()
            != Some(noting.doc_path.as_path())
        {
            return;
        }
        let Some(document) = self.editing.document_at(&noting.doc_path) else {
            return;
        };
        // A locked annotation takes only its note and its lock (A.12).
        if let Some(change) = self
            .annotation_in(&noting.doc_path, &noting.target)
            .and_then(|a| change(&a).filter(|change| rules::allows(&a, change)))
        {
            self.editing
                .apply_to(document, &Operation::new(name, vec![change]));
        }
    }

    /// How many notes have been opened: the window shows the inspector when it changes.
    pub(crate) fn reveals(self) -> u64 {
        self.reveals.get()
    }

    /// Opens the note of the markup `target` (A.4), keeping the one open first.
    fn open_note(self, target: &Target) {
        self.save_note();
        let Some(document) = self.editing.document() else {
            return;
        };
        let doc_path = document.path().to_path_buf();
        let Some(annotation) = self.annotation_in(&doc_path, target) else {
            return;
        };
        self.draft.set(annotation.contents.clone());
        self.noting
            .set(Some(note::Noting::of(doc_path, &annotation)));
        self.reveals.update(|count| *count += 1);
    }

    /// Saves the open note's text into its markup, or a text box's into the box, as one step of undo, when it
    /// changed. A text box just placed and left empty is deleted. Always writes back to the note's owning document.
    fn save_note(self) {
        let Some(noting) = untracked(|| self.noting.get()) else {
            return;
        };
        let Some(document) = self.editing.document_at(&noting.doc_path) else {
            return;
        };
        let Some(annotation) = self.annotation_in(&noting.doc_path, &noting.target) else {
            // Undone, or the document changed: there is nothing to write it to.
            return;
        };
        let draft = untracked(|| self.draft.get());
        let (name, change) = if !annotation.is_text_box() {
            (t!("note.edit"), notes::write(&annotation, &draft))
        } else if noting.fresh && notes::normalize(&draft).is_empty() {
            let gone = Change::DeleteAnnotation {
                page: annotation.page,
                id: annotation.id.clone(),
            };
            (t!("text.delete"), Some(gone))
        } else {
            (t!("text.edit"), freetext::set_text(&annotation, &draft))
        };
        if let Some(change) = change {
            self.editing
                .apply_to(document, &Operation::new(name, vec![change]));
        }
    }

    /// Saves the open note and closes it.
    fn close_note(self) {
        self.save_note();
        self.noting.set(None);
        self.draft.set(String::new());
    }

    /// The annotation `target` names in the document at `doc_path`.
    fn annotation_in(self, doc_path: &std::path::Path, target: &Target) -> Option<Annotation> {
        let document = self.editing.document_at(doc_path)?;
        let shared = document
            .mupdf()
            .map_err(|err| log::warn!("note: cannot read the document: {err}"))
            .ok()?;
        let mupdf = shared.lock().expect("document lock poisoned");
        page_annotations(&mupdf, target.page)
            .map_err(|err| {
                log::warn!(
                    "note: cannot read page {}'s annotations: {err}",
                    target.page
                )
            })
            .ok()?
            .into_iter()
            .find(|annotation| annotation.id == target.id)
    }

    /// The annotation `target` names, as the shown document has it now.
    fn annotation(self, target: &Target) -> Option<Annotation> {
        let document = self.editing.document()?;
        self.annotation_in(document.path(), target)
    }

    /// A plain click on the page (`pagePress`): a sticky note or text box goes there when one is being placed; else
    /// the annotation under it is selected (A.13), and its note, or the text box's text, opens. With Ctrl it joins
    /// the selection, or leaves it, and no note opens.
    fn press(self, data: &JsonValue) {
        if untracked(|| self.eyedropper_active.get()) {
            self.sample_eyedropper(data);
            return;
        }
        if let Some(what) = untracked(|| self.placing.get())
            && !matches!(what, Placing::Shape(_) | Placing::Tape)
        {
            self.put(what, data);
            return;
        }
        let Some((page, point)) = notes::parse_press(data) else {
            return;
        };
        self.current_page.set(page);
        let Some(document) = self.editing.document() else {
            return;
        };
        let add = data
            .get("add")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let (target, tapped) = {
            let Ok(shared) = document.mupdf() else {
                return;
            };
            let mupdf = shared.lock().expect("document lock poisoned");
            // What a hidden layer holds isn't on the page to press (A.22).
            let annotations = layers::shown_on_page(&mupdf, page);
            let hit = edit::hit(&annotations, point);
            (
                hit.map(|annotation| Target {
                    page,
                    id: annotation.id.clone(),
                }),
                // A plain click on tape reveals it or hides it again (H.4); Ctrl still selects it.
                hit.filter(|_| !add).and_then(tape::tapped),
            )
        };
        if let Some(change) = tapped {
            self.editing
                .apply(&Operation::new(t!("tape.tap"), vec![change]));
            return;
        }
        if self.select_press(target.clone(), add) {
            return;
        }
        let Some(target) = target else {
            self.dismiss_selection_popup();
            return;
        };
        if self
            .annotation(&target)
            .is_some_and(|annotation| annotation.is_highlight_popup_target())
        {
            return;
        }
        self.open_note(&target);
    }

    /// Looks up `target` in the active document's current annotations.
    pub(crate) fn annotation_by_target(self, target: &Target) -> Option<Annotation> {
        self.annotation(target)
    }

    /// Current document edit revision (tracked), so floating popups react to edits and undo/redo.
    pub(crate) fn edit_revision(self) -> u64 {
        self.editing.revision()
    }

    /// Opens `target` in the right Inspector sidebar and dismisses the floating popup.
    pub(crate) fn open_in_sidebar(self, target: &Target) {
        self.dismiss_selection_popup();
        self.open_note(target);
    }

    /// Applies `change` to `target`, respecting lock rules, as one undoable edit named `name`.
    fn change_target(
        self,
        target: &Target,
        name: String,
        change: impl FnOnce(&Annotation) -> Option<Change>,
    ) {
        if let Some(change) = self
            .annotation(target)
            .and_then(|a| change(&a).filter(|change| rules::allows(&a, change)))
        {
            self.editing.apply(&Operation::new(name, vec![change]));
        }
    }

    /// Writes `comment` into `target`'s note contents as one undoable edit.
    pub(crate) fn save_annotation_comment(self, target: &Target, comment: &str) {
        self.placing.set(None);
        self.change_target(target, t!("note.edit"), |annotation| {
            notes::write(annotation, comment)
        });
    }

    /// Recolors `target`'s highlight/markup color to `rgb_hex` as one undoable edit, updating the
    /// saved highlight tool color when highlight color memory is enabled.
    pub(crate) fn recolor_target_highlight(self, target: &Target, rgb_hex: u32) {
        let rgb = ToolStyle::new(rgb_hex, 0.5).rgb();
        self.change_target(target, t!("inspector.color_edit"), |annotation| {
            markup::set_highlight_color(annotation, rgb)
        });
        colors::remember_highlight_choice(self.live, rgb_hex);
    }

    /// Sets or clears `target`'s block-highlight background fill color as one undoable edit.
    pub(crate) fn set_target_block_fill(self, target: &Target, color: Option<u32>) {
        let rgb = color.map(|hex| ToolStyle::new(hex, 0.5).rgb());
        self.change_target(target, t!("annotate.popup.block_fill_edit"), |annotation| {
            markup::set_block_fill(annotation, rgb)
        });
        if let Some(rgb_hex) = color {
            colors::remember_highlight_choice(self.live, rgb_hex);
        }
    }

    /// Sets or clears `target`'s block-highlight border/edge color as one undoable edit.
    pub(crate) fn set_target_block_edge(self, target: &Target, color: Option<u32>) {
        let rgb = color.map(|hex| ToolStyle::new(hex, 0.5).rgb());
        self.change_target(target, t!("annotate.popup.block_edge_edit"), |annotation| {
            markup::set_block_edge(annotation, rgb)
        });
    }

    /// Changes `target`'s block-highlight shape as one undoable edit.
    pub(crate) fn set_target_block_shape(self, target: &Target, shape: BlockHighlightShape) {
        self.change_target(
            target,
            t!("annotate.popup.block_shape_edit"),
            |annotation| markup::set_block_shape(annotation, shape),
        );
    }

    /// Updates `target`'s callout comment type (`annotation.icon`) and paired highlight color as one
    /// undoable edit.
    pub(crate) fn set_target_comment_kind(self, target: &Target, kind: callout::CommentKind) {
        let rgb = ToolStyle::new(kind.highlight_hex(), 0.5).rgb();
        self.change_target(target, t!("annotate.callout.kind_edit"), |annotation| {
            markup::set_icon_and_color(annotation, kind.pdf_name(), rgb)
        });
    }

    /// Sets or resets `target`'s custom page-point margin comment icon position as one undoable edit.
    pub(crate) fn set_target_icon_pos(self, target: &Target, pos: Option<PagePoint>) {
        let name = if pos.is_some() {
            t!("annotate.callout.move_icon_edit")
        } else {
            t!("annotate.callout.reset_icon_pos_edit")
        };
        self.change_target(target, name, |annotation| {
            markup::set_icon_pos(annotation, pos)
        });
    }

    /// Converts `target`'s text markup style (highlight, underline, squiggly, or strikeout) as one undoable edit.
    pub(crate) fn set_target_markup_kind(self, target: &Target, kind: Markup) {
        self.change_target(
            target,
            t!("annotate.popup.markup_style_edit"),
            |annotation| markup::set_markup_kind(annotation, kind),
        );
    }

    /// Toggles `target`'s locked state as one undoable edit.
    pub(crate) fn toggle_target_lock(self, target: &Target) {
        let Some(annotation) = self.annotation(target) else {
            return;
        };
        let next = !annotation.locked;
        let name = if next {
            t!("inspector.lock_edit")
        } else {
            t!("inspector.unlock_edit")
        };
        self.change_target(target, name, |a| rules::set_locked(a, next));
    }

    /// Deletes `target` if unlocked as one undoable edit, clearing selection and dismissing the popup.
    pub(crate) fn delete_target(self, target: &Target) {
        let Some(annotation) = self.annotation(target) else {
            return;
        };
        if annotation.locked {
            return;
        }
        let change = Change::DeleteAnnotation {
            page: target.page,
            id: target.id.clone(),
        };
        if self
            .editing
            .apply(&Operation::new(t!("select.delete"), vec![change]))
        {
            if untracked(|| self.noting.get()).is_some_and(|noting| noting.target == *target) {
                self.noting.set(None);
                self.draft.set(String::new());
            }
            self.prune_comment_popup_state(target);
            self.clear_selection();
            self.dismiss_selection_popup();
        }
    }

    /// Copies `target`'s quoted passage text (falling back to its comment contents) to the clipboard.
    pub(crate) fn copy_target_quote(self, target: &Target) {
        let Some(annotation) = self.annotation(target) else {
            return;
        };
        let quote = annotation
            .anchor
            .as_ref()
            .map(|q| q.exact.trim())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| annotation.contents.trim());
        if !quote.is_empty() {
            drop(set_clipboard_text(quote.to_owned()));
        }
    }

    /// Whether the colour dialog is open.
    pub(crate) fn is_picking(self) -> bool {
        self.picking.with(Option::is_some)
    }

    /// Opens the colour dialog on `tool` (A.3).
    pub(crate) fn pick(self, tool: ColorTool) {
        self.picking_target.set(None);
        self.picking.set(Some(tool));
    }

    /// Opens the colour dialog targeting `target`'s `slot` color channel.
    pub(crate) fn pick_for_target(self, target: Target, slot: TargetColorSlot, tool: ColorTool) {
        self.picking_target.set(Some((Some(target), slot)));
        self.picking.set(Some(tool));
    }

    /// Opens the colour dialog targeting all currently selected / lassoed annotations.
    pub(crate) fn pick_for_selection(self) {
        self.picking_target
            .set(Some((None, TargetColorSlot::Selection)));
        self.picking.set(Some(ColorTool::Shape));
    }

    /// The canvas's `annotationColors` prop.
    pub(crate) fn colors_prop(self) -> JsonValue {
        colors::prop(self.live)
    }

    /// Whether the dialog asking for a proposal's text is open.
    pub(crate) fn is_asking(self) -> bool {
        self.asking.with(Option::is_some)
    }

    /// The canvas asked for a markup over the selected text (`markup`), made as one step of undo merged with the
    /// markups it touches; or to propose a replacement or insertion (`textEdit`), whose text the dialog asks for; or
    /// gave a tool a swatch's colour (`toolColor`), or asked for a custom one (`pickColor`); or was clicked
    /// (`pagePress`), which opens the note of the markup there.
    pub(crate) fn on_canvas_event(self, event: &NativeEvent) {
        match &*event.name {
            "markup" => self.mark(&event.data),
            "pagePress" => self.press(&event.data),
            "pageDraw" => self.drawn(&event.data),
            "ink" => self.inked(&event.data),
            "erase" => self.erased(&event.data),
            "guideReading" => self.guide_reading(&event.data),
            "annotDrag" => self.selection_dragged(&event.data),
            "annotMarquee" => self.marquee(&event.data),
            "annotLasso" => self.looped(&event.data),
            "margin" => self.margin_moved(&event.data),
            "selectionPopup" => {
                let next = selection_popup::SelectionPopupAnchor::parse(&event.data);
                if let Some(ref anchor) = next {
                    self.last_viewport.set((anchor.view_w, anchor.view_h));
                }
                let prev_target = untracked(|| {
                    self.selection_popup
                        .with(|anchor| anchor.as_ref().and_then(|a| a.annotation.clone()))
                });
                let next_target = next.as_ref().and_then(|a| a.annotation.clone());
                let pending_callout = untracked(|| self.pending_open_callout.get());
                if next_target.is_some() && next_target == pending_callout {
                    self.pending_open_callout.set(None);
                    self.popup_comment_open.set(true);
                } else if prev_target != next_target {
                    self.popup_comment_open.set(false);
                    self.popup_comment_editing.set(false);
                }
                self.selection_popup.set(next);
            }
            "blockSelectCleared" => self.clear_block_select(),
            "toolColor" => colors::on_tool_color(self.live, &event.data),
            "pickColor" => {
                let tool = event
                    .data
                    .get("tool")
                    .and_then(JsonValue::as_str)
                    .and_then(ColorTool::parse)
                    .unwrap_or(ColorTool::Highlight);
                self.pick(tool);
            }
            "textEdit" => match replace::Request::parse(&event.data) {
                Some(request) => self.asking.set(Some(request)),
                None => log::warn!("textEdit: a request that doesn't parse: {}", event.data),
            },
            _ => {}
        }
    }

    fn mark(self, data: &JsonValue) {
        let Some(request) = markup::Request::parse(data) else {
            log::warn!("markup: a request that doesn't parse: {data}");
            return;
        };
        let Some(document) = self.editing.document() else {
            return;
        };
        let shared = match document.mupdf() {
            Ok(shared) => shared,
            Err(err) => {
                log::warn!("markup: cannot read the document: {err}");
                return;
            }
        };
        let author = author();
        let kind = request.kind;
        let pending_icon = untracked(|| self.pending_callout_icon.get());
        self.pending_callout_icon.set(None);
        let icon_owned = request
            .icon
            .clone()
            .or_else(|| pending_icon.map(|k| k.pdf_name().to_owned()));
        let has_icon = icon_owned.is_some();
        let marking = Marking {
            kind,
            style: style(request.color, request.opacity),
            author: &author,
            icon: icon_owned.as_deref(),
        };
        let noted = data.get("note").and_then(JsonValue::as_bool) == Some(true);
        let popover_anchor = parse_popover_anchor(data.get("popoverAnchor"));
        // Drop the MuPDF mutex before calling `place_changes`, which locks it again to read layers.
        let raw_changes = collect_markup_changes(&shared, marking, request);
        let changes = self.place_changes(raw_changes);
        let target = notes::marked(&changes);
        let made = self.editing.apply(&Operation::new(name(kind), changes));
        if let (true, true, Some(target)) = (made, noted || has_icon, target) {
            self.open_callout_card_inner(&target, false, popover_anchor);
        }
    }

    /// Proposes `text` for the request being asked about, as one step of undo; blank text proposes nothing.
    fn propose(self, request: replace::Request, text: &str) {
        let author = author();
        let proposal = Proposal {
            text,
            style: style(request.color, request.opacity),
            author: &author,
        };
        let page = request.page;
        let (changes, name) = match request.mode {
            Mode::Insert => (
                replace::insert(proposal, page.page, request.caret),
                t!("markup.insert"),
            ),
            Mode::Replace => (
                replace::replace(proposal, page.page, page.quads, request.caret, page.quote),
                t!("markup.replace"),
            ),
        };
        if !changes.is_empty() {
            self.editing.apply(&Operation::new(name, changes));
        }
    }
}

/// The colour dialog (A.3), on the tool it was opened for (or targeting a clicked highlight or lasso selection).
pub(crate) fn color_dialog(state: AnnotateState) -> impl IntoElement {
    let target_pick = untracked(|| state.picking_target.get());
    let initial_color = target_pick.as_ref().and_then(|(target, slot)| {
        let rgb = match slot {
            TargetColorSlot::Selection => state.selection().into_iter().find_map(|a| a.style.color),
            TargetColorSlot::Highlight => state.annotation(target.as_ref()?)?.style.color,
            TargetColorSlot::BlockFill => state.annotation(target.as_ref()?)?.fill,
            TargetColorSlot::BlockEdge => state.annotation(target.as_ref()?)?.style.color,
        }?;
        Some(note::packed(rgb))
    });
    let has_target = target_pick.is_some();
    colors::color_dialog(
        state.live,
        state.picking,
        initial_color,
        has_target,
        move |_tool, style| {
            if let Some((target, slot)) = untracked(|| state.picking_target.get()) {
                state.picking_target.set(None);
                match slot {
                    TargetColorSlot::Selection => {
                        state.recolor_selection_hex(style.color);
                    }
                    TargetColorSlot::Highlight => {
                        if let Some(target) = target {
                            state.recolor_target_highlight(&target, style.color);
                        }
                    }
                    TargetColorSlot::BlockFill => {
                        if let Some(target) = target {
                            state.set_target_block_fill(&target, Some(style.color));
                        }
                    }
                    TargetColorSlot::BlockEdge => {
                        if let Some(target) = target {
                            state.set_target_block_edge(&target, Some(style.color));
                        }
                    }
                }
            }
        },
        move || {
            state.picking_target.set(None);
        },
    )
}

/// The dialog that asks for the text of a proposed replacement or insertion (A.2). Replacing starts from the text
/// selected, chosen whole so typing replaces it; Enter proposes, Escape or a press outside cancels.
pub(crate) fn text_edit_dialog(state: AnnotateState) -> impl IntoElement {
    let close = move || state.asking.set(None);
    let content = match untracked(|| state.asking.get()) {
        Some(request) => form(state, request, close),
        None => view(),
    };
    list_dialog(t!("text_edit.dialog"), close, card(content))
}

fn form(
    state: AnnotateState,
    request: replace::Request,
    close: impl Fn() + Copy + 'static,
) -> View {
    let replacing = request.mode == Mode::Replace;
    let typed = signal(request.selected.clone());
    let selected = u32::try_from(request.selected.encode_utf16().count()).unwrap_or(u32::MAX);
    let struck = request.selected.clone();
    let propose = move || {
        let text = untracked(|| typed.get());
        close();
        state.propose(request.clone(), &text);
    };
    let submit = propose.clone();
    let text_field = field(input().value(move || typed.get()))
        .on_change(move |text: &str| typed.set(text.to_owned()))
        .on_submit(move |_: &str| submit())
        .placeholder(t!("text_edit.placeholder"))
        .label(t!(if replacing {
            "text_edit.replace_with"
        } else {
            "text_edit.insert"
        }))
        .auto_focus(true)
        .selected_range((0, selected));
    let mut body = view().w(px(380.0)).p_4().gap_3().child(
        text(move || {
            t!(if replacing {
                "markup.replace"
            } else {
                "markup.insert"
            })
        })
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().popover_foreground),
    );
    if replacing {
        body = body.child(caption("text_edit.struck")).child(
            text(move || struck.clone())
                .text_size(px(13.0))
                .line_through()
                .text_color(move || theme().muted_foreground),
        );
    }
    body.child(text_field)
        .child(view().h(px(1.0)).bg(move || theme().border))
        .child(
            view()
                .flex_row()
                .gap_2()
                .justify_end()
                .child(action_button("text_edit.cancel", Tone::Plain, close))
                .child(crate::shell::primary_button(
                    if replacing {
                        "markup.replace"
                    } else {
                        "markup.insert"
                    },
                    propose,
                )),
        )
}

/// The name of a kind of shape.
fn shape_kind_name(kind: shapes::Kind) -> String {
    t!(match kind {
        shapes::Kind::Line => "line.name",
        shapes::Kind::Arrow => "arrow.name",
        shapes::Kind::DoubleArrow => "shape.double_arrow",
        shapes::Kind::ElbowLine => "shape.elbow_line",
        shapes::Kind::ElbowArrow => "shape.elbow_arrow",
        shapes::Kind::ElbowDoubleArrow => "shape.elbow_double_arrow",
        shapes::Kind::Rectangle => "rectangle.name",
        shapes::Kind::Ellipse => "ellipse.name",
        shapes::Kind::Parallelogram => "shape.parallelogram",
        shapes::Kind::Triangle => "shape.triangle",
        shapes::Kind::Diamond => "shape.diamond",
        shapes::Kind::Graph2DQuad1 => "shape.graph_2d_quad1",
        shapes::Kind::Graph2DQuad4 => "shape.graph_2d_quad4",
        shapes::Kind::Graph3D => "shape.graph_3d",
        shapes::Kind::Regular(_) | shapes::Kind::Star(_) | shapes::Kind::Polygon => "polygon.name",
        shapes::Kind::PolyLine => "polyline.name",
        shapes::Kind::Cloud => "cloud.name",
    })
}

/// A text box's name, or typewriter text's or a callout's, for its heading and its undo step.
fn text_name(kind: Kind) -> String {
    t!(match kind {
        Kind::Box => "text.box_name",
        Kind::Typewriter => "text.typewriter_name",
        Kind::Callout => "callout.name",
    })
}

fn name(kind: Markup) -> String {
    match kind {
        Markup::Highlight => t!("markup.highlight"),
        Markup::Underline => t!("markup.underline"),
        Markup::Squiggly => t!("markup.squiggly"),
        Markup::StrikeOut => t!("markup.strikeout"),
    }
}

/// An annotation's look in `color` at `opacity`.
fn style(color: [f32; 3], opacity: f32) -> Style {
    Style {
        color: Some(color),
        opacity,
        ..Style::default()
    }
}

/// Who annotations are by: the system's user name.
// shortcut: the account's name until a setting for the author's name (the plan has none yet); ask the maintainer.
fn author() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default()
}

impl AnnotateState {
    /// Applies undoable changes through the owning document's `Editing` state, placing them on the active layer.
    pub(crate) fn editing_apply(self, name: String, changes: Vec<ecclesia_core::edit::Change>) {
        let placed = self.place_changes(changes);
        if !placed.is_empty() {
            self.editing.apply(&Operation::new(name, placed));
        }
    }

    /// Exposes current-page annotations for Study tools cleanly.
    pub(crate) fn page_annotations_for_study(
        self,
        page: usize,
    ) -> Vec<ecclesia_core::annot::Annotation> {
        let Some(doc) = self.editing.document() else {
            return Vec::new();
        };
        let Ok(shared) = doc.mupdf() else {
            return Vec::new();
        };
        let mupdf = shared.lock().expect("document lock poisoned");
        ecclesia_core::annot::page_annotations(&mupdf, page).unwrap_or_default()
    }
}

/// Parses an optional `popoverAnchor` object emitted by `PageCanvas` when a callout comment is
/// created from text selected inside a Reference Hover Popup.
fn parse_popover_anchor(
    value: Option<&JsonValue>,
) -> Option<selection_popup::SelectionPopupAnchor> {
    let obj = value?;
    let num = |key: &str| {
        obj.get(key)
            .and_then(JsonValue::as_f64)
            .filter(|v| v.is_finite())
            .map(|v| v as f32)
    };
    Some(selection_popup::SelectionPopupAnchor {
        x: num("x")?,
        top_y: num("topY")?,
        bottom_y: num("bottomY")?,
        view_w: num("viewW")?,
        view_h: num("viewH")?,
        editable: true,
        block: false,
        annotation: None,
        annotation_count: 0,
        selected_text: None,
    })
}

/// Computes raw markup [`Change`]s for `request`, releasing the MuPDF document lock before returning
/// so callers can subsequently lock the document to inspect layers without self-deadlocking.
fn collect_markup_changes(
    shared: &std::sync::Mutex<ecclesia_mupdf::Document>,
    marking: Marking<'_>,
    request: markup::Request,
) -> Vec<Change> {
    let mut raw_changes = Vec::new();
    if request.block {
        for page in request.pages {
            raw_changes.extend(markup::mark_block(
                marking, page.page, page.quads, page.quote,
            ));
        }
        return raw_changes;
    }
    let mupdf = shared.lock().expect("document lock poisoned");
    for page in request.pages {
        let existing = page_annotations(&mupdf, page.page).unwrap_or_else(|err| {
            log::warn!(
                "markup: cannot read page {}'s annotations: {err}",
                page.page
            );
            Vec::new()
        });
        raw_changes.extend(markup::mark(
            marking, page.page, page.quads, page.quote, &existing,
        ));
    }
    raw_changes
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    use ecclesia_core::annot::{BlockHighlightShape, Boxed, Markup, Shape, page_annotations};
    use ecclesia_core::document::Document;
    use ecclesia_core::edit::Operation;
    use ecclesia_features::annotate::colors::ToolStyle;
    use ecclesia_features::annotate::markup::{self, Marking};
    use ecclesia_features::ink::layers::LayerStack;

    use super::{collect_markup_changes, style};

    #[test]
    fn swatch_markup_collect_then_layer_place_does_not_deadlock_and_applies_color() {
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("ecclesia-swatch-test-{nonce}"));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let pdf_path = temp_dir.join("sample.pdf");
        std::fs::copy(&corpus, &pdf_path).expect("copy corpus pdf");

        let document = Document::open(&pdf_path).expect("open copied pdf");
        let shared = document.mupdf().expect("mupdf handle");
        let swatch_rgb = ToolStyle::new(0xFF_CA28, 0.5).rgb();

        let text_request = markup::Request::parse(&serde_json::json!({
            "kind": "highlight",
            "color": swatch_rgb,
            "opacity": 0.5,
            "pages": [
                { "page": 0, "quads": [[72.0, 100.0, 220.0, 100.0, 72.0, 114.0, 220.0, 114.0]] }
            ]
        }))
        .expect("parse text highlight request");
        let marking = Marking {
            kind: text_request.kind,
            style: style(text_request.color, text_request.opacity),
            author: "tester",
            icon: None,
        };

        // Regression check: collecting changes releases `shared` before reading layers (no mutex self-deadlock).
        let raw_changes = collect_markup_changes(&shared, marking, text_request);
        assert_eq!(raw_changes.len(), 1);
        let layers = shared
            .lock()
            .expect("lock released cleanly after collect_markup_changes")
            .layers()
            .unwrap_or_default();
        let stack = LayerStack::from_ocgs(&layers);
        let placed = stack
            .place_new(&raw_changes)
            .expect("place on active layer");
        document
            .apply(&Operation::new("Highlight", placed))
            .expect("apply swatch highlight");

        let block_request = markup::Request::parse(&serde_json::json!({
            "kind": "highlight",
            "block": true,
            "color": swatch_rgb,
            "opacity": 0.5,
            "pages": [
                { "page": 0, "quads": [[72.0, 100.0, 260.0, 100.0, 72.0, 240.0, 260.0, 240.0]] }
            ]
        }))
        .expect("parse block highlight request");
        let raw_block = collect_markup_changes(&shared, marking, block_request);
        let placed_block = stack.place_new(&raw_block).expect("place block highlight");
        document
            .apply(&Operation::new("Block highlight", placed_block))
            .expect("apply block highlight");

        let annotations = {
            let mupdf = shared.lock().expect("lock for verification");
            page_annotations(&mupdf, 0).expect("read page 0 annotations")
        };
        let rgb_matches = |actual: Option<[f32; 3]>| {
            actual.is_some_and(|c| {
                (c[0] - swatch_rgb[0]).abs() < 0.02
                    && (c[1] - swatch_rgb[1]).abs() < 0.02
                    && (c[2] - swatch_rgb[2]).abs() < 0.02
            })
        };
        let text_highlight = annotations
            .iter()
            .find(|a| matches!(a.shape, Shape::Markup(Markup::Highlight, _)));
        assert!(
            text_highlight.is_some_and(|a| rgb_matches(a.style.color)),
            "text highlight must carry exact swatch RGB"
        );
        let block_highlight = annotations.iter().find(|a| {
            matches!(a.shape, Shape::Boxed(Boxed::Square, _))
                && a.block_highlight == Some(BlockHighlightShape::Rectangle)
        });
        assert!(
            block_highlight.is_some_and(|a| rgb_matches(a.fill)),
            "block highlight must be Square + Rectangle with exact swatch fill RGB"
        );

        drop(shared);
        drop(document);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn switching_tabs_clears_inspector_note_and_flushes_draft_to_previous_pdf() {
        use std::sync::{Mutex, OnceLock};
        use std::time::Duration;

        use ecclesia_core::annot::{Annotation, Style};
        use ecclesia_core::edit::Change;
        use ecclesia_features::annotate::notes::Target;
        use ecclesia_mupdf::PageRect;
        use nsh_core::prelude::*;

        use super::AnnotateState;

        static TEST_INPUT: OnceLock<
            Mutex<Option<(std::path::PathBuf, std::path::PathBuf, Target)>>,
        > = OnceLock::new();

        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!(
            "ecclesia_inspector_switch_{}_{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let pdf_a = temp_dir.join("doc_a.pdf");
        let pdf_b = temp_dir.join("doc_b.pdf");
        std::fs::copy(&corpus, &pdf_a).expect("copy doc_a.pdf");
        std::fs::copy(&corpus, &pdf_b).expect("copy doc_b.pdf");

        let doc_a = Document::open(&pdf_a).expect("open doc_a.pdf");
        let mut text_box = Annotation::new(
            0,
            Shape::Boxed(
                Boxed::FreeText,
                PageRect {
                    x0: 72.0,
                    y0: 100.0,
                    x1: 300.0,
                    y1: 160.0,
                },
            ),
            Style::default(),
            "tester",
        );
        text_box.contents = "Initial text in PDF A".to_owned();
        let target = Target {
            page: 0,
            id: text_box.id.clone(),
        };
        doc_a
            .apply(&Operation::new(
                "Text box",
                vec![Change::CreateAnnotation(text_box)],
            ))
            .expect("create text box on doc_a");
        doc_a.save().expect("save doc_a");
        drop(doc_a);

        *TEST_INPUT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("test input lock") = Some((pdf_a.clone(), pdf_b.clone(), target.clone()));

        #[nsh_core::prelude::component]
        fn Probe() -> impl IntoElement {
            let (pdf_a, pdf_b, target) = TEST_INPUT
                .get()
                .expect("test input initialized")
                .lock()
                .expect("test input lock")
                .clone()
                .expect("test input set");
            let pages = crate::goto::PageState::new();
            let live = crate::settings::Live::new();
            let recent = crate::recent::RecentState::new();
            let tabs =
                crate::tabs::TabState::new(crate::tabs::Tabs::default(), pages, live, recent);
            let revision = signal(0u64);
            let editing = crate::editing::Editing::new(tabs, revision);
            let annotate = AnnotateState::new(editing, live);

            tabs.open_at(pdf_a.clone(), 0);
            assert_eq!(
                untracked(|| tabs.shown_path()).as_deref(),
                Some(pdf_a.as_path())
            );
            annotate.open_note(&target);
            assert!(
                untracked(|| annotate.noting.get())
                    .is_some_and(|n| n.target == target && n.doc_path == pdf_a),
                "opening text box on PDF A must bind Noting to PDF A"
            );

            // User edits text in the Inspector while viewing PDF A, then opens/switches to PDF B.
            annotate.draft.set("Updated draft for PDF A".to_owned());
            annotate.selected.set(vec![target.clone()]);
            tabs.open_at(pdf_b.clone(), 0);
            assert_eq!(
                untracked(|| tabs.shown_path()).as_deref(),
                Some(pdf_b.as_path())
            );

            let status = signal(String::from("pending"));
            let owner = Owner::current();
            owner.run(|| {
                spawn(async move {
                    next_frame().await;
                    let noting_none = untracked(|| annotate.noting.get()).is_none();
                    let draft_empty = untracked(|| annotate.draft.get()).is_empty();
                    let selected_empty = untracked(|| annotate.selected.get()).is_empty();
                    let a_contents = annotate
                        .annotation_in(&pdf_a, &target)
                        .map(|a| a.contents)
                        .unwrap_or_default();
                    let b_count = editing
                        .document_at(&pdf_b)
                        .and_then(|d| d.mupdf().ok())
                        .and_then(|m| page_annotations(&m.lock().unwrap(), 0).ok())
                        .map_or(usize::MAX, |list| list.len());
                    status.set(format!(
                        "ok noting_none={noting_none} draft_empty={draft_empty} selected_empty={selected_empty} a={a_contents} b_count={b_count}"
                    ));
                });
            });
            view().child(text(move || status.get()))
        }

        let root = nsh_core::element::Root::of::<Probe>().translations(crate::l10n::translations());
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport =
            nsh_core::geometry::size(nsh_core::geometry::px(400.0), nsh_core::geometry::px(120.0));
        let mut app = nsh_testing::Headless::start(config).expect("headless runtime starts");
        app.wait_for_within(
            "text:ok noting_none=true draft_empty=true selected_empty=true a=Updated draft for PDF A b_count=0",
            Duration::from_secs(5),
        )
        .expect("tab switch must clear Inspector state and flush draft to PDF A without touching PDF B");
        drop(app);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
