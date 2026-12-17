//! Atelier Pen Studio Rack and Write-mode instrument strip (H.7).
//!
//! Persists the user's saved pens under `[ink]` in `settings.toml` together with global nib width
//! bounds (`ink_nib_min_pt` / `ink_nib_max_pt`) and Write-mode shape options (`lock_drawing_mode`,
//! `snap_to_grid`, `auto_shapes`). Provides the horizontal Atelier toolbar strip (Studio Eraser,
//! live-recoloring Atelier pen slots with portal customization popovers, Optical Laser Pointer,
//! `+ Add` instrument picker, Panning Hand, Ruler, Shapes & Coordinate Graphs gallery, Automatic
//! Shapes toggle, Ink to Text, and Ink to Math) as well as the modal Edit Pen dialog.

use ecclesia_features::annotate::colors::hex;
use ecclesia_features::annotate::shapes;
use ecclesia_features::ink::favorites::{
    ABSOLUTE_SIZE_BOUNDS, Favorite, Favorites, ImportError, Response, clamp_size,
    sanitize_size_bounds,
};
use ecclesia_ink::pens::{DEFAULT_SIZE, INK, InkEffect, PenKind};
use nsh_base::{
    OpenChangeReason, PopoverEvent, TooltipElement, button, context_menu, input, popover, theme,
    toggle, tooltip,
};
use nsh_core::JsonValue;
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;

use super::AnnotateState;
use super::pen_icons::{
    AddMenuIcon, COMPACT_PEN_ASPECT, PenIconLength, PenIconStyle, ShapeMenuIcon,
    add_menu_icon_element, effect_swatch_data_uri, eraser_icon_element, laser_icon_element,
    pen_icon_element, shape_icon_element,
};
use super::selection_popup::{picker_icon_glyph, selected_picker_icon};
use crate::bookmarks::caption;
use crate::color_picker_ui::{FullPickerConfig, hsla_from_rgb24, nsh_full_picker, rgb24_from_hsla};
use crate::commands::{self, CommandId};
use crate::editing::show_message;
use crate::list_dialog::{card, list_dialog};
use crate::outline::menu_entry;
use crate::scroll_bar::popup_scroll;
use crate::settings::{Live, Settings, write_atomically};
use crate::settings_window::{segment_of, segmented};
use crate::shell::app_menu::{check_mark, dropdown_arrow};
use crate::tabs::{Tone, action_button};
use crate::toolbar_icons::{bar_tooltip, toolbar_icon_size, with_tooltip};

/// The settings key the saved pen rack lives under.
const KEY: &str = "ink";

/// `settings.toml` key for the global minimum pen nib width in points.
pub(crate) const INK_NIB_MIN_PT: &str = "ink_nib_min_pt";

/// `settings.toml` key for the global maximum pen nib width in points.
pub(crate) const INK_NIB_MAX_PT: &str = "ink_nib_max_pt";

/// Default global minimum pen nib width, in points.
pub(crate) const DEFAULT_NIB_MIN_PT: f64 = 0.25;

/// Default global maximum pen nib width, in points.
pub(crate) const DEFAULT_NIB_MAX_PT: f64 = 36.0;

/// `settings.toml` key keeping the selected shape tool armed after each completed shape.
pub(crate) const LOCK_DRAWING_MODE: &str = "lock_drawing_mode";

/// `settings.toml` key snapping drawn shapes and coordinate graphs to the page alignment grid.
pub(crate) const SNAP_TO_GRID: &str = "snap_to_grid";

/// `settings.toml` key automatically recognizing hand-drawn ink strokes into geometric shapes.
pub(crate) const AUTO_SHAPES: &str = "auto_shapes";

/// Tolerance within which a configured nib bound is treated as matching its default value.
const BOUND_DEFAULT_EPS: f64 = 1e-4;

/// Default optical red color (`#DC2626`) used for the Write-mode laser pointer barrel and beam.
const LASER_COLOR_RED: u32 = 0xdc2626;

/// Width in points of the Customize Pen Slot portal popover.
const CUSTOMIZE_POPOVER_WIDTH: f32 = 316.0;

/// Maximum scrollable height in points of the Customize Pen Slot portal popover.
const CUSTOMIZE_POPOVER_MAX_H: f32 = 560.0;

/// Default quick thickness dot stops, clamped to active global nib bounds.
const DEFAULT_QUICK_SIZES: [f32; 5] = [0.5, 1.2, 2.4, 4.5, 8.0];

/// Curated 16-color Classic Studio ink palette arranged as two rows of eight swatches.
const STUDIO_SWATCHES: [u32; 16] = [
    0x0f172a, 0x475569, 0x1e40af, 0x2563eb, 0x0284c7, 0x059669, 0x16a34a, 0x7c3aed, 0xdc2626,
    0xe11d48, 0xdb2777, 0xea580c, 0xd97706, 0xfacc15, 0x92400e, 0xffffff,
];

/// Instrument ordering shown inside the `+ Add` portal popover.
const ADD_PEN_ITEMS: [(PenKind, AddMenuIcon); 7] = [
    (PenKind::Ballpoint, AddMenuIcon::Ballpoint),
    (PenKind::Highlighter, AddMenuIcon::Highlighter),
    (PenKind::Fountain, AddMenuIcon::Fountain),
    (PenKind::Calligraphy, AddMenuIcon::Calligraphy),
    (PenKind::Brush, AddMenuIcon::Brush),
    (PenKind::Marker, AddMenuIcon::Marker),
    (PenKind::Pencil, AddMenuIcon::Pencil),
];

/// Which Write-mode Atelier portal popover is currently open, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePopover {
    /// Customize Pen Slot popover anchored to saved pen slot `index`.
    Customize(usize),
    /// `+ Add` instrument picker popover.
    Add,
    /// Shapes and Coordinate Graphs gallery popover.
    Shapes,
}

/// Scaled dimensions for the Write-mode Atelier studio rack derived from `toolbar_icon_size`.
#[derive(Debug, Clone, Copy)]
struct SlotMetrics {
    slot_w: f32,
    slot_h: f32,
    pen_w: f32,
    pen_h: f32,
    tool_side: f32,
    glyph_px: f32,
}

impl SlotMetrics {
    /// Computes compact docked pen slot and ribbon button dimensions from `icon_px` so the
    /// upper-cropped pens match the standard uniform toolbar button height cleanly.
    fn from_icon_px(icon_px: f32) -> Self {
        let tool_side = (icon_px + 10.0).clamp(28.0, 42.0);
        let slot_h = tool_side;
        let pen_h = (slot_h - 4.0).clamp(24.0, 38.0);
        let pen_w = (pen_h * COMPACT_PEN_ASPECT).round().clamp(22.0, 35.0);
        let slot_w = (pen_w + 4.0).clamp(26.0, 39.0);
        let glyph_px = (icon_px - 4.0).clamp(15.0, 26.0);
        Self {
            slot_w,
            slot_h,
            pen_w,
            pen_h,
            tool_side,
            glyph_px,
        }
    }

    /// Horizontal drag distance in points needed to shift a pen slot by one place.
    fn drag_stride(self) -> f32 {
        self.slot_w + 4.0
    }
}

/// Label source for an entry in the Shapes & Coordinate Graphs gallery.
#[derive(Clone, Copy)]
enum ShapeLabel {
    /// Reuses an existing command's localized label.
    Command(CommandId),
    /// Looks up a localization key directly via `t!`.
    Key(&'static str),
}

impl ShapeLabel {
    /// Resolves this label in the active UI language.
    fn resolve(self) -> String {
        match self {
            Self::Command(id) => commands::label(id),
            Self::Key(key) => t!(key),
        }
    }
}

/// One entry in the Shapes & Coordinate Graphs gallery popover.
#[derive(Clone, Copy)]
struct ShapeGalleryEntry {
    kind: shapes::Kind,
    icon: ShapeMenuIcon,
    label: ShapeLabel,
}

/// Section 1 of the Shapes gallery: 6 straight and elbow line connectors.
const LINE_SHAPES: [ShapeGalleryEntry; 6] = [
    ShapeGalleryEntry {
        kind: shapes::Kind::Line,
        icon: ShapeMenuIcon::Line,
        label: ShapeLabel::Command(CommandId::Line),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::Arrow,
        icon: ShapeMenuIcon::Arrow,
        label: ShapeLabel::Command(CommandId::Arrow),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::DoubleArrow,
        icon: ShapeMenuIcon::DoubleArrow,
        label: ShapeLabel::Key("shape.double_arrow"),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::ElbowLine,
        icon: ShapeMenuIcon::ElbowLine,
        label: ShapeLabel::Key("shape.elbow_line"),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::ElbowArrow,
        icon: ShapeMenuIcon::ElbowArrow,
        label: ShapeLabel::Key("shape.elbow_arrow"),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::ElbowDoubleArrow,
        icon: ShapeMenuIcon::ElbowDoubleArrow,
        label: ShapeLabel::Key("shape.elbow_double_arrow"),
    },
];

/// Section 2 of the Shapes gallery: 5 geometric shapes.
const BASIC_SHAPES: [ShapeGalleryEntry; 5] = [
    ShapeGalleryEntry {
        kind: shapes::Kind::Rectangle,
        icon: ShapeMenuIcon::Rectangle,
        label: ShapeLabel::Command(CommandId::Rectangle),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::Ellipse,
        icon: ShapeMenuIcon::Ellipse,
        label: ShapeLabel::Command(CommandId::Ellipse),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::Parallelogram,
        icon: ShapeMenuIcon::Parallelogram,
        label: ShapeLabel::Key("shape.parallelogram"),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::Triangle,
        icon: ShapeMenuIcon::Triangle,
        label: ShapeLabel::Key("shape.triangle"),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::Diamond,
        icon: ShapeMenuIcon::Diamond,
        label: ShapeLabel::Key("shape.diamond"),
    },
];

/// Section 3 of the Shapes gallery: 3 coordinate axis graphs.
const GRAPH_SHAPES: [ShapeGalleryEntry; 3] = [
    ShapeGalleryEntry {
        kind: shapes::Kind::Graph2DQuad1,
        icon: ShapeMenuIcon::Graph2DQuad1,
        label: ShapeLabel::Key("shape.graph_2d_quad1"),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::Graph2DQuad4,
        icon: ShapeMenuIcon::Graph2DQuad4,
        label: ShapeLabel::Key("shape.graph_2d_quad4"),
    },
    ShapeGalleryEntry {
        kind: shapes::Kind::Graph3D,
        icon: ShapeMenuIcon::Graph3D,
        label: ShapeLabel::Key("shape.graph_3d"),
    },
];

fn read(settings: &Settings) -> Favorites {
    settings
        .value(KEY)
        .and_then(|value| serde_json::to_value(value).ok())
        .map(|json| Favorites::from_json(&json))
        .unwrap_or_default()
}

fn write(settings: &mut Settings, favorites: &Favorites) {
    let value = (*favorites != Favorites::default())
        .then(|| toml::Value::try_from(favorites.to_json()).ok())
        .flatten();
    settings.set_value(KEY, value);
}

/// Reads and sanitizes the global `(min, max)` pen nib width bounds from `settings`.
#[must_use]
pub(crate) fn nib_size_bounds_from_settings(settings: &Settings) -> (f32, f32) {
    let min = settings
        .number(INK_NIB_MIN_PT)
        .filter(|value| value.is_finite())
        .unwrap_or(DEFAULT_NIB_MIN_PT);
    let max = settings
        .number(INK_NIB_MAX_PT)
        .filter(|value| value.is_finite())
        .unwrap_or(DEFAULT_NIB_MAX_PT);
    sanitize_size_bounds(min as f32, max as f32)
}

/// Reactively reads the global `(min, max)` pen nib width bounds from `live` settings.
#[must_use]
pub(crate) fn nib_size_bounds(live: Live) -> (f32, f32) {
    live.read(nib_size_bounds_from_settings)
}

/// Pure settings update backing [`set_nib_min_pt`], clamping all saved pens into the new range.
fn apply_nib_min_pt(settings: &mut Settings, min_pt: f64) {
    let abs_lo = f64::from(ABSOLUTE_SIZE_BOUNDS.0);
    let abs_hi = f64::from(ABSOLUTE_SIZE_BOUNDS.1);
    let lo = if min_pt.is_finite() {
        min_pt
    } else {
        DEFAULT_NIB_MIN_PT
    }
    .clamp(abs_lo, abs_hi);
    let current_max = settings
        .number(INK_NIB_MAX_PT)
        .filter(|value| value.is_finite())
        .unwrap_or(DEFAULT_NIB_MAX_PT)
        .clamp(abs_lo, abs_hi);
    let hi = if lo > current_max {
        settings.set_number(
            INK_NIB_MAX_PT,
            ((lo - DEFAULT_NIB_MAX_PT).abs() >= BOUND_DEFAULT_EPS).then_some(lo),
        );
        lo
    } else {
        current_max
    };
    settings.set_number(
        INK_NIB_MIN_PT,
        ((lo - DEFAULT_NIB_MIN_PT).abs() >= BOUND_DEFAULT_EPS).then_some(lo),
    );
    let bounds = sanitize_size_bounds(lo as f32, hi as f32);
    let mut bar = read(settings);
    bar.clamp_all_sizes(bounds);
    write(settings, &bar);
}

/// Pure settings update backing [`set_nib_max_pt`], clamping all saved pens into the new range.
fn apply_nib_max_pt(settings: &mut Settings, max_pt: f64) {
    let abs_lo = f64::from(ABSOLUTE_SIZE_BOUNDS.0);
    let abs_hi = f64::from(ABSOLUTE_SIZE_BOUNDS.1);
    let hi = if max_pt.is_finite() {
        max_pt
    } else {
        DEFAULT_NIB_MAX_PT
    }
    .clamp(abs_lo, abs_hi);
    let current_min = settings
        .number(INK_NIB_MIN_PT)
        .filter(|value| value.is_finite())
        .unwrap_or(DEFAULT_NIB_MIN_PT)
        .clamp(abs_lo, abs_hi);
    let lo = if hi < current_min {
        settings.set_number(
            INK_NIB_MIN_PT,
            ((hi - DEFAULT_NIB_MIN_PT).abs() >= BOUND_DEFAULT_EPS).then_some(hi),
        );
        hi
    } else {
        current_min
    };
    settings.set_number(
        INK_NIB_MAX_PT,
        ((hi - DEFAULT_NIB_MAX_PT).abs() >= BOUND_DEFAULT_EPS).then_some(hi),
    );
    let bounds = sanitize_size_bounds(lo as f32, hi as f32);
    let mut bar = read(settings);
    bar.clamp_all_sizes(bounds);
    write(settings, &bar);
}

/// Persists the global minimum nib width (`min_pt`), raising the maximum if needed and clamping
/// every saved pen into the resulting range.
pub(crate) fn set_nib_min_pt(live: Live, min_pt: f64) {
    live.change(|settings| apply_nib_min_pt(settings, min_pt));
}

/// Persists the global maximum nib width (`max_pt`), lowering the minimum if needed and clamping
/// every saved pen into the resulting range.
pub(crate) fn set_nib_max_pt(live: Live, max_pt: f64) {
    live.change(|settings| apply_nib_max_pt(settings, max_pt));
}

/// Resets the saved pen rack to the curated 7-pen Atelier default clamped to active global bounds.
pub(crate) fn reset_default_rack(live: Live) {
    live.change(|settings| {
        let bounds = nib_size_bounds_from_settings(settings);
        let mut bar = Favorites::default();
        bar.clamp_all_sizes(bounds);
        write(settings, &bar);
    });
}

/// Parses a user-entered nib size (accepting an optional trailing `pt` unit) and clamps it to `bounds`.
#[must_use]
fn parse_nib_size_input(raw: &str, bounds: (f32, f32)) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let numeric = trimmed
        .strip_suffix("pt")
        .or_else(|| trimmed.strip_suffix("PT"))
        .or_else(|| trimmed.strip_suffix("Pt"))
        .or_else(|| trimmed.strip_suffix("pT"))
        .unwrap_or(trimmed)
        .trim();
    let value: f32 = numeric.parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some(clamp_size(value, bounds))
}

/// Formats a nib width in points with up to two decimals and no trailing zeroes.
#[must_use]
fn format_pt(value: f32) -> String {
    let safe = if value.is_finite() {
        value
    } else {
        DEFAULT_SIZE
    };
    let rounded = (safe * 100.0).round() / 100.0;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    let text = format!("{normalized:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Computes up to five quick-select nib thickness presets strictly inside `bounds`.
#[must_use]
fn quick_thickness_presets(bounds: (f32, f32)) -> Vec<f32> {
    let (lo, hi) = sanitize_size_bounds(bounds.0, bounds.1);
    let mut presets: Vec<f32> = Vec::with_capacity(DEFAULT_QUICK_SIZES.len());
    for size in DEFAULT_QUICK_SIZES {
        let clamped = clamp_size(size, (lo, hi));
        if presets
            .last()
            .is_none_or(|prev| (clamped - *prev).abs() > 1e-3)
        {
            presets.push(clamped);
        }
    }
    if presets.len() < 3 && (hi - lo) > 0.05 {
        presets.clear();
        for step in 0..5_usize {
            let fraction = step as f32 / 4.0;
            let raw = lo + (hi - lo) * fraction;
            let rounded = ((raw * 100.0).round() / 100.0).clamp(lo, hi);
            if presets
                .last()
                .is_none_or(|prev| (rounded - *prev).abs() > 1e-3)
            {
                presets.push(rounded);
            }
        }
    }
    presets
}

/// Returns the step increment in points used by the `-` and `+` nib size stepper buttons.
#[must_use]
fn nib_step_for(current: f32, direction: f32) -> f32 {
    let ascending = direction > 0.0;
    if (ascending && current < 2.0) || (!ascending && current <= 2.0) {
        0.25
    } else if (ascending && current < 8.0) || (!ascending && current <= 8.0) {
        0.5
    } else if (ascending && current < 24.0) || (!ascending && current <= 24.0) {
        1.0
    } else {
        2.0
    }
}

/// Maps a [`PenKind`] to its duo-tone horizontal nib [`AddMenuIcon`].
#[must_use]
const fn add_icon_for_kind(kind: PenKind) -> AddMenuIcon {
    match kind {
        PenKind::Ballpoint => AddMenuIcon::Ballpoint,
        PenKind::Highlighter => AddMenuIcon::Highlighter,
        PenKind::Fountain => AddMenuIcon::Fountain,
        PenKind::Calligraphy => AddMenuIcon::Calligraphy,
        PenKind::Brush => AddMenuIcon::Brush,
        PenKind::Marker => AddMenuIcon::Marker,
        PenKind::Pencil => AddMenuIcon::Pencil,
    }
}

/// Returns the localization key naming `effect` in tooltips and screen readers.
#[must_use]
const fn effect_label_key(effect: InkEffect) -> &'static str {
    match effect {
        InkEffect::Solid => "favorites.solid_colors",
        InkEffect::CosmicNebula => "favorites.effect.cosmic_nebula",
        InkEffect::PrismaticAurora => "favorites.effect.prismatic_aurora",
        InkEffect::MoltenLava => "favorites.effect.molten_lava",
        InkEffect::DeepOcean => "favorites.effect.deep_ocean",
        InkEffect::BrushedGold => "favorites.effect.brushed_gold",
        InkEffect::SatinRoseGold => "favorites.effect.satin_rose_gold",
    }
}

/// The saved pen rack as currently stored in settings (tracked).
#[must_use]
pub(crate) fn favorites(live: Live) -> Favorites {
    live.read(read)
}

/// Mutates the saved pen rack via `f` and persists it to `settings.toml`.
pub(super) fn change(live: Live, f: impl FnOnce(&mut Favorites)) {
    live.change(|settings| {
        let mut bar = read(settings);
        f(&mut bar);
        write(settings, &bar);
    });
}

/// Updates saved pen `index` via `edit`, clamping its width into active global nib bounds and
/// skipping persistence if nothing changed.
fn update_slot(live: Live, index: usize, edit: impl FnOnce(&mut Favorite)) {
    let current = untracked(|| favorites(live));
    let Some(before) = current.pens().get(index).copied() else {
        return;
    };
    let mut next = before;
    edit(&mut next);
    let bounds = untracked(|| nib_size_bounds(live));
    next.size = clamp_size(next.size, bounds);
    if next == before {
        return;
    }
    live.change(|settings| {
        let live_bounds = nib_size_bounds_from_settings(settings);
        let mut bar = read(settings);
        bar.set_with_bounds(index, next, live_bounds);
        bar.choose(index);
        write(settings, &bar);
    });
}

/// Gives the pen currently in hand a solid `0xRRGGBB` colour (used by Eyedropper & Palettes, H.17/H.18).
pub(super) fn set_pen_color(live: Live, color: u32) {
    live.change(|settings| {
        let bounds = nib_size_bounds_from_settings(settings);
        let mut bar = read(settings);
        let mut pen = bar.in_hand();
        pen.color = color & 0x00ff_ffff;
        pen.effect = InkEffect::Solid;
        let index = bar.chosen();
        bar.set_with_bounds(index, pen, bounds);
        write(settings, &bar);
    });
}

impl AnnotateState {
    /// The canvas's `pen` prop, the pen in hand: `{kind, size, color, pressure, effect}` (H.2, H.7).
    pub(crate) fn pen_prop(self) -> JsonValue {
        let pen = favorites(self.live).in_hand();
        serde_json::json!({
            "kind": pen.kind.to_string(),
            "size": pen.size,
            "color": format!("#{:06x}", pen.color),
            "pressure": pen.response.exponent(),
            "effect": pen.effect.name(),
        })
    }

    /// The canvas's `fingerDraws` prop (H.8): whether a finger that isn't a resting hand draws ink.
    pub(crate) fn finger_draws_prop(self) -> JsonValue {
        JsonValue::from(
            self.live
                .read(|s| s.flag(crate::modes::FINGER_DRAWS).unwrap_or(false)),
        )
    }

    /// The pen in hand's kind (H.2's toolbar shows it pressed).
    pub(super) fn kind_in_hand(self) -> PenKind {
        favorites(self.live).in_hand().kind
    }

    /// Takes the first saved pen of `kind` in hand, saving one as it comes when there is none (H.2's commands),
    /// or disarms the pen when `kind` is already armed.
    pub(crate) fn choose_pen(self, kind: PenKind) {
        if untracked(|| self.is_on(CommandId::Pen(kind))) {
            self.pen_armed.set(false);
        } else {
            self.live.change(|settings| {
                let bounds = nib_size_bounds_from_settings(settings);
                let mut bar = read(settings);
                if bar.choose_kind(kind) {
                    bar.clamp_all_sizes(bounds);
                }
                write(settings, &bar);
            });
            self.arm_pen();
        }
    }

    /// Takes saved pen `index` in hand and arms it, clearing conflicting pointer tools.
    pub(super) fn choose_favorite(self, index: usize) {
        change(self.live, |bar| bar.choose(index));
        self.arm_pen();
    }

    /// Saves the pen in hand again at the end of the bar clamped to active global bounds, and opens it to edit.
    pub(crate) fn save_pen(self) {
        let mut added = None;
        self.live.change(|settings| {
            let bounds = nib_size_bounds_from_settings(settings);
            let mut bar = read(settings);
            added = bar.add_with_bounds(bar.in_hand(), bounds);
            write(settings, &bar);
        });
        match added {
            Some(index) => self.editing_pen.set(Some(index)),
            None => show_message(t!("favorites.full"), t!("favorites.full_detail")),
        }
    }

    /// Removes the pen in hand from the bar; the last one stays.
    pub(crate) fn remove_pen(self) {
        change(self.live, |bar| bar.remove(bar.chosen()));
    }

    /// Opens the pen in hand to edit in the modal pen editor dialog.
    pub(crate) fn edit_pen(self) {
        self.editing_pen.set(Some(favorites(self.live).chosen()));
    }

    /// Asks where to save the bar, and writes it there as JSON.
    pub(crate) fn export_pens(self) {
        let text = favorites(self.live).export();
        let dialog = SaveDialog::new()
            .file_name("EcclesiaPDF pens.json".to_owned())
            .filter(FileFilter::new(t!("favorites.filter"), ["json"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            if let Err(err) = write_atomically(&path, text) {
                log::warn!("favorites: export: {err}");
                show_message(t!("favorites.export_failed"), err.to_string());
            }
        });
    }

    /// Asks for a file of pens and replaces the bar with them, clamped to active global nib bounds.
    pub(crate) fn import_pens(self) {
        let live = self.live;
        let dialog = OpenDialog::files()
            .title(t!("favorites.pick"))
            .filter(FileFilter::new(t!("favorites.filter"), ["json"]));
        let answer = pick_paths(dialog);
        spawn(async move {
            let Some(path) = answer
                .await
                .ok()
                .flatten()
                .and_then(|p| p.into_iter().next())
            else {
                return;
            };
            let loaded = std::fs::read_to_string(&path)
                .map_err(|err| err.to_string())
                .and_then(|text| Favorites::import(&text).map_err(|err| import_problem(&err)));
            match loaded {
                Ok(mut bar) => live.change(|settings| {
                    let bounds = nib_size_bounds_from_settings(settings);
                    bar.clamp_all_sizes(bounds);
                    write(settings, &bar);
                }),
                Err(problem) => show_message(t!("favorites.import_failed"), problem),
            }
        });
    }
}

/// Why an import failed, in the reader's words.
fn import_problem(err: &ImportError) -> String {
    match err {
        ImportError::NotJson | ImportError::NotPens => t!("favorites.not_pens"),
        ImportError::Newer(_) => t!("favorites.newer"),
        ImportError::Empty => t!("favorites.empty"),
    }
}

/// A pen's accessible description: kind, color or effect finish, and nib size in points.
fn describe(pen: Favorite) -> String {
    let finish = if pen.effect.is_effect() {
        t!(effect_label_key(pen.effect))
    } else {
        hex(pen.color)
    };
    t!(
        "favorites.pen",
        kind = commands::label(CommandId::Pen(pen.kind)),
        color = finish,
        size = format_pt(pen.size)
    )
}

/// Builds a reactive bottom-placed hover tooltip whose label stays fresh without rebuilding its trigger.
fn live_bar_tooltip(label: impl Fn() -> String + 'static) -> TooltipElement {
    tooltip()
        .placement(Placement::Bottom)
        .delay(250.0)
        .offset(px(6.0))
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_md()
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        )
}

/// Renders the horizontal Atelier Write-mode studio strip: Studio Eraser, customizable Atelier
/// pen slots, Optical Laser Pointer, `+ Add` instrument picker, Panning Hand, Ruler, Shapes &
/// Coordinate Graphs gallery, Automatic Shapes, Ink to Text, and Ink to Math.
#[must_use]
pub(crate) fn favorites_bar(
    state: AnnotateState,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let active_popover: Signal<Option<ActivePopover>> = signal(None);

    effect(move || {
        let open = active_popover.get().is_some();
        untracked(|| state.set_pen_popover_open(open));
    });
    effect(move || {
        let count = favorites(state.live).pens().len();
        if let Some(ActivePopover::Customize(idx)) = untracked(|| active_popover.get())
            && idx >= count
        {
            active_popover.set(None);
        }
    });
    cleanup(move || state.set_pen_popover_open(false));

    // Only rebuild the toolbar strip when slot count, pen icon style, or toolbar icon size changes.
    // Switching active pen, eraser, laser, pan, ruler, shapes, or dragging the color picker inside an
    // open Customize popover never tears down the rack or the popover.
    let rack_layout = computed(move || {
        let pen_count = favorites(state.live).pens().len();
        let pen_style = PenIconStyle::from_live(state.live);
        let icon_px = toolbar_icon_size(state.live);
        (pen_count, pen_style, icon_px.to_bits())
    });

    dynamic(move || {
        let (pen_count, pen_style, icon_bits) = rack_layout.get();
        let icon_px = f32::from_bits(icon_bits);
        let metrics = SlotMetrics::from_icon_px(icon_px);
        untracked(move || {
            let mut row = view()
                .flex_row()
                .items_center()
                .gap(px(3.0))
                .child(eraser_slot(state, pen_style, metrics));

            for index in 0..pen_count {
                row = row.child(pen_slot(state, index, pen_style, metrics, active_popover));
            }

            row.child(laser_slot(state, pen_style, metrics))
                .child(add_pen_popover(state, metrics, active_popover))
                .child(ribbon_divider(metrics))
                .child(studio_toggle_button(
                    ShapeMenuIcon::PanningHand,
                    metrics,
                    t!("favorites.panning_hand"),
                    t!("favorites.panning_hand_tooltip"),
                    move || state.is_panning_hand(),
                    move || state.disarm_for_pan(),
                ))
                .child(studio_toggle_button(
                    ShapeMenuIcon::Ruler,
                    metrics,
                    t!("command.ruler"),
                    commands::label_with_shortcut(CommandId::Ruler),
                    move || state.is_ruler_on(),
                    move || run(CommandId::Ruler),
                ))
                .child(shapes_popover(state, metrics, active_popover))
                .child(studio_toggle_button(
                    ShapeMenuIcon::AutoShapes,
                    metrics,
                    t!("favorites.auto_shapes"),
                    t!("favorites.auto_shapes_tooltip"),
                    move || state.auto_shapes(),
                    move || state.toggle_auto_shapes(),
                ))
                .child(studio_action_button(
                    ShapeMenuIcon::InkToText,
                    metrics,
                    t!("favorites.ink_to_text"),
                    t!("favorites.ink_to_text"),
                    move || run(CommandId::HandwritingToText),
                ))
                .child(studio_action_button(
                    ShapeMenuIcon::InkToMath,
                    metrics,
                    t!("favorites.ink_to_math"),
                    t!("favorites.ink_to_math"),
                    move || run(CommandId::MathToLatex),
                ))
                .into_element()
        })
    })
}

/// Thin vertical divider separating the Atelier pen rack from the studio mode and shape controls.
fn ribbon_divider(metrics: SlotMetrics) -> View {
    view()
        .w(px(1.0))
        .h(px((metrics.tool_side - 8.0).max(18.0)))
        .mx(px(3.0))
        .flex_shrink_0()
        .bg(move || theme().border)
}

/// Studio Eraser slot at the leading edge of the Atelier rack.
fn eraser_slot(state: AnnotateState, pen_style: PenIconStyle, metrics: SlotMetrics) -> View {
    let active = computed(move || state.is_eraser_on());
    let btn = toggle()
        .pressed(move || active.get())
        .accessibility_label(t!("favorites.eraser_tooltip"))
        .on_change(move |_: &bool| state.toggle_default_eraser())
        .cursor(Cursor::Pointer)
        .w(px(metrics.slot_w))
        .h(px(metrics.slot_h))
        .rounded(px(8.0))
        .items_center()
        .justify_start()
        .pt(px(1.0))
        .border_1()
        .border_color(move || {
            if active.get() {
                theme().primary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .bg(move || {
            if active.get() {
                theme().primary.opacity(0.12)
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(eraser_icon_element(
            pen_style,
            PenIconLength::Compact,
            metrics.pen_w,
            metrics.pen_h,
        ));
    with_tooltip(t!("favorites.eraser_tooltip"), btn)
}

/// Optical Laser Pointer slot following the Atelier pen slots.
fn laser_slot(state: AnnotateState, pen_style: PenIconStyle, metrics: SlotMetrics) -> View {
    let active = computed(move || state.is_write_laser());
    let btn = toggle()
        .pressed(move || active.get())
        .accessibility_label(t!("favorites.add_laser"))
        .on_change(move |_: &bool| state.toggle_write_laser())
        .cursor(Cursor::Pointer)
        .w(px(metrics.slot_w))
        .h(px(metrics.slot_h))
        .rounded(px(8.0))
        .items_center()
        .justify_start()
        .pt(px(1.0))
        .border_1()
        .border_color(move || {
            if active.get() {
                theme().primary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .bg(move || {
            if active.get() {
                theme().primary.opacity(0.12)
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(laser_icon_element(
            pen_style,
            LASER_COLOR_RED,
            PenIconLength::Compact,
            metrics.pen_w,
            metrics.pen_h,
        ));
    with_tooltip(t!("favorites.laser_tooltip"), btn)
}

/// One Atelier pen slot: live-tinted vertical pen icon, subtle customize chevron badge, drag to
/// reorder, right-click menu, and anchored portal Customize Pen Slot popover.
fn pen_slot(
    state: AnnotateState,
    index: usize,
    pen_style: PenIconStyle,
    metrics: SlotMetrics,
    active_popover: Signal<Option<ActivePopover>>,
) -> impl IntoElement {
    let offset = animated_value(0.0);
    let stride = metrics.drag_stride();
    let is_active =
        computed(move || state.is_pen_armed() && favorites(state.live).chosen() == index);
    let is_open = computed(move || active_popover.get() == Some(ActivePopover::Customize(index)));

    // Subscribed only to this single slot's visual properties so editing its color or effect
    // re-renders only this pen's SVG without remounting the open popover or other slots.
    let pen_visual = computed(move || {
        favorites(state.live)
            .pens()
            .get(index)
            .copied()
            .map(|pen| (pen.kind, pen.color, pen.effect))
    });

    let slot_label = move || {
        favorites(state.live)
            .pens()
            .get(index)
            .copied()
            .map_or_else(|| t!("favorites.title"), describe)
    };

    let pen_icon = dynamic(move || {
        let (kind, color, effect) =
            pen_visual
                .get()
                .unwrap_or((PenKind::Fountain, INK, InkEffect::Solid));
        pen_icon_element(
            pen_style,
            kind,
            color,
            effect,
            PenIconLength::Compact,
            metrics.pen_w,
            metrics.pen_h,
        )
    });

    let trigger = button()
        .selected(move || is_active.get())
        .accessibility_label(move || Some(SharedString::from(slot_label())))
        .cursor(Cursor::Pointer)
        .w(px(metrics.slot_w))
        .h(px(metrics.slot_h))
        .rounded(px(8.0))
        .items_center()
        .justify_start()
        .pt(px(1.0))
        .border_1()
        .border_color(move || {
            if is_active.get() || is_open.get() {
                theme().primary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .bg(move || {
            if is_active.get() || is_open.get() {
                theme().primary.opacity(0.12)
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(pen_icon);

    let customize_popover = popover()
        .open(move || Some(is_open.get()))
        .on_open_change(move |ev: &PopoverEvent| {
            if let &PopoverEvent::OpenChange(next, reason) = ev {
                if next {
                    if reason == OpenChangeReason::TriggerPress {
                        let already_active = untracked(|| {
                            state.is_pen_armed() && favorites(state.live).chosen() == index
                        });
                        if already_active {
                            active_popover.set(Some(ActivePopover::Customize(index)));
                        } else {
                            state.choose_favorite(index);
                            active_popover.set(None);
                        }
                    } else {
                        active_popover.set(Some(ActivePopover::Customize(index)));
                    }
                } else if untracked(|| active_popover.get())
                    == Some(ActivePopover::Customize(index))
                {
                    active_popover.set(None);
                }
            }
        })
        .placement(Placement::Bottom)
        .align(Align::Center)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child(customize_pen_popover_card(state, index, active_popover));

    let chevron_badge = view()
        .absolute()
        .right(px(0.0))
        .bottom(px(0.0))
        .opacity(move || {
            if is_active.get() || is_open.get() {
                0.95_f32
            } else {
                0.48_f32
            }
        })
        .pointer_events(move || {
            if is_open.get() {
                PointerEvents::None
            } else {
                PointerEvents::Auto
            }
        })
        .child(
            button()
                .accessibility_label(t!("favorites.customize_title"))
                .on_press(move || {
                    state.choose_favorite(index);
                    active_popover.set(Some(ActivePopover::Customize(index)));
                })
                .cursor(Cursor::Pointer)
                .w(px(13.0))
                .h(px(11.0))
                .rounded(px(4.0))
                .items_center()
                .justify_center()
                .bg(move || theme().background.opacity(0.82))
                .hover(|s| s.bg(move || theme().accent))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(dropdown_arrow()),
        );

    let slot = view()
        .relative()
        .flex_shrink_0()
        .tooltip(live_bar_tooltip(slot_label))
        .pan_values(Some(&offset), None)
        .bind_translate_x(&offset)
        .on_pan_end(move |event: &PanEvent| {
            let places = (event.translation.x.0 / stride).round() as isize;
            offset.set(0.0);
            if !event.cancelled && places != 0 {
                active_popover.set(None);
                let to = index.saturating_add_signed(places);
                change(state.live, |bar| bar.move_to(index, to));
            }
        })
        .child(customize_popover)
        .child(chevron_badge);

    context_menu()
        .trigger(slot)
        .popup_class(crate::shell::app_menu::MENU_POPUP_CLASS)
        .popup_style(crate::shell::app_menu::menu_popup_style(192.0, 360.0))
        .child(menu_entry(CommandId::EditPen, move || {
            active_popover.set(None);
            state.editing_pen.set(Some(index));
        }))
        .child(menu_entry(CommandId::RemovePen, move || {
            active_popover.set(None);
            change(state.live, |bar| bar.remove(index));
        }))
}

/// `+ Add` portal popover listing all 7 Atelier pen kinds plus the optical laser pointer.
fn add_pen_popover(
    state: AnnotateState,
    metrics: SlotMetrics,
    active_popover: Signal<Option<ActivePopover>>,
) -> View {
    let is_open = computed(move || active_popover.get() == Some(ActivePopover::Add));

    let trigger = button()
        .selected(move || is_open.get())
        .accessibility_label(t!("favorites.add_tool"))
        .cursor(Cursor::Pointer)
        .h(px(metrics.tool_side))
        .px(px(7.0))
        .rounded(px(8.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(3.0))
        .border_1()
        .border_color(move || {
            if is_open.get() {
                theme().primary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .bg(move || {
            if is_open.get() {
                theme().primary.opacity(0.12)
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text("+")
                .text_size(px((metrics.glyph_px - 2.0).clamp(15.0, 20.0)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        )
        .child(dropdown_arrow());

    let mut menu = view()
        .w(px(224.0))
        .p(px(6.0))
        .gap(px(2.0))
        .rounded(px(10.0))
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_lg();

    for (kind, icon) in ADD_PEN_ITEMS {
        let label = commands::label(CommandId::Pen(kind));
        menu = menu.child(
            button()
                .accessibility_label(label.clone())
                .on_press(move || add_pen_of_kind(state, kind, active_popover))
                .cursor(Cursor::Pointer)
                .w_full()
                .h(px(32.0))
                .px_2()
                .rounded(px(6.0))
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .hover(|s| s.bg(move || theme().accent))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(add_menu_icon_element(icon, 22.0, 22.0))
                .child(
                    text(label)
                        .text_size(px(13.0))
                        .text_color(move || theme().popover_foreground),
                ),
        );
    }

    menu = menu
        .child(
            view()
                .h(px(1.0))
                .w_full()
                .my(px(4.0))
                .bg(move || theme().border),
        )
        .child(
            button()
                .accessibility_label(t!("favorites.add_laser"))
                .on_press(move || {
                    active_popover.set(None);
                    state.toggle_write_laser();
                })
                .cursor(Cursor::Pointer)
                .w_full()
                .h(px(32.0))
                .px_2()
                .rounded(px(6.0))
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .hover(|s| s.bg(move || theme().accent))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(add_menu_icon_element(AddMenuIcon::Laser, 22.0, 22.0))
                .child(
                    text(move || t!("favorites.add_laser"))
                        .text_size(px(13.0))
                        .text_color(move || theme().popover_foreground),
                ),
        );

    let pop = popover()
        .open(move || Some(is_open.get()))
        .on_open_change(move |ev: &PopoverEvent| {
            if let &PopoverEvent::OpenChange(next, _) = ev {
                if next {
                    active_popover.set(Some(ActivePopover::Add));
                } else if untracked(|| active_popover.get()) == Some(ActivePopover::Add) {
                    active_popover.set(None);
                }
            }
        })
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child(menu);

    with_tooltip(t!("favorites.add_tool"), pop)
}

/// Appends a new saved pen of `kind` clamped to active global bounds, arms it, and immediately opens
/// its Customize Pen Slot popover so the user can pick color and nib size right away.
fn add_pen_of_kind(
    state: AnnotateState,
    kind: PenKind,
    active_popover: Signal<Option<ActivePopover>>,
) {
    let mut added = None;
    state.live.change(|settings| {
        let bounds = nib_size_bounds_from_settings(settings);
        let mut bar = read(settings);
        added = bar.add_with_bounds(Favorite::of(kind), bounds);
        write(settings, &bar);
    });
    match added {
        Some(new_index) => {
            state.arm_pen();
            active_popover.set(Some(ActivePopover::Customize(new_index)));
        }
        None => {
            active_popover.set(None);
            show_message(t!("favorites.full"), t!("favorites.full_detail"));
        }
    }
}

/// Theme-tinted studio mode toggle button (Panning Hand, Ruler, Automatic Shapes).
fn studio_toggle_button(
    icon: ShapeMenuIcon,
    metrics: SlotMetrics,
    a11y_label: String,
    tooltip_label: String,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + Copy + 'static,
) -> View {
    let is_active = computed(active);
    let btn = toggle()
        .pressed(move || is_active.get())
        .accessibility_label(a11y_label)
        .on_change(move |_: &bool| on_press())
        .cursor(Cursor::Pointer)
        .w(px(metrics.tool_side))
        .h(px(metrics.tool_side))
        .rounded(px(8.0))
        .items_center()
        .justify_center()
        .border_1()
        .border_color(move || {
            if is_active.get() {
                theme().primary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .bg(move || {
            if is_active.get() {
                theme().primary.opacity(0.12)
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(shape_icon_element(icon, metrics.glyph_px, move || {
            if is_active.get() {
                theme().primary
            } else {
                theme().foreground
            }
        }));
    with_tooltip(tooltip_label, btn)
}

/// Theme-tinted studio one-shot action button (Ink to Text, Ink to Math).
fn studio_action_button(
    icon: ShapeMenuIcon,
    metrics: SlotMetrics,
    a11y_label: String,
    tooltip_label: String,
    on_press: impl Fn() + Copy + 'static,
) -> View {
    let btn = button()
        .accessibility_label(a11y_label)
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .w(px(metrics.tool_side))
        .h(px(metrics.tool_side))
        .rounded(px(8.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(shape_icon_element(icon, metrics.glyph_px, move || {
            theme().foreground
        }));
    with_tooltip(tooltip_label, btn)
}

/// `Shapes` portal popover with 6 Lines, 5 Basic Shapes, 3 Graphs, Lock Drawing Mode, and Snap To Grid.
fn shapes_popover(
    state: AnnotateState,
    metrics: SlotMetrics,
    active_popover: Signal<Option<ActivePopover>>,
) -> View {
    let is_open = computed(move || active_popover.get() == Some(ActivePopover::Shapes));
    let has_active_shape = computed(move || state.active_shape().is_some());

    let trigger = button()
        .selected(move || has_active_shape.get() || is_open.get())
        .accessibility_label(t!("favorites.shapes_menu"))
        .cursor(Cursor::Pointer)
        .h(px(metrics.tool_side))
        .px(px(7.0))
        .rounded(px(8.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .border_1()
        .border_color(move || {
            if has_active_shape.get() || is_open.get() {
                theme().primary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .bg(move || {
            if has_active_shape.get() || is_open.get() {
                theme().primary.opacity(0.12)
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(shape_icon_element(
            ShapeMenuIcon::ShapesTrigger,
            metrics.glyph_px,
            move || {
                if has_active_shape.get() {
                    theme().primary
                } else {
                    theme().foreground
                }
            },
        ))
        .child(dropdown_arrow());

    let content = view()
        .w(px(268.0))
        .p(px(10.0))
        .gap(px(8.0))
        .rounded(px(10.0))
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_lg()
        .child(shape_gallery_section(
            "favorites.shapes_lines",
            &LINE_SHAPES,
            state,
            active_popover,
        ))
        .child(shape_gallery_section(
            "favorites.shapes_basic",
            &BASIC_SHAPES,
            state,
            active_popover,
        ))
        .child(shape_gallery_section(
            "favorites.shapes_graphs",
            &GRAPH_SHAPES,
            state,
            active_popover,
        ))
        .child(view().h(px(1.0)).w_full().bg(move || theme().border))
        .child(shape_option_toggle_row(
            ShapeMenuIcon::LockDrawingMode,
            "favorites.lock_drawing_mode",
            move || state.lock_drawing_mode(),
            move || state.toggle_lock_drawing_mode(),
        ))
        .child(shape_option_toggle_row(
            ShapeMenuIcon::SnapToGrid,
            "favorites.snap_to_grid",
            move || state.snap_to_grid(),
            move || state.toggle_snap_to_grid(),
        ));

    let pop = popover()
        .open(move || Some(is_open.get()))
        .on_open_change(move |ev: &PopoverEvent| {
            if let &PopoverEvent::OpenChange(next, _) = ev {
                if next {
                    active_popover.set(Some(ActivePopover::Shapes));
                } else if untracked(|| active_popover.get()) == Some(ActivePopover::Shapes) {
                    active_popover.set(None);
                }
            }
        })
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child(content);

    with_tooltip(t!("favorites.shapes_menu"), pop)
}

/// One labeled row of clickable shape or graph buttons inside the Shapes gallery popover.
fn shape_gallery_section(
    title_key: &'static str,
    entries: &[ShapeGalleryEntry],
    state: AnnotateState,
    active_popover: Signal<Option<ActivePopover>>,
) -> View {
    let row = entries.iter().copied().fold(
        view().flex_row().items_center().gap(px(4.0)),
        |row, entry| {
            let selected = computed(move || state.active_shape() == Some(entry.kind));
            let label = entry.label.resolve();
            let btn = toggle()
                .pressed(move || selected.get())
                .accessibility_label(label.clone())
                .on_change(move |_: &bool| {
                    state.place_shape(entry.kind);
                    active_popover.set(None);
                })
                .cursor(Cursor::Pointer)
                .w(px(36.0))
                .h(px(36.0))
                .rounded(px(8.0))
                .items_center()
                .justify_center()
                .border_1()
                .border_color(move || {
                    if selected.get() {
                        theme().primary
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .bg(move || {
                    if selected.get() {
                        theme().primary.opacity(0.14)
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .hover(|s| s.bg(move || theme().accent))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                .child(shape_icon_element(entry.icon, 20.0, move || {
                    if selected.get() {
                        theme().primary
                    } else {
                        theme().popover_foreground
                    }
                }));
            row.child(with_tooltip(label, btn))
        },
    );

    view().gap(px(4.0)).child(caption(title_key)).child(row)
}

/// Full-width checkmark toggle row for Lock Drawing Mode and Snap To Grid in the Shapes popover.
fn shape_option_toggle_row(
    icon: ShapeMenuIcon,
    label_key: &'static str,
    checked: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let is_checked = computed(checked);
    toggle()
        .pressed(move || is_checked.get())
        .accessibility_label(t!(label_key))
        .on_change(move |_: &bool| on_toggle())
        .cursor(Cursor::Pointer)
        .w_full()
        .h(px(32.0))
        .px_2()
        .rounded(px(6.0))
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(shape_icon_element(icon, 16.0, move || {
            if is_checked.get() {
                theme().primary
            } else {
                theme().popover_foreground
            }
        }))
        .child(
            text(move || t!(label_key))
                .flex_1()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            view()
                .w(px(16.0))
                .items_center()
                .justify_center()
                .child(when(
                    move || is_checked.get(),
                    move || check_mark(13.0, move || theme().primary),
                )),
        )
}

/// Portal card for the Customize Pen Slot popover anchored beneath pen slot `index`.
fn customize_pen_popover_card(
    state: AnnotateState,
    index: usize,
    active_popover: Signal<Option<ActivePopover>>,
) -> View {
    let live = state.live;
    let body = view()
        .w_full()
        .p(px(12.0))
        .gap(px(10.0))
        .child(pen_editor_sections(live, index))
        .child(view().h(px(1.0)).w_full().bg(move || theme().border))
        .child(popover_slot_footer(live, index, active_popover));

    view()
        .w(px(CUSTOMIZE_POPOVER_WIDTH))
        .rounded(px(12.0))
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_lg()
        .overflow_hidden()
        .child(popup_scroll(body).max_h(px(CUSTOMIZE_POPOVER_MAX_H)))
}

/// Shared body for both the Customize Pen Slot portal popover and the modal Edit Pen dialog:
/// live pen preview, direct nib size stepper, global bounds hint, 5 quick thickness dots, kind and
/// pressure selectors, 16 Classic Studio Colors, collapsible NSH full color picker, and 6 Atelier
/// Effect Inks.
fn pen_editor_sections(live: Live, index: usize) -> View {
    let custom_picker_open = signal(false);

    let slot_pen = move || favorites(live).pens().get(index).copied();
    let slot_color = move || slot_pen().map_or(INK, |pen| pen.color);

    let preview_key = computed(move || {
        let pen = favorites(live)
            .pens()
            .get(index)
            .copied()
            .unwrap_or_else(|| Favorite::of(PenKind::Fountain));
        (
            pen.kind,
            pen.color,
            pen.effect,
            PenIconStyle::from_live(live),
        )
    });

    let live_preview = view()
        .w(px(36.0))
        .h(px(44.0))
        .flex_shrink_0()
        .rounded(px(8.0))
        .bg(move || theme().muted.opacity(0.65))
        .border_1()
        .border_color(move || theme().border)
        .items_center()
        .justify_center()
        .child(dynamic(move || {
            let (kind, color, effect, style) = preview_key.get();
            pen_icon_element(style, kind, color, effect, PenIconLength::Full, 24.0, 38.0)
        }));

    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(live_preview)
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            text(move || {
                                let kind = slot_pen().map_or(PenKind::Fountain, |p| p.kind);
                                format!("{}:", commands::label(CommandId::Pen(kind)))
                            })
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().popover_foreground),
                        )
                        .child(
                            text(move || {
                                let pen =
                                    slot_pen().unwrap_or_else(|| Favorite::of(PenKind::Fountain));
                                if pen.effect.is_effect() {
                                    t!(effect_label_key(pen.effect))
                                } else {
                                    hex(pen.color)
                                }
                            })
                            .text_size(px(11.0))
                            .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        .child(nib_size_stepper(live, index));

    let bounds_hint = text(move || {
        let (min, max) = nib_size_bounds(live);
        t!(
            "favorites.nib_bounds_hint",
            min = format_pt(min),
            max = format_pt(max)
        )
    })
    .text_size(px(11.0))
    .text_color(move || theme().muted_foreground);

    let quick_dots = quick_thickness_dots(live, index);
    let kind_picker = pen_kind_switcher(live, index);
    let pressure_picker = pressure_switcher(live, index);
    let solid_swatches = studio_color_grid(live, index);

    let custom_color_row = button()
        .selected(move || custom_picker_open.get())
        .accessibility_label(t!("favorites.custom_color_picker"))
        .on_press(move || custom_picker_open.update(|open| *open = !*open))
        .cursor(Cursor::Pointer)
        .w_full()
        .h(px(32.0))
        .px_2()
        .rounded(px(8.0))
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .border_1()
        .border_color(move || {
            if custom_picker_open.get() {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if custom_picker_open.get() {
                theme().accent
            } else {
                theme().background
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            view()
                .w(px(18.0))
                .h(px(18.0))
                .flex_shrink_0()
                .rounded(px(5.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || AdaptiveColor::from(Hsla::from(rgb(slot_color())))),
        )
        .child(dynamic(move || {
            let icon = live.read(selected_picker_icon);
            picker_icon_glyph(icon, 16.0)
        }))
        .child(
            text(move || t!("favorites.custom_color"))
                .flex_1()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            text(move || hex(slot_color()))
                .text_size(px(11.5))
                .tabular_nums()
                .text_color(move || theme().muted_foreground),
        )
        .child(dropdown_arrow());

    let custom_picker_panel = when(
        move || custom_picker_open.get(),
        move || {
            view()
                .w_full()
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(move || theme().muted.opacity(0.45))
                .border_1()
                .border_color(move || theme().border)
                .child(nsh_full_picker(
                    FullPickerConfig {
                        area_height: 124.0,
                        show_alpha: false,
                    },
                    move || hsla_from_rgb24(slot_color(), 1.0),
                    move |chosen| {
                        let next_rgb = rgb24_from_hsla(chosen);
                        update_slot(live, index, |pen| {
                            pen.color = next_rgb;
                            pen.effect = InkEffect::Solid;
                        });
                    },
                    || view().into_element(),
                ))
        },
    );

    let effect_swatches = effect_ink_row(live, index);

    view()
        .w_full()
        .gap(px(10.0))
        .child(view().gap(px(4.0)).child(header).child(bounds_hint))
        .child(quick_dots)
        .child(
            view()
                .gap(px(4.0))
                .child(caption("favorites.kind"))
                .child(kind_picker),
        )
        .child(
            view()
                .gap(px(4.0))
                .child(caption("favorites.pressure"))
                .child(pressure_picker),
        )
        .child(
            view()
                .gap(px(6.0))
                .child(caption("favorites.solid_colors"))
                .child(solid_swatches)
                .child(custom_color_row)
                .child(custom_picker_panel),
        )
        .child(
            view()
                .gap(px(6.0))
                .child(caption("favorites.effect_inks"))
                .child(effect_swatches),
        )
}

/// Inline editable numeric nib size input with `-` and `+` step buttons obeying global nib bounds.
fn nib_size_stepper(live: Live, index: usize) -> impl IntoElement {
    let current_size = move || {
        favorites(live)
            .pens()
            .get(index)
            .map_or(DEFAULT_SIZE, |pen| pen.size)
    };
    let draft = signal(format_pt(untracked(current_size)));
    let focused = signal(false);
    let input_ref = element_ref();

    effect(move || {
        let size = current_size();
        if !focused.get() {
            let formatted = format_pt(size);
            if untracked(|| draft.get()) != formatted {
                draft.set(formatted);
            }
        }
    });

    let apply_size = move |size: f32| {
        let bounds = untracked(|| nib_size_bounds(live));
        let clamped = clamp_size(size, bounds);
        update_slot(live, index, |pen| pen.size = clamped);
        draft.set(format_pt(clamped));
    };

    let commit = move || {
        let raw = untracked(|| draft.get());
        let bounds = untracked(|| nib_size_bounds(live));
        if let Some(parsed) = parse_nib_size_input(&raw, bounds) {
            apply_size(parsed);
        } else {
            draft.set(format_pt(untracked(current_size)));
        }
    };

    input_ref.on_focus_in(move || focused.set(true));
    input_ref.on_focus_out(move || {
        focused.set(false);
        commit();
    });

    let step_by = move |dir: f32| {
        let bounds = untracked(|| nib_size_bounds(live));
        let base = parse_nib_size_input(&untracked(|| draft.get()), bounds)
            .unwrap_or_else(|| untracked(current_size));
        let step = nib_step_for(base, dir);
        let rounded = ((base + dir * step) * 100.0).round() / 100.0;
        apply_size(rounded);
    };

    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .h(px(30.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(move || {
            if focused.get() {
                theme().ring
            } else {
                theme().input
            }
        })
        .bg(move || theme().background)
        .overflow_hidden()
        .child(
            button()
                .accessibility_label(t!("settings.number.decrease", name = t!("favorites.size")))
                .on_press(move || step_by(-1.0))
                .cursor(Cursor::Pointer)
                .w(px(22.0))
                .h_full()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .border_r_1()
                .border_r_color(move || theme().border)
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.bg(move || theme().accent))
                .child(
                    text("-")
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            input()
                .value(move || draft.get())
                .element_ref(&input_ref)
                .on_change(move |raw: &str| {
                    draft.set(raw.to_owned());
                    let bounds = untracked(|| nib_size_bounds(live));
                    if let Some(parsed) = parse_nib_size_input(raw, bounds) {
                        update_slot(live, index, |pen| pen.size = parsed);
                    }
                })
                .on_submit(move |_: &str| commit())
                .placeholder(t!("favorites.custom_size_placeholder"))
                .label(t!("favorites.size"))
                .text_color(move || theme().foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().foreground))
                .text_size(px(12.5))
                .tabular_nums()
                .w(px(46.0))
                .px(px(6.0)),
        )
        .child(
            text(move || t!("settings.unit.points"))
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground)
                .pr(px(4.0)),
        )
        .child(
            button()
                .accessibility_label(t!("settings.number.increase", name = t!("favorites.size")))
                .on_press(move || step_by(1.0))
                .cursor(Cursor::Pointer)
                .w(px(22.0))
                .h_full()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .border_l_1()
                .border_l_color(move || theme().border)
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.bg(move || theme().accent))
                .child(
                    text("+")
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                ),
        )
}

/// Five quick-select nib thickness dots clamped and scaled to the active global nib bounds.
fn quick_thickness_dots(live: Live, index: usize) -> AnyElement {
    let bounds_memo = computed(move || nib_size_bounds(live));
    let slot_color = move || {
        favorites(live)
            .pens()
            .get(index)
            .map_or(INK, |pen| pen.color)
    };

    dynamic(move || {
        let presets = quick_thickness_presets(bounds_memo.get());
        let count = presets.len().max(1);
        presets.into_iter().enumerate().fold(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .p(px(3.0))
                .rounded(px(8.0))
                .bg(move || theme().muted.opacity(0.6)),
            |row, (dot_idx, preset)| {
                let frac = if count == 1 {
                    0.5
                } else {
                    dot_idx as f32 / (count - 1) as f32
                };
                let dot_px = (5.0 + frac * 11.0).round();
                let selected = computed(move || {
                    favorites(live)
                        .pens()
                        .get(index)
                        .is_some_and(|pen| (pen.size - preset).abs() < 0.02)
                });
                let tip = format!("{} {}", format_pt(preset), t!("settings.unit.points"));
                let btn = toggle()
                    .pressed(move || selected.get())
                    .accessibility_label(tip.clone())
                    .on_change(move |_: &bool| update_slot(live, index, |pen| pen.size = preset))
                    .cursor(Cursor::Pointer)
                    .flex_1()
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(move || {
                        if selected.get() {
                            theme().primary
                        } else {
                            AdaptiveColor::TRANSPARENT
                        }
                    })
                    .bg(move || {
                        if selected.get() {
                            theme().background
                        } else {
                            AdaptiveColor::TRANSPARENT
                        }
                    })
                    .hover(|s| s.bg(move || theme().accent))
                    .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                    .child(
                        view()
                            .w(px(dot_px))
                            .h(px(dot_px))
                            .rounded_full()
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || AdaptiveColor::from(Hsla::from(rgb(slot_color())))),
                    );
                row.child(view().flex_1().tooltip(bar_tooltip(tip)).child(btn))
            },
        )
    })
}

/// Compact wrapped selector switching the saved pen's [`PenKind`].
fn pen_kind_switcher(live: Live, index: usize) -> View {
    PenKind::ALL
        .into_iter()
        .fold(view().flex_row().flex_wrap().gap(px(4.0)), |row, kind| {
            let selected = computed(move || {
                favorites(live)
                    .pens()
                    .get(index)
                    .is_some_and(|pen| pen.kind == kind)
            });
            let label = commands::label(CommandId::Pen(kind));
            row.child(
                toggle()
                    .pressed(move || selected.get())
                    .accessibility_label(label.clone())
                    .on_change(move |_: &bool| update_slot(live, index, |pen| pen.kind = kind))
                    .cursor(Cursor::Pointer)
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .border_1()
                    .border_color(move || {
                        if selected.get() {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if selected.get() {
                            theme().primary.opacity(0.14)
                        } else {
                            theme().background
                        }
                    })
                    .hover(|s| s.bg(move || theme().accent))
                    .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                    .child(add_menu_icon_element(add_icon_for_kind(kind), 14.0, 14.0))
                    .child(text(label).text_size(px(11.5)).text_color(move || {
                        if selected.get() {
                            theme().popover_foreground
                        } else {
                            theme().muted_foreground
                        }
                    })),
            )
        })
}

/// Segmented control switching the saved pen's pressure [`Response`].
fn pressure_switcher(live: Live, index: usize) -> View {
    Response::ALL
        .into_iter()
        .fold(segmented(), |group, response| {
            group.child(segment_of(
                move || {
                    t!(match response {
                        Response::Light => "favorites.light",
                        Response::Normal => "favorites.normal",
                        Response::Firm => "favorites.firm",
                    })
                },
                move || {
                    favorites(live)
                        .pens()
                        .get(index)
                        .is_some_and(|pen| pen.response == response)
                },
                move || update_slot(live, index, |pen| pen.response = response),
            ))
        })
}

/// Two-row 2x8 grid of 16 Classic Studio solid ink color swatches.
fn studio_color_grid(live: Live, index: usize) -> View {
    let swatch_row = |colors: &[u32]| {
        colors.iter().copied().fold(
            view().flex_row().items_center().justify_between(),
            |row, swatch| {
                let selected = computed(move || {
                    favorites(live)
                        .pens()
                        .get(index)
                        .is_some_and(|pen| pen.effect == InkEffect::Solid && pen.color == swatch)
                });
                let tip = hex(swatch);
                let btn = toggle()
                    .pressed(move || selected.get())
                    .accessibility_label(t!("inspector.swatch", color = tip))
                    .on_change(move |_: &bool| {
                        update_slot(live, index, |pen| {
                            pen.color = swatch;
                            pen.effect = InkEffect::Solid;
                        });
                    })
                    .cursor(Cursor::Pointer)
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded_full()
                    .bg(Hsla::from(rgb(swatch)))
                    .border_2()
                    .border_color(move || {
                        if selected.get() {
                            theme().foreground
                        } else {
                            theme().border
                        }
                    })
                    .focus_visible(|s| s.border_color(move || theme().ring));
                row.child(with_tooltip(tip, btn))
            },
        )
    };

    view()
        .gap(px(6.0))
        .child(swatch_row(&STUDIO_SWATCHES[..8]))
        .child(swatch_row(&STUDIO_SWATCHES[8..]))
}

/// Six circular Atelier Effect Ink jewel swatches (`CosmicNebula` through `SatinRoseGold`).
fn effect_ink_row(live: Live, index: usize) -> View {
    InkEffect::EFFECTS.into_iter().fold(
        view().flex_row().items_center().justify_between(),
        |row, effect| {
            let selected = computed(move || {
                favorites(live)
                    .pens()
                    .get(index)
                    .is_some_and(|pen| pen.effect == effect)
            });
            let label = t!(effect_label_key(effect));
            let btn = toggle()
                .pressed(move || selected.get())
                .accessibility_label(label.clone())
                .on_change(move |_: &bool| {
                    update_slot(live, index, |pen| {
                        pen.effect = effect;
                        pen.color = effect.primary_color();
                    });
                })
                .cursor(Cursor::Pointer)
                .w(px(36.0))
                .h(px(36.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .border_2()
                .border_color(move || {
                    if selected.get() {
                        theme().primary
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .bg(move || {
                    if selected.get() {
                        theme().primary.opacity(0.14)
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .hover(|s| s.bg(move || theme().accent))
                .focus_visible(|s| s.border_color(move || theme().ring))
                .child(
                    image(effect_swatch_data_uri(effect))
                        .w(px(28.0))
                        .h(px(28.0))
                        .flex_shrink_0()
                        .object_fit(ResizeMode::Contain)
                        .accessibility_elements_hidden(true),
                );
            row.child(with_tooltip(label, btn))
        },
    )
}

/// Footer actions for the Customize Pen Slot popover: Move Left, Move Right, Reset Rack, Delete.
fn popover_slot_footer(
    live: Live,
    index: usize,
    active_popover: Signal<Option<ActivePopover>>,
) -> View {
    let can_left = index > 0;
    let can_right = move || index + 1 < favorites(live).pens().len();
    let only_one = move || favorites(live).pens().len() <= 1;

    let move_left = with_tooltip(
        t!("favorites.move_left"),
        button()
            .accessibility_label(t!("favorites.move_left"))
            .disabled(!can_left)
            .on_press(move || {
                if let Some(target) = index.checked_sub(1) {
                    change(live, |bar| bar.move_to(index, target));
                    active_popover.set(Some(ActivePopover::Customize(target)));
                }
            })
            .cursor(Cursor::Pointer)
            .w(px(28.0))
            .h(px(28.0))
            .rounded(px(6.0))
            .items_center()
            .justify_center()
            .hover(|s| s.bg(move || theme().accent))
            .disabled_style(|s| s.opacity(0.4))
            .focus_visible(|s| s.border_1().border_color(move || theme().ring))
            .child(
                text("←")
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().popover_foreground),
            ),
    );

    let move_right = with_tooltip(
        t!("favorites.move_right"),
        button()
            .accessibility_label(t!("favorites.move_right"))
            .disabled(move || !can_right())
            .on_press(move || {
                if untracked(can_right) {
                    let target = index + 1;
                    change(live, |bar| bar.move_to(index, target));
                    active_popover.set(Some(ActivePopover::Customize(target)));
                }
            })
            .cursor(Cursor::Pointer)
            .w(px(28.0))
            .h(px(28.0))
            .rounded(px(6.0))
            .items_center()
            .justify_center()
            .hover(|s| s.bg(move || theme().accent))
            .disabled_style(|s| s.opacity(0.4))
            .focus_visible(|s| s.border_1().border_color(move || theme().ring))
            .child(
                text("→")
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().popover_foreground),
            ),
    );

    let reset_btn = button()
        .accessibility_label(t!("favorites.reset_rack"))
        .on_press(move || {
            reset_default_rack(live);
            active_popover.set(None);
        })
        .cursor(Cursor::Pointer)
        .h(px(28.0))
        .px_2()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(move || t!("favorites.reset_rack"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        );

    let delete_btn = button()
        .accessibility_label(t!("favorites.remove"))
        .disabled(only_one)
        .on_press(move || {
            if untracked(only_one) {
                return;
            }
            active_popover.set(None);
            change(live, |bar| bar.remove(index));
        })
        .cursor(Cursor::Pointer)
        .h(px(28.0))
        .px_2()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().muted))
        .active(|s| s.opacity(0.75))
        .disabled_style(|s| s.opacity(0.4))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(move || t!("favorites.remove"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().destructive),
        );

    view()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(move_left)
        .child(move_right)
        .child(reset_btn)
        .child(view().flex_1())
        .child(delete_btn)
}

/// Modal dialog editing saved pen `index` when invoked from the Command Palette (`EditPen`) or a
/// pen slot's context menu, offering full feature parity with the inline Customize Pen Slot popover.
#[must_use]
pub(crate) fn pen_dialog(state: AnnotateState) -> impl IntoElement {
    when(
        move || state.editing_pen.get().is_some(),
        move || {
            let index = untracked(|| state.editing_pen.get()).unwrap_or_default();
            let live = state.live;
            let close = move || state.editing_pen.set(None);
            let only_one = move || favorites(live).pens().len() <= 1;

            let body = view()
                .w_full()
                .p_4()
                .gap_3()
                .child(
                    text(move || t!("favorites.customize_title"))
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().popover_foreground),
                )
                .child(pen_editor_sections(live, index))
                .child(view().h(px(1.0)).w_full().bg(move || theme().border))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            button()
                                .accessibility_label(t!("favorites.reset_rack"))
                                .on_press(move || {
                                    reset_default_rack(live);
                                    close();
                                })
                                .cursor(Cursor::Pointer)
                                .h(px(32.0))
                                .px_3()
                                .rounded(px(8.0))
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(move || theme().muted))
                                .active(|s| s.opacity(0.75))
                                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                                .child(
                                    text(move || t!("favorites.reset_rack"))
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(view().flex_1())
                        .child(
                            button()
                                .accessibility_label(t!("favorites.remove"))
                                .disabled(only_one)
                                .on_press(move || {
                                    if untracked(only_one) {
                                        return;
                                    }
                                    change(live, |bar| bar.remove(index));
                                    close();
                                })
                                .cursor(Cursor::Pointer)
                                .h(px(32.0))
                                .px_3()
                                .rounded(px(8.0))
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(move || theme().muted))
                                .active(|s| s.opacity(0.7))
                                .disabled_style(|s| s.opacity(0.45))
                                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                                .child(
                                    text(move || t!("favorites.remove"))
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().destructive),
                                ),
                        )
                        .child(action_button("favorites.done", Tone::Plain, close)),
                );

            let content = view()
                .w(px(440.0))
                .child(popup_scroll(body).max_h(px(620.0)));
            list_dialog(t!("favorites.title"), close, card(content))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nib_size_bounds_from_settings_reads_defaults_clamps_and_orders() {
        let mut settings = Settings::default();
        assert_eq!(
            nib_size_bounds_from_settings(&settings),
            (DEFAULT_NIB_MIN_PT as f32, DEFAULT_NIB_MAX_PT as f32)
        );

        settings.set_number(INK_NIB_MIN_PT, Some(0.5));
        settings.set_number(INK_NIB_MAX_PT, Some(64.0));
        assert_eq!(nib_size_bounds_from_settings(&settings), (0.5, 64.0));

        // Values outside ABSOLUTE_SIZE_BOUNDS clamp cleanly.
        settings.set_number(INK_NIB_MIN_PT, Some(0.01));
        settings.set_number(INK_NIB_MAX_PT, Some(500.0));
        assert_eq!(
            nib_size_bounds_from_settings(&settings),
            ABSOLUTE_SIZE_BOUNDS
        );

        // Inverted bounds normalize to (lo, hi).
        settings.set_number(INK_NIB_MIN_PT, Some(24.0));
        settings.set_number(INK_NIB_MAX_PT, Some(4.0));
        assert_eq!(nib_size_bounds_from_settings(&settings), (4.0, 24.0));

        // Non-finite numbers fall back to defaults.
        settings.set_number(INK_NIB_MIN_PT, Some(f64::NAN));
        settings.set_number(INK_NIB_MAX_PT, Some(f64::INFINITY));
        assert_eq!(
            nib_size_bounds_from_settings(&settings),
            (DEFAULT_NIB_MIN_PT as f32, DEFAULT_NIB_MAX_PT as f32)
        );
    }

    #[test]
    fn apply_nib_bounds_enforces_ordering_clamps_pens_and_omits_defaults() {
        let mut settings = Settings::default();

        // Raising min above current max raises max too and clamps every saved pen.
        apply_nib_max_pt(&mut settings, 8.0);
        apply_nib_min_pt(&mut settings, 12.0);
        assert_eq!(nib_size_bounds_from_settings(&settings), (12.0, 12.0));
        assert!(
            read(&settings)
                .pens()
                .iter()
                .all(|pen| (pen.size - 12.0).abs() < 1e-4)
        );

        // Lowering max below current min lowers min too and clamps every saved pen.
        apply_nib_max_pt(&mut settings, 2.0);
        assert_eq!(nib_size_bounds_from_settings(&settings), (2.0, 2.0));
        assert!(
            read(&settings)
                .pens()
                .iter()
                .all(|pen| (pen.size - 2.0).abs() < 1e-4)
        );

        // Restoring defaults removes the settings keys.
        apply_nib_min_pt(&mut settings, DEFAULT_NIB_MIN_PT);
        apply_nib_max_pt(&mut settings, DEFAULT_NIB_MAX_PT);
        assert_eq!(settings.number(INK_NIB_MIN_PT), None);
        assert_eq!(settings.number(INK_NIB_MAX_PT), None);
    }

    #[test]
    fn parse_nib_size_input_handles_units_clamping_and_invalid_text() {
        let bounds = (0.25, 36.0);
        assert_eq!(parse_nib_size_input("2.4", bounds), Some(2.4));
        assert_eq!(parse_nib_size_input(" 3.75 pt ", bounds), Some(3.75));
        assert_eq!(parse_nib_size_input("12PT", bounds), Some(12.0));
        assert_eq!(parse_nib_size_input("0.05", bounds), Some(0.25));
        assert_eq!(parse_nib_size_input("80", bounds), Some(36.0));
        assert_eq!(parse_nib_size_input("80", (0.5, 96.0)), Some(80.0));

        for invalid in ["", "   ", "abc", "pt", "0", "-2.5", "NaN", "inf"] {
            assert_eq!(
                parse_nib_size_input(invalid, bounds),
                None,
                "expected invalid input {invalid:?} to return None"
            );
        }
    }

    #[test]
    fn format_pt_trims_trailing_zeroes_and_handles_edge_values() {
        assert_eq!(format_pt(0.25), "0.25");
        assert_eq!(format_pt(0.5), "0.5");
        assert_eq!(format_pt(1.0), "1");
        assert_eq!(format_pt(2.4), "2.4");
        assert_eq!(format_pt(3.75), "3.75");
        assert_eq!(format_pt(36.0), "36");
        assert_eq!(format_pt(-0.0), "0");
        assert_eq!(format_pt(f32::NAN), "2.4");
    }

    #[test]
    fn quick_thickness_presets_respects_default_shifted_and_collapsed_bounds() {
        assert_eq!(
            quick_thickness_presets((0.25, 36.0)),
            vec![0.5, 1.2, 2.4, 4.5, 8.0]
        );
        let shifted = quick_thickness_presets((10.0, 50.0));
        assert_eq!(shifted, vec![10.0, 20.0, 30.0, 40.0, 50.0]);
        assert_eq!(quick_thickness_presets((4.0, 4.0)), vec![4.0]);
    }
}
