//! Floating pill text-selection popup and per-item customization (plan A.1, A.3, A.4).
//!
//! When text is selected on the page canvas, the canvas reports logical-DIP anchor coordinates via
//! `selectionPopup`, and [`selection_popup_overlay`] renders a clean floating pill directly above the
//! selected text (flipping below near the top edge): four vibrant circular swatch dots on the left,
//! a vertical hairline divider, and customizable action buttons on the right. Right-clicking the pill
//! (or visiting Settings → Annotations & ink) lets the reader add or remove any optional action.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use ecclesia_core::annot::{Annotation, BlockHighlightShape, Markup, Shape};
use ecclesia_features::annotate::colors::{self as colors_model, Tool as ColorTool};
use ecclesia_features::annotate::lasso as lasso_model;
use ecclesia_features::annotate::notes::Target;
use nsh_base::{button, context_menu, input, menu_item, menu_separator, theme};
use nsh_core::JsonValue;
use nsh_core::element::AdaptiveColor;
use nsh_core::prelude::*;

use super::callout::{self, CALLOUT_MUTED_INK, CALLOUT_TEXT_INK, CommentKind};
use super::{AnnotateState, TargetColorSlot, colors};
use crate::bookmarks::{BookmarkAction, BookmarkState};
use crate::settings::{Live, Settings};
use crate::settings_window::on_off;
use crate::shell::app_menu::{ShellIcon, shell_icon};
use crate::study_ui::StudyState;
use crate::toolbar_icons::{IconAccent, IconColorMode, IconColorState, UI_ICON_COLORS};

/// Settings key persisting the ordered list of action items enabled in the text-selection popup.
pub(crate) const SELECTION_POPUP_ITEMS: &str = "selection_popup_items";

/// Settings key persisting which custom color picker icon design shows as the 6th swatch button.
pub(crate) const COLOR_PICKER_ICON: &str = "selection_popup_color_picker_icon";

/// Settings key toggling semantic jewel colors on Copy, Dictionary, and Comment icons inside the
/// floating selection popup (when unset, mirrors [`UI_ICON_COLORS`]).
pub(crate) const SELECTION_POPUP_COLORED_ICONS: &str = "selection_popup_colored_icons";

/// Original five pastel default highlighter swatch colors (`STANDARD_LIGHT`: yellow, green, blue,
/// pink, orange) designed to keep black PDF text sharp and legible underneath.
pub(crate) const SWATCHES: [(u32, &str); 5] = [
    (0xFD_E047, "annotate.popup.color.yellow"),
    (0x86_EFAC, "annotate.popup.color.green"),
    (0x93_C5FD, "annotate.popup.color.blue"),
    (0xF9_A8D4, "annotate.popup.color.pink"),
    (0xFD_BA74, "annotate.popup.color.orange"),
];

/// Four selectable designs for the custom color picker button (the 6th icon beside the 5 swatches).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ColorPickerIcon {
    /// Rounded frame containing a 2×2 grid of coral, yellow, green, and blue rounded tiles (default).
    #[default]
    Grid,
    /// Smooth 360° rainbow color wheel ring.
    Wheel,
    /// Artist's palette with four paint dabs and thumb cutout.
    Palette,
    /// Angled color dropper / pipette with vibrant spectrum droplet.
    Dropper,
}

impl ColorPickerIcon {
    /// Every selectable design in settings display order.
    pub(crate) const ALL: [Self; 4] = [Self::Grid, Self::Wheel, Self::Palette, Self::Dropper];

    /// Stable identifier stored in `settings.toml` under [`COLOR_PICKER_ICON`].
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Wheel => "wheel",
            Self::Palette => "palette",
            Self::Dropper => "dropper",
        }
    }

    /// Parses a settings identifier back into a [`ColorPickerIcon`].
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "grid" => Some(Self::Grid),
            "wheel" => Some(Self::Wheel),
            "palette" => Some(Self::Palette),
            "dropper" => Some(Self::Dropper),
            _ => None,
        }
    }

    /// Localization key for this design's human-readable label.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Grid => "annotate.popup.picker_icon.grid",
            Self::Wheel => "annotate.popup.picker_icon.wheel",
            Self::Palette => "annotate.popup.picker_icon.palette",
            Self::Dropper => "annotate.popup.picker_icon.dropper",
        }
    }
}

/// Embedded white-on-transparent SVG for the comment bubble action.
const POPUP_COMMENT_SVG: &[u8] = include_bytes!("../../assets/icons/popup-comment.svg");
/// Embedded white-on-transparent SVG for the copy overlapping-squares action.
const POPUP_COPY_SVG: &[u8] = include_bytes!("../../assets/icons/popup-copy.svg");
/// Embedded white-on-transparent SVG for the open-book dictionary lookup action.
const POPUP_DICTIONARY_SVG: &[u8] = include_bytes!("../../assets/icons/popup-dictionary.svg");
/// Embedded full-highlighter-tile serif `A` SVG for the Highlight action.
const POPUP_HIGHLIGHT_A_SVG: &[u8] = include_bytes!("../../assets/icons/popup-highlight-a.svg");
/// Embedded pure-vector classic serif `A` SVG shared by Underline and Squiggly.
const POPUP_SERIF_A_SVG: &[u8] = include_bytes!("../../assets/icons/popup-serif-a.svg");
/// Embedded pure-vector underline bar SVG aligned beneath [`POPUP_SERIF_A_SVG`].
const POPUP_UNDERLINE_BAR_SVG: &[u8] = include_bytes!("../../assets/icons/popup-underline-bar.svg");
/// Embedded pure-vector sine wave SVG aligned beneath [`POPUP_SERIF_A_SVG`].
const POPUP_SQUIGGLY_WAVE_SVG: &[u8] = include_bytes!("../../assets/icons/popup-squiggly-wave.svg");
/// Embedded multi-color SVG for the rainbow color wheel picker icon.
const PICKER_WHEEL_SVG: &[u8] = include_bytes!("../../assets/icons/color-picker-wheel.svg");
/// Embedded multi-color SVG for the artist palette picker icon.
const PICKER_PALETTE_SVG: &[u8] = include_bytes!("../../assets/icons/color-picker-palette.svg");
/// Embedded multi-color SVG for the color dropper picker icon.
const PICKER_DROPPER_SVG: &[u8] = include_bytes!("../../assets/icons/color-picker-dropper.svg");

/// Four vibrant micro-tile colors for the default [`ColorPickerIcon::Grid`] design (top-left red,
/// top-right yellow, bottom-left green, bottom-right blue).
const GRID_TILE_RED: u32 = 0xF1_5555;
const GRID_TILE_YELLOW: u32 = 0xFB_C736;
const GRID_TILE_GREEN: u32 = 0x34_C77B;
const GRID_TILE_BLUE: u32 = 0x53_9BFF;

/// Five crisp ink/shape recolor swatches for the Lasso selection floating pill (black, blue, red,
/// green, amber).
const LASSO_SWATCHES: [(u32, &str); 5] = [
    (0x1F_2937, "annotate.lasso.color.black"),
    (0x25_63EB, "annotate.popup.color.blue"),
    (0xDC_2626, "annotate.popup.color.red"),
    (0x16_A34A, "annotate.popup.color.green"),
    (0xF5_9E0B, "annotate.lasso.color.amber"),
];

/// Floating pill height in logical DIPs (Option A concentric 7.0 px: 39 px inner + 2 px border).
const PILL_HEIGHT: f32 = 41.0;
/// Left horizontal inset inside floating selection pills in logical DIPs (exact 7.0 px to swatch).
const PILL_INSET_LEFT: f32 = 7.0;
/// Right horizontal inset compensating for the ~2.6 px button + SVG viewBox margin so the visible
/// outer stroke of the trailing rounded Comment bubble sits at exact 7.0 px from the right border.
const PILL_INSET_RIGHT: f32 = 4.4;
/// Compact shape/fill/edge sub-pill height for clicked block highlights in logical DIPs.
const SHAPE_BAR_HEIGHT: f32 = 34.0;
/// Height of the 9-type colorful callout comment picker sub-pill in logical DIPs.
const CALLOUT_PICKER_HEIGHT: f32 = 44.0;
/// Estimated width of the 9-type colorful callout comment picker sub-pill in logical DIPs.
const CALLOUT_PICKER_WIDTH: f32 = 360.0;
/// Vertical gap between stacked floating popovers (pill, shape bar, comment card) in logical DIPs.
const STACK_GAP: f32 = 6.0;
/// Width of the inline styled Callout Card below a clicked highlight in logical DIPs.
const COMMENT_CARD_WIDTH: f32 = 344.0;
/// Estimated height of the inline styled Callout Card for viewport clamping in logical DIPs.
const COMMENT_CARD_HEIGHT: f32 = 176.0;
/// Maximum interval between two clicks on a Callout Card to open Edit Mode.
const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);
/// Minimum pointer movement in logical DIPs before a press on a Callout Card becomes a drag.
const COMMENT_DRAG_THRESHOLD_PX: f32 = 4.0;
/// White-on-transparent outlined pushpin SVG for unpinned comment popups.
const PIN_OUTLINE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/></svg>"##;
/// White-on-transparent filled pushpin SVG for pinned comment popups.
const PIN_FILLED_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="#ffffff" d="M8 2a2 2 0 0 0 0 4 1 1 0 0 1 1 1v3.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h5v5a1 1 0 1 0 2 0v-5h5a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4z"/></svg>"##;
/// Subtle shortcut hint shown beside Cancel/Save inside the Callout Card editor.
const FORMAT_SHORTCUT_HINT: &str = if cfg!(target_os = "macos") {
    "⌘B bold · ⌘I italic"
} else {
    "Ctrl+B bold · Ctrl+I italic"
};
/// Vertical clearance between the selected text and the floating pill in logical DIPs.
const GAP: f32 = 10.0;
/// Minimum edge inset inside the canvas viewport in logical DIPs.
const MARGIN: f32 = 8.0;
/// Width of each circular color swatch button in logical DIPs.
const SWATCH_SIZE: f32 = 25.0;
/// Gap between circular color swatch buttons in logical DIPs.
const SWATCH_GAP: f32 = 5.0;
/// Width and height of each action icon button inside the pill in logical DIPs.
const ACTION_SIZE: f32 = 30.0;
/// Tight gap between grouped serif `A` text-markup tools in logical DIPs.
const A_GROUP_GAP: f32 = 2.0;
/// Gap between adjacent utility action icon buttons inside the pill in logical DIPs.
const ACTION_GAP: f32 = 4.0;
/// Rendered box size of full-bleed SVG action icons inside the pill in logical DIPs so their
/// visual height matches the `25 px` circular swatches 1:1.
const POPUP_SVG_ICON_SIZE: f32 = 28.0;
/// Button container size for the 6th custom color picker icon beside the swatches.
const PICKER_BTN_SIZE: f32 = 26.0;
/// Visual size of the custom color picker glyph inside the pill in logical DIPs.
const PICKER_ICON_SIZE: f32 = 25.0;

/// Crisp hairline bounding border around floating selection pills in Light and Dark themes.
fn pill_hairline_border() -> AdaptiveColor {
    AdaptiveColor {
        light: Hsla::from(rgba(0x0F17_2A38)),
        dark: Hsla::from(rgba(0xFFFF_FF33)),
    }
}

/// Adaptive crimson tint for the Underline `A` bar.
fn underline_bar_color() -> AdaptiveColor {
    AdaptiveColor {
        light: Hsla::from(rgb(0xDC_2626)),
        dark: Hsla::from(rgb(0xF8_7171)),
    }
}

/// Adaptive warm orange tint for the Squiggly `A` wave.
fn squiggly_wave_color() -> AdaptiveColor {
    AdaptiveColor {
        light: Hsla::from(rgb(0xEA_580C)),
        dark: Hsla::from(rgb(0xFB_923C)),
    }
}

/// Which text markup tool the four circular swatch buttons apply when clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ActiveMarkupTool {
    /// Highlight the selected text (default, matching the reference design).
    #[default]
    Highlight,
    /// Underline the selected text.
    Underline,
    /// Draw a squiggly underline beneath the selected text.
    Squiggly,
    /// Strike through the selected text.
    StrikeOut,
}

impl ActiveMarkupTool {
    /// Canvas `markWithColor` command `"kind"` string for this tool.
    pub(crate) const fn command_kind(self) -> &'static str {
        match self {
            Self::Highlight => "highlight",
            Self::Underline => "underline",
            Self::Squiggly => "squiggly",
            Self::StrikeOut => "strikeOut",
        }
    }

    /// Corresponding palette tool for opening the custom color picker.
    pub(crate) const fn color_tool(self) -> ColorTool {
        match self {
            Self::Highlight => ColorTool::Highlight,
            Self::Underline => ColorTool::Underline,
            Self::Squiggly => ColorTool::Squiggly,
            Self::StrikeOut => ColorTool::StrikeOut,
        }
    }
}

/// One customizable action shown in the floating text-selection pill popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PopupItem {
    /// Highlight the selected text.
    Highlight,
    /// Underline the selected text.
    Underline,
    /// Highlight the selected text and open a comment note.
    Comment,
    /// Copy the selected text to the clipboard.
    Copy,
    /// Draw a squiggly underline under the selected text.
    Squiggly,
    /// Strike through the selected text.
    StrikeOut,
    /// Propose replacing the selected text.
    Replace,
    /// Propose inserting text after the selection.
    Insert,
    /// Look up the selection in the offline dictionary.
    Dictionary,
    /// Open the selection translation dialog.
    Translate,
    /// Toggle Read Aloud from the current page.
    ReadAloud,
    /// Bookmark the selected passage.
    Bookmark,
    /// Open the custom annotation color picker.
    CustomColor,
}

impl PopupItem {
    /// Default six items shown in the floating pill: the unified serif `A` markup trio
    /// (`Highlight`, `Underline`, `Squiggly`) followed by `Copy`, `Dictionary`, and the rounded
    /// `Comment` icon at the far right edge.
    pub(crate) const DEFAULT: [Self; 6] = [
        Self::Highlight,
        Self::Underline,
        Self::Squiggly,
        Self::Copy,
        Self::Dictionary,
        Self::Comment,
    ];

    /// Every customizable item in canonical display order (text-markup `A` tools grouped first,
    /// utility tools next, and the rounded `Comment` bubble last on the far right).
    pub(crate) const ALL: [Self; 13] = [
        Self::Highlight,
        Self::Underline,
        Self::Squiggly,
        Self::StrikeOut,
        Self::Replace,
        Self::Insert,
        Self::Copy,
        Self::Dictionary,
        Self::Translate,
        Self::ReadAloud,
        Self::Bookmark,
        Self::CustomColor,
        Self::Comment,
    ];

    /// Whether this item belongs to the tight leading text-markup (`A`) tool group.
    const fn is_text_markup_group(self) -> bool {
        matches!(
            self,
            Self::Highlight
                | Self::Underline
                | Self::Squiggly
                | Self::StrikeOut
                | Self::Replace
                | Self::Insert
        )
    }

    /// Stable identifier stored in `settings.toml` under [`SELECTION_POPUP_ITEMS`].
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Highlight => "highlight",
            Self::Underline => "underline",
            Self::Comment => "comment",
            Self::Copy => "copy",
            Self::Squiggly => "squiggly",
            Self::StrikeOut => "strike_out",
            Self::Replace => "replace",
            Self::Insert => "insert",
            Self::Dictionary => "dictionary",
            Self::Translate => "translate",
            Self::ReadAloud => "read_aloud",
            Self::Bookmark => "bookmark",
            Self::CustomColor => "custom_color",
        }
    }

    /// Parses a settings identifier back into a [`PopupItem`].
    pub(crate) fn parse(id: &str) -> Option<Self> {
        match id.trim() {
            "highlight" => Some(Self::Highlight),
            "underline" => Some(Self::Underline),
            "comment" => Some(Self::Comment),
            "copy" => Some(Self::Copy),
            "squiggly" => Some(Self::Squiggly),
            "strike_out" => Some(Self::StrikeOut),
            "replace" => Some(Self::Replace),
            "insert" => Some(Self::Insert),
            "dictionary" => Some(Self::Dictionary),
            "translate" => Some(Self::Translate),
            "read_aloud" => Some(Self::ReadAloud),
            "bookmark" => Some(Self::Bookmark),
            "custom_color" => Some(Self::CustomColor),
            _ => None,
        }
    }

    /// Localization key for this item's human-readable label.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Highlight => "annotate.popup.item.highlight",
            Self::Underline => "annotate.popup.item.underline",
            Self::Comment => "annotate.popup.item.comment",
            Self::Copy => "annotate.popup.item.copy",
            Self::Squiggly => "annotate.popup.item.squiggly",
            Self::StrikeOut => "annotate.popup.item.strike_out",
            Self::Replace => "annotate.popup.item.replace",
            Self::Insert => "annotate.popup.item.insert",
            Self::Dictionary => "annotate.popup.item.dictionary",
            Self::Translate => "annotate.popup.item.translate",
            Self::ReadAloud => "annotate.popup.item.read_aloud",
            Self::Bookmark => "annotate.popup.item.bookmark",
            Self::CustomColor => "annotate.popup.item.custom_color",
        }
    }

    /// Whether this item modifies PDF annotations and should only appear on editable documents.
    pub(crate) const fn requires_editable(self) -> bool {
        matches!(
            self,
            Self::Highlight
                | Self::Underline
                | Self::Comment
                | Self::Squiggly
                | Self::StrikeOut
                | Self::Replace
                | Self::Insert
                | Self::CustomColor
        )
    }

    /// Whether this item applies to rectangular block selections (block selections support
    /// highlights, comments, copy, bookmark, and custom color; other markup
    /// and text-study tools require a text selection).
    pub(crate) const fn supports_block(self) -> bool {
        matches!(
            self,
            Self::Highlight | Self::Comment | Self::Copy | Self::Bookmark | Self::CustomColor
        )
    }
}

/// Whether the active selection anchored by the floating pill is text or a rectangular block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionKind {
    Text,
    Block,
}

/// Which color channel of a clicked block highlight the swatch strip edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum BlockColorSlot {
    /// Background fill color (default).
    #[default]
    Fill,
    /// Border / edge color.
    Edge,
}

/// Logical-DIP anchor geometry reported by the page canvas's `selectionPopup` event.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SelectionPopupAnchor {
    /// Horizontal center of the first selected line or topmost block region in logical DIPs.
    pub(crate) x: f32,
    /// Top edge of the first selected line or topmost block region in logical DIPs.
    pub(crate) top_y: f32,
    /// Bottom edge of the last selected line or bottommost block region in logical DIPs.
    pub(crate) bottom_y: f32,
    /// Canvas viewport width in logical DIPs.
    pub(crate) view_w: f32,
    /// Canvas viewport height in logical DIPs.
    pub(crate) view_h: f32,
    /// Whether the active document can be annotated.
    pub(crate) editable: bool,
    /// Whether the anchor comes from a rectangular block selection rather than text selection.
    pub(crate) block: bool,
    /// Clicked annotation target when the popup anchors to a selected annotation or lasso group.
    pub(crate) annotation: Option<Target>,
    /// Number of selected annotations reported in `annotation.count` (default `1` when present, `0` otherwise).
    pub(crate) annotation_count: usize,
    /// Highlighted text reported directly by the canvas's `selectionPopup` event, when available.
    pub(crate) selected_text: Option<String>,
}

impl SelectionPopupAnchor {
    /// Parses a `selectionPopup` native event payload; returns `None` when hidden or malformed.
    pub(crate) fn parse(data: &JsonValue) -> Option<Self> {
        if data.get("visible").and_then(JsonValue::as_bool) != Some(true) {
            return None;
        }
        let number = |key: &str| {
            data.get(key)
                .and_then(JsonValue::as_f64)
                .filter(|value| value.is_finite())
                .map(|value| value as f32)
        };
        let (annotation, annotation_count) = match data.get("annotation").and_then(|annot| {
            let page = usize::try_from(annot.get("page")?.as_u64()?).ok()?;
            let id = annot.get("id")?.as_str()?.to_owned();
            let count = annot
                .get("count")
                .and_then(JsonValue::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n > 0)
                .unwrap_or(1);
            (!id.is_empty()).then_some((Target { page, id }, count))
        }) {
            Some((target, count)) => (Some(target), count),
            None => (None, 0),
        };
        Some(Self {
            x: number("x")?,
            top_y: number("topY")?,
            bottom_y: number("bottomY")?,
            view_w: number("viewW")?,
            view_h: number("viewH")?,
            editable: data
                .get("editable")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false),
            block: data
                .get("block")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false),
            annotation,
            annotation_count,
            selected_text: data
                .get("text")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        })
    }

    const fn selection_kind(&self) -> SelectionKind {
        if self.block {
            SelectionKind::Block
        } else {
            SelectionKind::Text
        }
    }
}

/// Returns the ordered list of enabled selection-popup items from `settings`, sorted into
/// [`PopupItem::ALL`] canonical order and falling back to [`PopupItem::DEFAULT`] when unset.
pub(crate) fn enabled_items(settings: &Settings) -> Vec<PopupItem> {
    let Some(raw) = settings.text(SELECTION_POPUP_ITEMS) else {
        return PopupItem::DEFAULT.to_vec();
    };
    let mut items = Vec::new();
    for token in raw.split(',') {
        if let Some(item) = PopupItem::parse(token)
            && !items.contains(&item)
        {
            items.push(item);
        }
    }
    if items.is_empty() {
        PopupItem::DEFAULT.to_vec()
    } else {
        items.sort_by_key(|candidate| {
            PopupItem::ALL
                .iter()
                .position(|&all| all == *candidate)
                .unwrap_or(usize::MAX)
        });
        items
    }
}

/// Persists `items` into `settings`, clearing the key when it equals [`PopupItem::DEFAULT`].
fn write_items(settings: &mut Settings, items: &[PopupItem]) {
    if items == PopupItem::DEFAULT {
        settings.set_text(SELECTION_POPUP_ITEMS, None);
    } else {
        let joined = items
            .iter()
            .map(|item| item.id())
            .collect::<Vec<_>>()
            .join(",");
        settings.set_text(SELECTION_POPUP_ITEMS, Some(&joined));
    }
}

/// Pure helper toggling `item` inside `settings` while preserving at least one enabled item.
fn toggle_item_in(settings: &mut Settings, item: PopupItem) {
    let mut items = enabled_items(settings);
    if let Some(pos) = items.iter().position(|&existing| existing == item) {
        if items.len() > 1 {
            items.remove(pos);
        }
    } else {
        items.push(item);
        items.sort_by_key(|candidate| {
            PopupItem::ALL
                .iter()
                .position(|&all| all == *candidate)
                .unwrap_or(usize::MAX)
        });
    }
    write_items(settings, &items);
}

/// Toggles `item` in `live`'s selection-popup configuration and saves `settings.toml`.
pub(crate) fn toggle_item(live: Live, item: PopupItem) {
    live.change(|settings| toggle_item_in(settings, item));
}

/// Reads the selected custom color picker icon style from `settings`, defaulting to [`ColorPickerIcon::Grid`].
pub(crate) fn selected_picker_icon(settings: &Settings) -> ColorPickerIcon {
    settings
        .text(COLOR_PICKER_ICON)
        .and_then(ColorPickerIcon::parse)
        .unwrap_or_default()
}

/// Persists `icon` into `settings`, clearing the key when it equals the default [`ColorPickerIcon::Grid`].
fn write_picker_icon(settings: &mut Settings, icon: ColorPickerIcon) {
    if icon == ColorPickerIcon::default() {
        settings.set_text(COLOR_PICKER_ICON, None);
    } else {
        settings.set_text(COLOR_PICKER_ICON, Some(icon.id()));
    }
}

/// Persists `icon` into `live`'s settings and saves `settings.toml`.
pub(crate) fn set_picker_icon(live: Live, icon: ColorPickerIcon) {
    live.change(|settings| write_picker_icon(settings, icon));
}

/// Reads whether semantic jewel colors are enabled for Copy, Dictionary, and Comment icons in the
/// floating selection popup. When unset, automatically follows the app's `UI icon colors` mode.
#[must_use]
pub(crate) fn popup_colored_icons(settings: &Settings) -> bool {
    match settings.flag(SELECTION_POPUP_COLORED_ICONS) {
        Some(explicit) => explicit,
        None => settings
            .text(UI_ICON_COLORS)
            .and_then(IconColorMode::from_id)
            .is_some_and(IconColorMode::is_luminous),
    }
}

/// Persists an explicit on/off override for colored selection-popup icons and saves `settings.toml`.
pub(crate) fn set_popup_colored_icons(live: Live, on: bool) {
    live.change(|settings| {
        settings.set_flag(SELECTION_POPUP_COLORED_ICONS, Some(on));
    });
}

/// Resolves the live tint color for a utility action icon (`Copy`, `Dictionary`, `Comment`).
fn popup_action_tint(live: Live, accent: IconAccent) -> AdaptiveColor {
    if live.read(popup_colored_icons) {
        accent.adaptive(IconColorState::Normal)
    } else {
        theme().popover_foreground
    }
}

/// Resets the selection-popup items, color picker icon style, colored-icon toggle, and highlight
/// color memory to defaults.
pub(crate) fn reset_defaults(live: Live) {
    live.change(|settings| {
        settings.set_text(SELECTION_POPUP_ITEMS, None);
        settings.set_text(COLOR_PICKER_ICON, None);
        settings.set_flag(SELECTION_POPUP_COLORED_ICONS, None);
        settings.set_flag(colors::REMEMBER_HIGHLIGHT_COLOR, None);
    });
}

/// Estimates the floating pill's width in logical DIPs for clamping within the viewport.
fn estimate_pill_width(editable: bool, item_count: usize) -> f32 {
    let padding = PILL_INSET_LEFT
        + if item_count > 0 {
            PILL_INSET_RIGHT
        } else {
            PILL_INSET_LEFT
        };
    // Five circular swatch dots plus the 6th custom color picker icon button.
    let swatches = if editable {
        SWATCHES.len() as f32 * SWATCH_SIZE + SWATCHES.len() as f32 * SWATCH_GAP + PICKER_BTN_SIZE
    } else {
        0.0
    };
    let divider = if editable && item_count > 0 {
        15.0
    } else {
        0.0
    };
    let soft_sep = if item_count >= 2 { 13.0 } else { 0.0 };
    let actions = if item_count > 0 {
        item_count as f32 * ACTION_SIZE + (item_count.saturating_sub(1) as f32) * ACTION_GAP
    } else {
        0.0
    };
    padding + swatches + divider + soft_sep + actions
}

/// Computes `(left, top)` in logical DIPs for a floating popup stack of size `(est_width, height)`,
/// preferring placement above the anchor and flipping below near the top edge.
fn popup_position_for_height(
    anchor: &SelectionPopupAnchor,
    est_width: f32,
    height: f32,
) -> (f32, f32) {
    let top = if anchor.top_y >= height + GAP + MARGIN {
        anchor.top_y - height - GAP
    } else {
        (anchor.bottom_y + GAP).min((anchor.view_h - height - MARGIN).max(MARGIN))
    };
    let max_left = (anchor.view_w - est_width - MARGIN).max(MARGIN);
    let left = (anchor.x - est_width / 2.0).clamp(MARGIN, max_left);
    (left, top)
}

/// Computes `(left, top)` in logical DIPs for a floating pill of width `est_width`, preferring
/// placement above the selection and flipping below when too close to the top edge.
#[cfg(test)]
pub(crate) fn popup_position(anchor: SelectionPopupAnchor, est_width: f32) -> (f32, f32) {
    popup_position_for_height(&anchor, est_width, PILL_HEIGHT)
}

fn svg_data_uri(bytes: &[u8]) -> String {
    format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn comment_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(POPUP_COMMENT_SVG)).clone()
}

fn copy_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(POPUP_COPY_SVG)).clone()
}

fn dictionary_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(POPUP_DICTIONARY_SVG))
        .clone()
}

fn highlight_a_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(POPUP_HIGHLIGHT_A_SVG))
        .clone()
}

fn serif_a_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(POPUP_SERIF_A_SVG)).clone()
}

fn underline_bar_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(POPUP_UNDERLINE_BAR_SVG))
        .clone()
}

fn squiggly_wave_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(POPUP_SQUIGGLY_WAVE_SVG))
        .clone()
}

fn picker_wheel_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(PICKER_WHEEL_SVG)).clone()
}

fn picker_palette_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(PICKER_PALETTE_SVG)).clone()
}

fn picker_dropper_icon_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| svg_data_uri(PICKER_DROPPER_SVG)).clone()
}

fn pin_icon_src(pinned: bool) -> String {
    if pinned {
        static FILLED: OnceLock<String> = OnceLock::new();
        FILLED.get_or_init(|| svg_data_uri(PIN_FILLED_SVG)).clone()
    } else {
        static OUTLINE: OnceLock<String> = OnceLock::new();
        OUTLINE
            .get_or_init(|| svg_data_uri(PIN_OUTLINE_SVG))
            .clone()
    }
}

/// Renders one of the four selectable custom color picker icons at `size` logical DIPs.
pub(crate) fn picker_icon_glyph(icon: ColorPickerIcon, size: f32) -> AnyElement {
    match icon {
        ColorPickerIcon::Grid => {
            let tile = ((size - 8.0) / 2.0).max(4.0);
            let corner = (size * 0.28).clamp(4.0, 8.0);
            let tile_corner = (tile * 0.28).clamp(1.5, 3.0);
            let tile_box = |color: u32| {
                view()
                    .w(px(tile))
                    .h(px(tile))
                    .rounded(px(tile_corner))
                    .bg(Hsla::from(rgb(color)))
            };
            view()
                .w(px(size))
                .h(px(size))
                .rounded(px(corner))
                .border_2()
                .border_color(move || theme().popover_foreground)
                .items_center()
                .justify_center()
                .gap(px(1.5))
                .child(
                    view()
                        .flex_row()
                        .gap(px(1.5))
                        .child(tile_box(GRID_TILE_RED))
                        .child(tile_box(GRID_TILE_YELLOW)),
                )
                .child(
                    view()
                        .flex_row()
                        .gap(px(1.5))
                        .child(tile_box(GRID_TILE_GREEN))
                        .child(tile_box(GRID_TILE_BLUE)),
                )
                .into_element()
        }
        ColorPickerIcon::Wheel => image(picker_wheel_icon_src())
            .w(px(size))
            .h(px(size))
            .object_fit(ResizeMode::Contain)
            .into_element(),
        ColorPickerIcon::Palette => image(picker_palette_icon_src())
            .w(px(size))
            .h(px(size))
            .object_fit(ResizeMode::Contain)
            .into_element(),
        ColorPickerIcon::Dropper => image(picker_dropper_icon_src())
            .w(px(size))
            .h(px(size))
            .object_fit(ResizeMode::Contain)
            .into_element(),
    }
}

/// Live drag state shared between a positioned comment card wrapper and its drag handle surface.
#[derive(Clone, Copy)]
struct CommentDragHandle {
    delta: Signal<(f32, f32)>,
    dragging: Signal<bool>,
    origin: (f32, f32),
    viewport: (f32, f32),
    card_size: (f32, f32),
    pinned_mode: bool,
}

/// Configuration options for rendering one inline Callout Card.
#[derive(Clone, Copy)]
struct CommentCardOptions {
    can_edit: bool,
    pinned_mode: bool,
    force_editing: bool,
    origin: (f32, f32),
    drag: Option<CommentDragHandle>,
    pinned_editing_target: Signal<Option<Target>>,
}

/// Attaches smooth 60fps drag-to-move pointer handling to `el`, updating `drag.delta` live and
/// persisting the moved position into page coordinates (and pinned screen coordinates) on release.
fn attach_comment_drag(
    el: View,
    annotate: AnnotateState,
    target: Target,
    drag: CommentDragHandle,
) -> View {
    let start_pos = stored((0.0_f32, 0.0_f32));
    let clamp_pos = move |raw_x: f32, raw_y: f32| -> (f32, f32) {
        let max_x = (drag.viewport.0 - drag.card_size.0 - MARGIN).max(MARGIN);
        let max_y = (drag.viewport.1 - drag.card_size.1 - MARGIN).max(MARGIN);
        (raw_x.clamp(MARGIN, max_x), raw_y.clamp(MARGIN, max_y))
    };
    let target_release = target;
    el.cursor(Cursor::Grab)
        .style_when(move || drag.dragging.get(), |s| s.cursor(Cursor::Grabbing))
        .claim_touches(TouchClaim::on_move().ask(move |req: &ClaimRequest| {
            let d = req.event.gesture.delta;
            if d.x.0.hypot(d.y.0) >= COMMENT_DRAG_THRESHOLD_PX {
                req.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |ev: &ResponderEvent| {
            let sx = ev.page.x.0 - ev.gesture.delta.x.0;
            let sy = ev.page.y.0 - ev.gesture.delta.y.0;
            start_pos.with(|slot| *slot = (sx, sy));
            let (cx, cy) = clamp_pos(
                drag.origin.0 + (ev.page.x.0 - sx),
                drag.origin.1 + (ev.page.y.0 - sy),
            );
            batch(|| {
                drag.dragging.set(true);
                drag.delta.set((cx - drag.origin.0, cy - drag.origin.1));
            });
        })
        .on_responder_move(move |ev: &ResponderEvent| {
            if !untracked(|| drag.dragging.get()) {
                return;
            }
            let (sx, sy) = start_pos.with(|slot| *slot);
            let (cx, cy) = clamp_pos(
                drag.origin.0 + (ev.page.x.0 - sx),
                drag.origin.1 + (ev.page.y.0 - sy),
            );
            drag.delta.set((cx - drag.origin.0, cy - drag.origin.1));
        })
        .on_responder_release(move |ev: &ResponderEvent| {
            let was_dragging = untracked(|| drag.dragging.get());
            if was_dragging {
                let (sx, sy) = start_pos.with(|slot| *slot);
                let (cx, cy) = clamp_pos(
                    drag.origin.0 + (ev.page.x.0 - sx),
                    drag.origin.1 + (ev.page.y.0 - sy),
                );
                if let Some(pt) = annotate.invert_comment_popup_pos(target_release.page, cx, cy) {
                    annotate.set_comment_popup_pos(&target_release, Some(pt));
                }
                if drag.pinned_mode || untracked(|| annotate.is_comment_pinned(&target_release)) {
                    annotate.set_pinned_comment_screen_pos(&target_release, (cx, cy));
                }
            }
            batch(|| {
                drag.dragging.set(false);
                drag.delta.set((0.0, 0.0));
            });
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            batch(|| {
                drag.dragging.set(false);
                drag.delta.set((0.0, 0.0));
            });
        })
}

/// Arguments for positioning a standalone (unpinned or pinned) draggable Callout Card.
struct DraggableCommentHostArgs<'a> {
    annotate: AnnotateState,
    target: Target,
    annotation: &'a Annotation,
    metrics: callout::CommentPopupMetrics,
    origin: (f32, f32),
    viewport: (f32, f32),
    can_edit: bool,
    pinned_mode: bool,
    force_editing: bool,
    comment_draft_cache: Stored<Option<(Target, String)>>,
    pinned_editing_target: Signal<Option<Target>>,
}

/// Positions a standalone (unpinned or pinned) Callout Card at `origin` with compositor-only
/// translation during live dragging.
fn draggable_comment_card_host(args: DraggableCommentHostArgs<'_>) -> View {
    let delta = signal((0.0_f32, 0.0_f32));
    let dragging = signal(false);
    let card_w = if args.force_editing && args.can_edit {
        args.metrics.edit_width
    } else {
        args.metrics.read_width
    };
    let drag = CommentDragHandle {
        delta,
        dragging,
        origin: args.origin,
        viewport: args.viewport,
        card_size: (card_w, args.metrics.est_height),
        pinned_mode: args.pinned_mode,
    };
    let opts = CommentCardOptions {
        can_edit: args.can_edit,
        pinned_mode: args.pinned_mode,
        force_editing: args.force_editing,
        origin: args.origin,
        drag: Some(drag),
        pinned_editing_target: args.pinned_editing_target,
    };
    let card = build_inline_comment_card(
        args.annotate,
        args.target,
        args.annotation,
        args.metrics,
        opts,
        args.comment_draft_cache,
    );
    view()
        .absolute()
        .left(px(args.origin.0))
        .top(px(args.origin.1))
        .translate_x(move || px(delta.get().0))
        .translate_y(move || px(delta.get().1))
        .style_when(move || dragging.get(), |s| s.z_index(40).opacity(0.96))
        .pointer_events(PointerEvents::Auto)
        .child(card)
}

/// Crisp pin / unpin toggle button rendered inside comment popups (both reading and edit modes).
fn build_pin_button(
    annotate: AnnotateState,
    target: Target,
    card_origin: (f32, f32),
    pinned_editing_target: Signal<Option<Target>>,
    currently_editing: Signal<bool>,
    btn_size: f32,
    icon_size: f32,
) -> impl IntoElement {
    let target_label = target.clone();
    let target_icon = target.clone();
    let target_bg = target.clone();
    let target_border = target.clone();
    let target_press = target;
    let tooltip_label = if untracked(|| annotate.is_comment_pinned(&target_label)) {
        t!("annotate.callout.unpin")
    } else {
        t!("annotate.callout.pin")
    };
    let btn = button()
        .accessibility_label(tooltip_label.clone())
        .on_press(move || {
            let was_editing = untracked(|| currently_editing.get());
            let now_pinned = annotate.toggle_pin_comment(&target_press, card_origin);
            if now_pinned {
                if was_editing {
                    pinned_editing_target.set(Some(target_press.clone()));
                    annotate.set_popup_comment_editing(true);
                } else {
                    annotate.set_popup_comment_open(false);
                }
            } else {
                if untracked(|| pinned_editing_target.get().as_ref() == Some(&target_press)) {
                    pinned_editing_target.set(None);
                }
                if was_editing {
                    annotate.set_popup_comment_editing(false);
                }
            }
        })
        .w(px(btn_size))
        .h(px(btn_size))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .bg(move || {
            if annotate.is_comment_pinned(&target_bg) {
                Hsla::from(rgba(0xFFFF_FFCC))
            } else {
                transparent_black()
            }
        })
        .border_1()
        .border_color(move || {
            if annotate.is_comment_pinned(&target_border) {
                Hsla::from(rgba(0x0000_0028))
            } else {
                transparent_black()
            }
        })
        .hover(|s| s.bg(Hsla::from(rgba(0xFFFF_FFAA))))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(dynamic(move || {
            let pinned = annotate.is_comment_pinned(&target_icon);
            image(pin_icon_src(pinned))
                .w(px(icon_size))
                .h(px(icon_size))
                .object_fit(ResizeMode::Contain)
                .tint_color(if pinned {
                    Hsla::from(rgb(CALLOUT_TEXT_INK))
                } else {
                    Hsla::from(rgb(CALLOUT_MUTED_INK))
                })
                .opacity(if pinned { 1.0 } else { 0.72 })
                .into_element()
        }));
    crate::toolbar_icons::with_tooltip(tooltip_label, btn)
}

/// Persistent overlay layer rendering all comment popups pinned to stay on screen for the active
/// document across scrolling, clicks elsewhere, and other popups.
fn pinned_comments_layer(
    annotate: AnnotateState,
    comment_draft_cache: Stored<Option<(Target, String)>>,
    pinned_editing_target: Signal<Option<Target>>,
) -> impl IntoElement {
    dynamic(move || {
        let pinned = annotate.pinned_comments_for_current_doc();
        if pinned.is_empty() {
            return view().into_element();
        }
        let _maps = annotate.page_maps_snapshot();
        let _rev = annotate.edit_revision();
        let (raw_w, raw_h) = annotate.viewport_size();
        let view_w = raw_w.max(360.0);
        let view_h = raw_h.max(240.0);
        let can_edit_doc = annotate.can_edit_document();
        let local_edit_target = pinned_editing_target.get();
        let active_sel_edit_target = if annotate.popup_comment_editing() {
            annotate
                .selection_popup_anchor()
                .and_then(|anchor| anchor.annotation)
        } else {
            None
        };

        let mut layer = view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::BoxNone);
        for (target, saved_pos) in pinned {
            let Some(annotation) = annotate.annotation_by_target(&target) else {
                continue;
            };
            let can_edit = can_edit_doc && !annotation.locked;
            let force_editing = can_edit
                && (local_edit_target.as_ref() == Some(&target)
                    || active_sel_edit_target.as_ref() == Some(&target));
            let metrics = annotate.comment_popup_metrics(annotation.page, view_w);
            let card_w = if force_editing {
                metrics.edit_width
            } else {
                metrics.read_width
            };
            let max_left = (view_w - card_w - MARGIN).max(MARGIN);
            let max_top = (view_h - metrics.est_height - MARGIN).max(MARGIN);
            let left = saved_pos.0.clamp(MARGIN, max_left);
            let top = saved_pos.1.clamp(MARGIN, max_top);
            layer = layer.child(draggable_comment_card_host(DraggableCommentHostArgs {
                annotate,
                target,
                annotation: &annotation,
                metrics,
                origin: (left, top),
                viewport: (view_w, view_h),
                can_edit,
                pinned_mode: true,
                force_editing,
                comment_draft_cache,
                pinned_editing_target,
            }));
        }
        layer.into_element()
    })
}

/// Absolute pass-through overlay hosting the floating selection, clicked-highlight, and lasso
/// selection popups above the page canvas.
pub(crate) fn selection_popup_overlay(
    annotate: AnnotateState,
    canvas: ElementRef,
    study: StudyState,
    bookmarks: BookmarkState,
) -> impl IntoElement {
    let live = annotate.live_settings();
    let color_slot = signal(BlockColorSlot::Fill);
    let comment_picker_open = signal(false);
    let pinned_editing_target = signal(None::<Target>);
    let last_target = stored(None::<Target>);
    let last_text_anchor = stored(None::<(i32, i32, i32, bool)>);
    let comment_draft_cache = stored(None::<(Target, String)>);
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(pinned_comments_layer(
            annotate,
            comment_draft_cache,
            pinned_editing_target,
        ))
        .child(dynamic(move || {
            let Some(anchor) = annotate.selection_popup_anchor() else {
                last_target.with(|slot| *slot = None);
                last_text_anchor.with(|slot| *slot = None);
                if untracked(|| pinned_editing_target.get().is_none()) {
                    comment_draft_cache.with(|slot| *slot = None);
                }
                if untracked(|| comment_picker_open.get()) {
                    comment_picker_open.set(false);
                }
                return view().into_element();
            };
            if let Some(target) = anchor.annotation.clone() {
                last_text_anchor.with(|slot| *slot = None);
                if untracked(|| comment_picker_open.get()) {
                    comment_picker_open.set(false);
                }
                let target_changed = last_target.with(|slot| {
                    let changed = slot.as_ref() != Some(&target);
                    if changed {
                        *slot = Some(target.clone());
                    }
                    changed
                });
                if target_changed {
                    color_slot.set(BlockColorSlot::Fill);
                    if untracked(|| pinned_editing_target.get().is_none()) {
                        comment_draft_cache.with(|slot| *slot = None);
                    }
                }
                if !untracked(|| annotate.popup_comment_open())
                    && untracked(|| pinned_editing_target.get().is_none())
                {
                    comment_draft_cache.with(|slot| *slot = None);
                }
                let _revision = annotate.edit_revision();
                if target.id == lasso_model::GROUP || anchor.annotation_count > 1 {
                    return lasso_selection_popup(
                        annotate,
                        &anchor,
                        None,
                        comment_draft_cache,
                        pinned_editing_target,
                    );
                }
                let Some(annotation) = annotate.annotation_by_target(&target) else {
                    return view().into_element();
                };
                if !annotation.is_highlight_popup_target() {
                    return lasso_selection_popup(
                        annotate,
                        &anchor,
                        Some((target, &annotation)),
                        comment_draft_cache,
                        pinned_editing_target,
                    );
                }
                let ctx = ClickedHighlightCtx {
                    annotate,
                    canvas,
                    study,
                    bookmarks,
                    anchor: &anchor,
                    target,
                    annotation: &annotation,
                    color_slot,
                    comment_draft_cache,
                    pinned_editing_target,
                };
                return clicked_highlight_popup(ctx);
            }
            last_target.with(|slot| *slot = None);
            if untracked(|| pinned_editing_target.get().is_none()) {
                comment_draft_cache.with(|slot| *slot = None);
            }
            let anchor_key = (
                anchor.x.round() as i32,
                anchor.top_y.round() as i32,
                anchor.bottom_y.round() as i32,
                anchor.block,
            );
            let anchor_changed = last_text_anchor.with(|slot| {
                let changed = *slot != Some(anchor_key);
                if changed {
                    *slot = Some(anchor_key);
                }
                changed
            });
            if anchor_changed && untracked(|| comment_picker_open.get()) {
                comment_picker_open.set(false);
            }
            let visible_items: Vec<PopupItem> = live
                .read(enabled_items)
                .into_iter()
                .filter(|item| {
                    (anchor.editable || !item.requires_editable())
                        && (!anchor.block || item.supports_block())
                })
                .collect();
            if !anchor.editable && visible_items.is_empty() {
                return view().into_element();
            }
            let picker_open = comment_picker_open.get() && anchor.editable;
            let picker_icon = live.read(selected_picker_icon);
            let est_width =
                estimate_pill_width(anchor.editable, visible_items.len()).max(if picker_open {
                    CALLOUT_PICKER_WIDTH
                } else {
                    0.0
                });
            let total_height = if picker_open {
                PILL_HEIGHT + STACK_GAP + CALLOUT_PICKER_HEIGHT
            } else {
                PILL_HEIGHT
            };
            let (left, mut top) = popup_position_for_height(&anchor, est_width, PILL_HEIGHT);
            if picker_open {
                top = top.min((anchor.view_h - total_height - MARGIN).max(MARGIN));
            }
            let pill = build_pill(
                annotate,
                canvas,
                study,
                bookmarks,
                &anchor,
                picker_icon,
                comment_picker_open,
                &visible_items,
            );
            let with_menu = attach_customization_menu(live, pill);
            let mut stack = view()
                .absolute()
                .left(px(left))
                .top(px(top))
                .items_center()
                .gap(px(STACK_GAP))
                .pointer_events(PointerEvents::BoxNone)
                .child(view().pointer_events(PointerEvents::Auto).child(with_menu));
            if picker_open {
                stack = stack.child(view().pointer_events(PointerEvents::Auto).child(
                    build_callout_picker_pill(annotate, canvas, comment_picker_open),
                ));
            }
            stack.into_element()
        }))
}

/// Floating sub-pill showing all 9 colorful callout comment types directly beneath the main
/// text-selection pill when the user clicks the single Comment icon.
fn build_callout_picker_pill(
    annotate: AnnotateState,
    canvas: ElementRef,
    comment_picker_open: Signal<bool>,
) -> View {
    let pack = annotate.comment_icon_pack();
    CommentKind::ALL.into_iter().fold(
        view()
            .flex_row()
            .items_center()
            .h(px(CALLOUT_PICKER_HEIGHT))
            .px(px(10.0))
            .gap(px(4.0))
            .rounded_full()
            .bg(move || theme().popover)
            .border_1()
            .border_color(move || theme().border)
            .shadow_lg()
            .label(t!("annotate.callout.picker_label")),
        |row, kind| {
            let label = t!(kind.label_key());
            let bg = kind.card_bg();
            let border = kind.card_border();
            let btn = button()
                .accessibility_label(label.clone())
                .on_press(move || {
                    comment_picker_open.set(false);
                    annotate.set_pending_callout_icon(Some(kind));
                    canvas.command(
                        "markWithColor",
                        serde_json::json!({
                            "kind": "highlight",
                            "color": colors_model::hex(kind.highlight_hex()),
                            "note": true,
                            "icon": kind.pdf_name(),
                        }),
                    );
                })
                .w(px(34.0))
                .h(px(34.0))
                .rounded(px(8.0))
                .items_center()
                .justify_center()
                .hover(move |s| {
                    s.bg(Hsla::from(rgb(bg)))
                        .border_1()
                        .border_color(Hsla::from(rgb(border)))
                })
                .active(|s| s.opacity(0.80))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(kind.icon_view_for(pack, 24.0));
            row.child(crate::toolbar_icons::with_tooltip(label, btn))
        },
    )
}

/// Renders the floating action pill for a Lasso / Ink / Shape annotation selection: 5 crisp color
/// swatches + custom color picker on the left, hairline divider, and Rotate (-15°, +15°, 90°),
/// Thinner/Thicker (when strokes/borders have width), Duplicate, Copy, and Delete on the right.
fn lasso_selection_popup(
    annotate: AnnotateState,
    anchor: &SelectionPopupAnchor,
    single_target: Option<(Target, &Annotation)>,
    comment_draft_cache: Stored<Option<(Target, String)>>,
    pinned_editing_target: Signal<Option<Target>>,
) -> AnyElement {
    let live = annotate.live_settings();
    let picker_icon = live.read(selected_picker_icon);
    let (sel_count, can_rotate, has_width) = annotate.selected_annotations_info();
    if sel_count == 0 && single_target.is_none() {
        return view().into_element();
    }
    let can_edit = anchor.editable;
    let target_pinned = single_target
        .as_ref()
        .is_some_and(|(t, _)| annotate.is_comment_pinned(t));
    let comment_open = single_target.is_some() && annotate.popup_comment_open() && !target_pinned;
    if single_target.is_some() && annotate.popup_comment_open() && target_pinned {
        return view().into_element();
    }
    if comment_open && let Some((ref target, annotation)) = single_target {
        let editable_annot = can_edit && !annotation.locked;
        let start_editing = (annotate.popup_comment_editing()
            || annotation.contents.trim().is_empty())
            && editable_annot;
        if !start_editing {
            let live_anchor = annotate.live_anchor_for_annotation(annotation, anchor);
            let metrics = annotate.comment_popup_metrics(annotation.page, live_anchor.view_w);
            let (left, top) = annotate
                .dragged_screen_pos_for_comment(
                    target,
                    metrics.read_width,
                    metrics.est_height,
                    live_anchor.view_w,
                    live_anchor.view_h,
                )
                .unwrap_or_else(|| {
                    popup_position_for_height(&live_anchor, metrics.read_width, metrics.est_height)
                });
            return draggable_comment_card_host(DraggableCommentHostArgs {
                annotate,
                target: target.clone(),
                annotation,
                metrics,
                origin: (left, top),
                viewport: (live_anchor.view_w, live_anchor.view_h),
                can_edit: editable_annot,
                pinned_mode: false,
                force_editing: false,
                comment_draft_cache,
                pinned_editing_target,
            })
            .into_element();
        }
    }

    let comment_metrics = single_target
        .as_ref()
        .map(|(_, annotation)| annotate.comment_popup_metrics(annotation.page, anchor.view_w));
    let mut action_count = 1usize; // Copy is always available.
    if can_edit {
        action_count += 5; // Rotate -15, +15, 90, Duplicate, Delete
        if has_width {
            action_count += 2; // Thinner, Thicker
        }
    }
    let card_w = comment_metrics.map_or(COMMENT_CARD_WIDTH, |m| m.edit_width);
    let card_h = comment_metrics.map_or(COMMENT_CARD_HEIGHT, |m| m.est_height);
    let est_width =
        estimate_pill_width(can_edit, action_count).max(if comment_open { card_w } else { 0.0 });
    let (left, mut top) = popup_position_for_height(anchor, est_width, PILL_HEIGHT);
    if comment_open {
        let total_height = PILL_HEIGHT + STACK_GAP + card_h;
        top = top.min((anchor.view_h - total_height - MARGIN).max(MARGIN));
    }

    let mut pill = view()
        .pointer_events(PointerEvents::Auto)
        .flex_row()
        .items_center()
        .h(px(PILL_HEIGHT))
        .pl(px(PILL_INSET_LEFT))
        .pr(px(PILL_INSET_RIGHT))
        .gap(px(7.0))
        .rounded_full()
        .bg(move || theme().popover)
        .border_1()
        .border_color(pill_hairline_border())
        .shadow_lg();

    if can_edit {
        let mut swatches = view().flex_row().items_center().gap(px(SWATCH_GAP));
        for (color, label_key) in LASSO_SWATCHES {
            let label = t!(label_key);
            let btn = button()
                .accessibility_label(label.clone())
                .on_press(move || annotate.recolor_selection_hex(color))
                .w(px(SWATCH_SIZE))
                .h(px(SWATCH_SIZE))
                .rounded_full()
                .bg(Hsla::from(rgb(color)))
                .border_1()
                .border_color(Hsla::from(rgba(0x0000_0026)))
                .shadow_sm()
                .hover(|s| s.border_2().border_color(move || theme().ring))
                .active(|s| s.opacity(0.85))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring));
            swatches = swatches.child(crate::toolbar_icons::with_tooltip(label, btn));
        }
        let custom_label = t!("annotate.popup.item.custom_color");
        let custom_btn = button()
            .accessibility_label(custom_label.clone())
            .on_press(move || annotate.pick_for_selection())
            .w(px(PICKER_BTN_SIZE))
            .h(px(PICKER_BTN_SIZE))
            .rounded(px(7.0))
            .items_center()
            .justify_center()
            .hover(|s| s.bg(move || theme().accent))
            .active(|s| s.opacity(0.80))
            .focus_visible(|s| s.border_1().border_color(move || theme().ring))
            .child(picker_icon_glyph(picker_icon, PICKER_ICON_SIZE));
        swatches = swatches.child(crate::toolbar_icons::with_tooltip(custom_label, custom_btn));
        pill = pill
            .child(swatches)
            .child(view().w(px(1.0)).h(px(24.0)).bg(move || theme().border));
    }

    let mut actions = view().flex_row().items_center().gap(px(ACTION_GAP));
    if can_edit {
        actions = actions
            .child(lasso_pill_action(
                "annotate.lasso.rotate_left_15",
                !can_rotate,
                false,
                move || annotate.rotate_selection(-15.0),
                text("↺")
                    .text_size(px(19.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().popover_foreground),
            ))
            .child(lasso_pill_action(
                "annotate.lasso.rotate_right_15",
                !can_rotate,
                false,
                move || annotate.rotate_selection(15.0),
                text("↻")
                    .text_size(px(19.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().popover_foreground),
            ))
            .child(lasso_pill_action(
                "annotate.lasso.rotate_90",
                !can_rotate,
                false,
                move || annotate.rotate_selection(90.0),
                text("90°")
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().popover_foreground),
            ));
        if has_width {
            actions = actions
                .child(lasso_pill_action(
                    "command.thinner",
                    false,
                    false,
                    move || annotate.scale_selection_width(lasso_model::THINNER),
                    view()
                        .w(px(16.0))
                        .h(px(16.0))
                        .items_center()
                        .justify_center()
                        .child(
                            view()
                                .w(px(14.0))
                                .h(px(1.5))
                                .rounded_full()
                                .bg(move || theme().popover_foreground),
                        ),
                ))
                .child(lasso_pill_action(
                    "command.thicker",
                    false,
                    false,
                    move || annotate.scale_selection_width(lasso_model::THICKER),
                    view()
                        .w(px(16.0))
                        .h(px(16.0))
                        .items_center()
                        .justify_center()
                        .child(
                            view()
                                .w(px(14.0))
                                .h(px(4.5))
                                .rounded_full()
                                .bg(move || theme().popover_foreground),
                        ),
                ));
        }
        actions = actions.child(lasso_pill_action(
            "command.duplicate_selection",
            false,
            false,
            move || annotate.duplicate_selection(),
            text("⧉")
                .text_size(px(18.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        ));
    }

    actions = actions.child(lasso_pill_action(
        "annotate.popup.item.copy",
        false,
        false,
        move || {
            annotate.copy_selected();
        },
        image(copy_icon_src())
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .object_fit(ResizeMode::Contain)
            .tint_color(move || theme().popover_foreground),
    ));

    if can_edit {
        actions = actions.child(lasso_pill_action(
            "command.delete_annotations",
            false,
            true,
            move || {
                annotate.delete_selected();
                annotate.dismiss_selection_popup();
            },
            shell_icon(ShellIcon::Trash, POPUP_SVG_ICON_SIZE, move || {
                theme().destructive
            }),
        ));
    }

    let pill = pill.child(actions);
    let with_menu = attach_lasso_context_menu(annotate, can_edit, can_rotate, pill);

    let mut stack = view()
        .absolute()
        .left(px(left))
        .top(px(top))
        .items_center()
        .gap(px(STACK_GAP))
        .pointer_events(PointerEvents::BoxNone)
        .child(view().pointer_events(PointerEvents::Auto).child(with_menu));

    if comment_open && let Some((target, annotation)) = single_target {
        let metrics = comment_metrics
            .unwrap_or_else(|| annotate.comment_popup_metrics(annotation.page, anchor.view_w));
        let card_origin = (left, top + PILL_HEIGHT + STACK_GAP);
        let opts = CommentCardOptions {
            can_edit: can_edit && !annotation.locked,
            pinned_mode: false,
            force_editing: false,
            origin: card_origin,
            drag: None,
            pinned_editing_target,
        };
        stack = stack.child(view().pointer_events(PointerEvents::Auto).child(
            build_inline_comment_card(
                annotate,
                target,
                annotation,
                metrics,
                opts,
                comment_draft_cache,
            ),
        ));
    }

    stack.into_element()
}

/// One crisp icon button with tooltip & disabled support inside the Lasso floating pill.
fn lasso_pill_action(
    label_key: &'static str,
    disabled: bool,
    destructive: bool,
    on_press: impl Fn() + 'static,
    glyph: impl IntoElement,
) -> impl IntoElement {
    let label = t!(label_key);
    let base = button()
        .accessibility_label(label.clone())
        .disabled(disabled)
        .on_press(on_press)
        .w(px(ACTION_SIZE))
        .h(px(ACTION_SIZE))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .active(|s| s.opacity(0.75))
        .disabled_style(|s| s.opacity(0.35))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(glyph);
    let styled = if destructive {
        base.hover(|s| s.bg(Hsla::from(rgba(0xDC26_2622))))
    } else {
        base.hover(|s| s.bg(move || theme().accent))
    };
    crate::toolbar_icons::with_tooltip(label, styled)
}

/// Right-click context menu on the Lasso selection floating pill (Rotate -90°, +90°, 180°, Cut,
/// Copy, Duplicate, Delete).
fn attach_lasso_context_menu(
    annotate: AnnotateState,
    can_edit: bool,
    can_rotate: bool,
    pill: View,
) -> impl IntoElement {
    let mut menu = context_menu()
        .trigger(pill)
        .popup_class(crate::shell::app_menu::MENU_POPUP_CLASS)
        .popup_style(crate::shell::app_menu::menu_popup_style(224.0, 380.0));
    if can_edit && can_rotate {
        menu = menu
            .child(highlight_menu_row(
                "annotate.lasso.rotate_left_90",
                false,
                move || annotate.rotate_selection(-90.0),
            ))
            .child(highlight_menu_row(
                "annotate.lasso.rotate_right_90",
                false,
                move || annotate.rotate_selection(90.0),
            ))
            .child(highlight_menu_row(
                "annotate.lasso.rotate_180",
                false,
                move || annotate.rotate_selection(180.0),
            ))
            .child(
                menu_separator()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(move || theme().border),
            );
    }
    if can_edit {
        menu = menu.child(highlight_menu_row(
            "command.cut_annotations",
            false,
            move || {
                annotate.cut();
                annotate.dismiss_selection_popup();
            },
        ));
    }
    menu = menu.child(highlight_menu_row(
        "annotate.popup.item.copy",
        false,
        move || annotate.copy_selected(),
    ));
    if can_edit {
        menu = menu
            .child(highlight_menu_row(
                "command.duplicate_selection",
                false,
                move || annotate.duplicate_selection(),
            ))
            .child(
                menu_separator()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(move || theme().border),
            )
            .child(highlight_menu_row(
                "command.delete_annotations",
                false,
                move || {
                    annotate.delete_selected();
                    annotate.dismiss_selection_popup();
                },
            ));
    }
    menu
}

/// Returns whether an annotation's RGB channel matches `swatch_hex` within floating-point tolerance.
fn rgb_near(actual: Option<[f32; 3]>, swatch_hex: u32) -> bool {
    let Some(color) = actual else {
        return false;
    };
    let swatch = colors_model::ToolStyle::new(swatch_hex, 1.0).rgb();
    (color[0] - swatch[0]).abs() < 0.04
        && (color[1] - swatch[1]).abs() < 0.04
        && (color[2] - swatch[2]).abs() < 0.04
}

/// Borrowed context for rendering the clicked-highlight floating popup stack.
struct ClickedHighlightCtx<'a> {
    annotate: AnnotateState,
    canvas: ElementRef,
    study: StudyState,
    bookmarks: BookmarkState,
    anchor: &'a SelectionPopupAnchor,
    target: Target,
    annotation: &'a Annotation,
    color_slot: Signal<BlockColorSlot>,
    comment_draft_cache: Stored<Option<(Target, String)>>,
    pinned_editing_target: Signal<Option<Target>>,
}

/// Derived state for one render of a clicked-highlight floating pill.
struct ClickedHighlightState {
    can_edit: bool,
    is_block: bool,
    slot: BlockColorSlot,
    active_color: Option<[f32; 3]>,
    current_markup_kind: Option<Markup>,
    picker_icon: ColorPickerIcon,
    comment_open: bool,
}

/// Renders the floating popup stack for a clicked text highlight or block highlight: main pill
/// (5 swatches + custom picker + student/researcher/teacher actions), optional block-highlight
/// shape/fill/edge sub-pill bar, and optional inline quick-comment card.
fn clicked_highlight_popup(ctx: ClickedHighlightCtx<'_>) -> AnyElement {
    let live = ctx.annotate.live_settings();
    let picker_icon = live.read(selected_picker_icon);
    let block_shape = ctx.annotation.block_highlight;
    let is_block = block_shape.is_some();
    let can_edit = ctx.anchor.editable && !ctx.annotation.locked;
    let target_pinned = ctx.annotate.is_comment_pinned(&ctx.target);
    let raw_comment_open = ctx.annotate.popup_comment_open();
    let comment_open = raw_comment_open && !target_pinned;
    let comment_editing = ctx.annotate.popup_comment_editing();
    let start_editing = (comment_editing || ctx.annotation.contents.trim().is_empty()) && can_edit;
    let live_anchor = if comment_open {
        ctx.annotate
            .live_anchor_for_annotation(ctx.annotation, ctx.anchor)
    } else {
        ctx.anchor.clone()
    };
    let comment_metrics = ctx
        .annotate
        .comment_popup_metrics(ctx.annotation.page, live_anchor.view_w);
    if raw_comment_open && target_pinned && !start_editing {
        // Already displayed on screen by `pinned_comments_layer` (avoid duplicate reading card).
        return view().into_element();
    }
    if comment_open && !start_editing {
        let (left, top) = ctx
            .annotate
            .dragged_screen_pos_for_comment(
                &ctx.target,
                comment_metrics.read_width,
                comment_metrics.est_height,
                live_anchor.view_w,
                live_anchor.view_h,
            )
            .unwrap_or_else(|| {
                popup_position_for_height(
                    &live_anchor,
                    comment_metrics.read_width,
                    comment_metrics.est_height,
                )
            });
        return draggable_comment_card_host(DraggableCommentHostArgs {
            annotate: ctx.annotate,
            target: ctx.target,
            annotation: ctx.annotation,
            metrics: comment_metrics,
            origin: (left, top),
            viewport: (live_anchor.view_w, live_anchor.view_h),
            can_edit,
            pinned_mode: false,
            force_editing: false,
            comment_draft_cache: ctx.comment_draft_cache,
            pinned_editing_target: ctx.pinned_editing_target,
        })
        .into_element();
    }
    let slot = if is_block {
        ctx.color_slot.get()
    } else {
        BlockColorSlot::Fill
    };
    let current_markup_kind = match ctx.annotation.shape {
        Shape::Markup(kind, _) => Some(kind),
        _ => None,
    };
    let active_color = if is_block {
        match slot {
            BlockColorSlot::Fill => ctx.annotation.fill,
            BlockColorSlot::Edge => ctx.annotation.style.color,
        }
    } else {
        ctx.annotation.style.color
    };

    let state = ClickedHighlightState {
        can_edit,
        is_block,
        slot,
        active_color,
        current_markup_kind,
        picker_icon,
        comment_open,
    };

    let action_count = if can_edit { 7 } else { 6 };
    let est_width = estimate_pill_width(can_edit, action_count).max(if comment_open {
        comment_metrics.edit_width
    } else {
        0.0
    });
    let base_height = if is_block && can_edit {
        PILL_HEIGHT + STACK_GAP + SHAPE_BAR_HEIGHT
    } else {
        PILL_HEIGHT
    };
    let (left, mut top) = popup_position_for_height(&live_anchor, est_width, base_height);
    if comment_open {
        let total_height = base_height + STACK_GAP + comment_metrics.est_height;
        top = top.min((live_anchor.view_h - total_height - MARGIN).max(MARGIN));
    }

    let pill = build_clicked_highlight_pill(&ctx, &state);
    let with_menu = attach_highlight_context_menu(&ctx, current_markup_kind, pill);

    let mut stack = view()
        .absolute()
        .left(px(left))
        .top(px(top))
        .items_center()
        .gap(px(STACK_GAP))
        .pointer_events(PointerEvents::BoxNone)
        .child(view().pointer_events(PointerEvents::Auto).child(with_menu));

    if let Some(active_shape) = block_shape
        && can_edit
    {
        stack = stack.child(view().pointer_events(PointerEvents::Auto).child(
            build_block_shape_bar(
                ctx.annotate,
                ctx.target.clone(),
                active_shape,
                ctx.color_slot,
                slot,
                active_color.is_none(),
            ),
        ));
    }

    if comment_open {
        let card_origin = (left, top + base_height + STACK_GAP);
        let opts = CommentCardOptions {
            can_edit,
            pinned_mode: false,
            force_editing: false,
            origin: card_origin,
            drag: None,
            pinned_editing_target: ctx.pinned_editing_target,
        };
        stack = stack.child(view().pointer_events(PointerEvents::Auto).child(
            build_inline_comment_card(
                ctx.annotate,
                ctx.target,
                ctx.annotation,
                comment_metrics,
                opts,
                ctx.comment_draft_cache,
            ),
        ));
    }

    stack.into_element()
}

/// Builds the main floating pill for a clicked highlight: swatches + custom picker on the left,
/// hairline divider, and Comment, Copy, Flashcard, Dictionary, Bookmark, Sidebar, Delete on the right.
fn build_clicked_highlight_pill(
    ctx: &ClickedHighlightCtx<'_>,
    state: &ClickedHighlightState,
) -> View {
    let annotate = ctx.annotate;
    let canvas = ctx.canvas;
    let study = ctx.study;
    let bookmarks = ctx.bookmarks;
    let target = &ctx.target;
    let annotation = ctx.annotation;
    let can_edit = state.can_edit;
    let is_block = state.is_block;
    let slot = state.slot;
    let active_color = state.active_color;
    let current_markup_kind = state.current_markup_kind;
    let picker_icon = state.picker_icon;
    let comment_open = state.comment_open;

    let mut pill = view()
        .pointer_events(PointerEvents::Auto)
        .flex_row()
        .items_center()
        .h(px(PILL_HEIGHT))
        .pl(px(PILL_INSET_LEFT))
        .pr(px(PILL_INSET_RIGHT))
        .gap(px(7.0))
        .rounded_full()
        .bg(move || theme().popover)
        .border_1()
        .border_color(pill_hairline_border())
        .shadow_lg();

    if can_edit {
        let mut swatches = view().flex_row().items_center().gap(px(SWATCH_GAP));
        for (color, label_key) in SWATCHES {
            let selected = rgb_near(active_color, color);
            let target_btn = target.clone();
            let btn = button()
                .accessibility_label(t!(label_key))
                .on_press(move || {
                    if is_block {
                        match slot {
                            BlockColorSlot::Fill => {
                                annotate.set_target_block_fill(&target_btn, Some(color));
                            }
                            BlockColorSlot::Edge => {
                                annotate.set_target_block_edge(&target_btn, Some(color));
                            }
                        }
                    } else {
                        annotate.recolor_target_highlight(&target_btn, color);
                    }
                })
                .w(px(SWATCH_SIZE))
                .h(px(SWATCH_SIZE))
                .rounded_full()
                .bg(Hsla::from(rgb(color)))
                .shadow_sm()
                .hover(|s| s.border_2().border_color(move || theme().ring))
                .active(|s| s.opacity(0.85))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring));
            let btn = if selected {
                btn.border_2().border_color(move || theme().foreground)
            } else {
                btn.border_1().border_color(Hsla::from(rgba(0x0000_0026)))
            };
            swatches = swatches.child(btn);
        }

        let target_pick = target.clone();
        let target_slot = if is_block {
            match slot {
                BlockColorSlot::Fill => TargetColorSlot::BlockFill,
                BlockColorSlot::Edge => TargetColorSlot::BlockEdge,
            }
        } else {
            TargetColorSlot::Highlight
        };
        let color_tool = if is_block {
            match slot {
                BlockColorSlot::Fill => ColorTool::Highlight,
                BlockColorSlot::Edge => ColorTool::Shape,
            }
        } else {
            match current_markup_kind {
                Some(Markup::Underline) => ColorTool::Underline,
                Some(Markup::Squiggly) => ColorTool::Squiggly,
                Some(Markup::StrikeOut) => ColorTool::StrikeOut,
                _ => ColorTool::Highlight,
            }
        };
        swatches = swatches.child(
            button()
                .accessibility_label(t!("annotate.popup.item.custom_color"))
                .on_press(move || {
                    annotate.pick_for_target(target_pick.clone(), target_slot, color_tool);
                })
                .w(px(PICKER_BTN_SIZE))
                .h(px(PICKER_BTN_SIZE))
                .rounded(px(7.0))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.80))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(picker_icon_glyph(picker_icon, PICKER_ICON_SIZE)),
        );
        pill = pill
            .child(swatches)
            .child(view().w(px(1.0)).h(px(24.0)).bg(move || theme().border));
    }

    let live = annotate.live_settings();
    let has_comment = !annotation.contents.trim().is_empty();
    let callout_kind = CommentKind::from_pdf_name(&annotation.icon);
    let comment_glyph: AnyElement = if let Some(kind) = callout_kind {
        kind.icon_view_for(annotate.comment_icon_pack(), 24.0)
            .into_element()
    } else {
        image(comment_icon_src())
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .object_fit(ResizeMode::Contain)
            .tint_color(move || popup_action_tint(live, IconAccent::Emerald))
            .into_element()
    };
    let comment_icon = view()
        .relative()
        .w(px(POPUP_SVG_ICON_SIZE))
        .h(px(POPUP_SVG_ICON_SIZE))
        .items_center()
        .justify_center()
        .child(comment_glyph);
    let comment_icon = if has_comment {
        comment_icon.child(
            view()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .bg(move || theme().primary),
        )
    } else {
        comment_icon
    };

    let target_copy = target.clone();
    let target_sidebar = target.clone();
    let target_delete = target.clone();

    let mut actions = view()
        .flex_row()
        .items_center()
        .gap(px(ACTION_GAP))
        .child(highlight_pill_action(
            "annotate.popup.item.comment",
            comment_open,
            false,
            move || {
                let next = !untracked(|| annotate.popup_comment_open());
                annotate.set_popup_comment_open(next);
                annotate.set_popup_comment_editing(next && can_edit);
            },
            comment_icon,
        ))
        .child(highlight_pill_action(
            "annotate.popup.item.copy",
            false,
            false,
            move || {
                annotate.copy_target_quote(&target_copy);
                dismiss_soon(annotate);
            },
            image(copy_icon_src())
                .w(px(POPUP_SVG_ICON_SIZE))
                .h(px(POPUP_SVG_ICON_SIZE))
                .object_fit(ResizeMode::Contain)
                .tint_color(move || popup_action_tint(live, IconAccent::Blue)),
        ))
        .child(highlight_pill_action(
            "annotate.popup.action.flashcard",
            false,
            false,
            move || {
                study.open_flashcard();
                dismiss_soon(annotate);
            },
            text("⊞")
                .text_size(px(24.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        ))
        .child(highlight_pill_action(
            "annotate.popup.item.dictionary",
            false,
            false,
            move || {
                study.open_dictionary();
                dismiss_soon(annotate);
            },
            text("Aa")
                .text_size(px(19.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        ))
        .child(highlight_pill_action(
            "annotate.popup.item.bookmark",
            false,
            false,
            move || {
                bookmarks.run(BookmarkAction::Add, canvas);
                dismiss_soon(annotate);
            },
            shell_icon(ShellIcon::RailFavorites, POPUP_SVG_ICON_SIZE, move || {
                theme().popover_foreground
            }),
        ))
        .child(highlight_pill_action(
            "annotate.popup.action.open_sidebar",
            false,
            false,
            move || {
                annotate.open_in_sidebar(&target_sidebar);
            },
            shell_icon(ShellIcon::SidebarRight, POPUP_SVG_ICON_SIZE, move || {
                theme().popover_foreground
            }),
        ));

    if can_edit {
        actions = actions.child(highlight_pill_action(
            "annotate.popup.action.delete",
            false,
            true,
            move || {
                annotate.delete_target(&target_delete);
            },
            shell_icon(ShellIcon::Trash, POPUP_SVG_ICON_SIZE, move || {
                theme().destructive
            }),
        ));
    }

    pill.child(actions)
}

/// Schedules immediate dismissal of the floating popup on the next tick.
fn dismiss_soon(annotate: AnnotateState) {
    drop(set_timeout(Duration::ZERO, move || {
        annotate.dismiss_selection_popup();
    }));
}

/// One crisp icon button inside the clicked-highlight pill.
fn highlight_pill_action(
    label_key: &'static str,
    active: bool,
    destructive: bool,
    on_press: impl Fn() + 'static,
    glyph: impl IntoElement,
) -> impl IntoElement {
    let base = button()
        .accessibility_label(t!(label_key))
        .on_press(on_press)
        .w(px(ACTION_SIZE))
        .h(px(ACTION_SIZE))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(glyph);
    let base = if active {
        base.bg(move || theme().muted)
    } else {
        base
    };
    if destructive {
        base.hover(|s| s.bg(Hsla::from(rgba(0xDC26_2622))))
    } else {
        base.hover(|s| s.bg(move || theme().accent))
    }
}

/// Compact floating sub-pill docked below the main pill for clicked block highlights:
/// `Fill` | `Edge` channel toggle, 4 shape buttons (`Rectangle`, `RoundedRect`, `Oval`, `Cloud`),
/// and a `None` swatch button (`∅`) to clear the active fill or border color.
fn build_block_shape_bar(
    annotate: AnnotateState,
    target: Target,
    active_shape: BlockHighlightShape,
    color_slot: Signal<BlockColorSlot>,
    slot: BlockColorSlot,
    is_none: bool,
) -> View {
    let slot_pill = view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded_full()
        .bg(move || theme().muted)
        .child(slot_toggle_button(
            "annotate.popup.slot.fill",
            slot == BlockColorSlot::Fill,
            move || color_slot.set(BlockColorSlot::Fill),
        ))
        .child(slot_toggle_button(
            "annotate.popup.slot.edge",
            slot == BlockColorSlot::Edge,
            move || color_slot.set(BlockColorSlot::Edge),
        ));

    let shapes = BlockHighlightShape::ALL.into_iter().fold(
        view().flex_row().items_center().gap(px(4.0)),
        |row, shape| {
            let selected = shape == active_shape;
            let target_shape = target.clone();
            let btn = button()
                .accessibility_label(t!(block_shape_label_key(shape)))
                .on_press(move || annotate.set_target_block_shape(&target_shape, shape))
                .w(px(28.0))
                .h(px(26.0))
                .rounded(px(6.0))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(block_shape_glyph(shape));
            let btn = if selected {
                btn.bg(move || theme().muted)
                    .border_1()
                    .border_color(move || theme().ring)
            } else {
                btn
            };
            row.child(btn)
        },
    );

    let target_none = target;
    let none_btn = button()
        .accessibility_label(t!("annotate.popup.color.none"))
        .on_press(move || match slot {
            BlockColorSlot::Fill => annotate.set_target_block_fill(&target_none, None),
            BlockColorSlot::Edge => annotate.set_target_block_edge(&target_none, None),
        })
        .w(px(24.0))
        .h(px(24.0))
        .rounded_full()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(move || {
            if is_none {
                theme().ring
            } else {
                theme().border
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text("∅")
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        );
    let none_btn = if is_none {
        none_btn.bg(move || theme().muted)
    } else {
        none_btn
    };

    view()
        .flex_row()
        .items_center()
        .h(px(SHAPE_BAR_HEIGHT))
        .px(px(10.0))
        .gap(px(8.0))
        .rounded_full()
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_lg()
        .child(slot_pill)
        .child(view().w(px(1.0)).h(px(16.0)).bg(move || theme().border))
        .child(shapes)
        .child(view().w(px(1.0)).h(px(16.0)).bg(move || theme().border))
        .child(none_btn)
}

/// One segment of the compact `Fill` | `Edge` mini-pill toggle.
fn slot_toggle_button(
    label_key: &'static str,
    active: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let btn = button()
        .accessibility_label(t!(label_key))
        .on_press(on_press)
        .h(px(22.0))
        .px(px(8.0))
        .rounded_full()
        .items_center()
        .justify_center()
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(move || t!(label_key))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if active {
                        theme().popover_foreground
                    } else {
                        theme().muted_foreground
                    }
                }),
        );
    if active {
        btn.bg(move || theme().background).shadow_sm()
    } else {
        btn.hover(|s| s.bg(move || theme().accent))
    }
}

/// Localization key for a [`BlockHighlightShape`].
const fn block_shape_label_key(shape: BlockHighlightShape) -> &'static str {
    match shape {
        BlockHighlightShape::Rectangle => "annotate.popup.shape.rectangle",
        BlockHighlightShape::RoundedRect => "annotate.popup.shape.rounded_rect",
        BlockHighlightShape::Oval => "annotate.popup.shape.oval",
        BlockHighlightShape::Cloud => "annotate.popup.shape.cloud",
    }
}

/// Crisp miniature shape icon for the block-highlight shape bar.
fn block_shape_glyph(shape: BlockHighlightShape) -> AnyElement {
    match shape {
        BlockHighlightShape::Rectangle => view()
            .w(px(16.0))
            .h(px(12.0))
            .border_1()
            .border_color(move || theme().popover_foreground)
            .into_element(),
        BlockHighlightShape::RoundedRect => view()
            .w(px(16.0))
            .h(px(12.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(move || theme().popover_foreground)
            .into_element(),
        BlockHighlightShape::Oval => view()
            .w(px(17.0))
            .h(px(12.0))
            .rounded_full()
            .border_1()
            .border_color(move || theme().popover_foreground)
            .into_element(),
        BlockHighlightShape::Cloud => text("☁")
            .text_size(px(15.0))
            .text_color(move || theme().popover_foreground)
            .into_element(),
    }
}

/// Converts a UTF-16 code-unit offset into a safe UTF-8 byte boundary inside `text`.
fn utf16_to_byte(text: &str, utf16_offset: u32) -> usize {
    let mut units = 0u32;
    for (byte_idx, ch) in text.char_indices() {
        if units >= utf16_offset {
            return byte_idx;
        }
        units = units.saturating_add(ch.len_utf16() as u32);
    }
    text.len()
}

/// Counts the number of UTF-16 code units in `slice`.
fn utf16_len(slice: &str) -> u32 {
    slice.encode_utf16().count() as u32
}

/// Returns `true` when `before` and `after` immediately surround a span with `marker`.
fn is_outer_wrapped(before: &str, after: &str, marker: &str) -> bool {
    match marker {
        "*" => {
            let before_stars = before.bytes().rev().take_while(|&b| b == b'*').count();
            let after_stars = after.bytes().take_while(|&b| b == b'*').count();
            before_stars % 2 == 1 && after_stars % 2 == 1
        }
        "**" => {
            let before_stars = before.bytes().rev().take_while(|&b| b == b'*').count();
            let after_stars = after.bytes().take_while(|&b| b == b'*').count();
            before_stars >= 2 && after_stars >= 2
        }
        _ => !marker.is_empty() && before.ends_with(marker) && after.starts_with(marker),
    }
}

/// Returns `true` if `s` contains any odd-length run of `*` bytes (a standalone italic `*`
/// delimiter rather than only `**` bold pairs).
fn has_standalone_star(s: &str) -> bool {
    let mut run = 0usize;
    for b in s.bytes() {
        if b == b'*' {
            run += 1;
        } else {
            if run % 2 == 1 {
                return true;
            }
            run = 0;
        }
    }
    run % 2 == 1
}

/// Toggles inline Markdown formatting (`**` for bold, `*` for italic) around the UTF-16 selection
/// range `sel_utf16` in `text`, returning the updated text and new UTF-16 selection range.
///
/// - When `sel_utf16` selects a non-empty range, removes `marker` if the selection is already
///   wrapped (either immediately outside or at both ends inside the selection), otherwise wraps it
///   and keeps the inner text selected.
/// - When `sel_utf16` is a collapsed caret, inserts a placeholder (`**bold**` / `*italic*`) and
///   selects the placeholder word so typing replaces it immediately.
/// - When `sel_utf16` selects only whitespace, returns `text` unchanged so invalid Markdown like
///   `"**   **"` is never emitted.
pub(crate) fn toggle_markdown_wrap(
    text: &str,
    sel_utf16: (u32, u32),
    marker: &str,
) -> (String, (u32, u32)) {
    let (lo_u16, hi_u16) = if sel_utf16.0 <= sel_utf16.1 {
        sel_utf16
    } else {
        (sel_utf16.1, sel_utf16.0)
    };
    let start = utf16_to_byte(text, lo_u16);
    let end = utf16_to_byte(text, hi_u16);
    let m_len = marker.len();
    let m_u16 = utf16_len(marker);

    if start == end {
        let before = &text[..start];
        let after = &text[end..];
        let placeholder = match marker {
            "**" => "bold",
            "*" => "italic",
            _ => "text",
        };
        let out = format!("{before}{marker}{placeholder}{marker}{after}");
        let new_start = utf16_len(before).saturating_add(m_u16);
        let new_end = new_start.saturating_add(utf16_len(placeholder));
        return (out, (new_start, new_end));
    }

    let raw_selected = &text[start..end];
    if raw_selected.trim().is_empty() {
        let clamped_start = utf16_len(&text[..start]);
        let clamped_end = utf16_len(&text[..end]);
        return (text.to_owned(), (clamped_start, clamped_end));
    }

    // Check outer markers on the raw selection first so selecting `"Review the write-up "` inside
    // `"**Review the write-up **"` cleanly unwraps instead of double-wrapping.
    let raw_before = &text[..start];
    let raw_after = &text[end..];
    if is_outer_wrapped(raw_before, raw_after, marker) {
        let new_before = &raw_before[..raw_before.len() - m_len];
        let new_after = &raw_after[m_len..];
        let out = format!("{new_before}{raw_selected}{new_after}");
        let new_start = utf16_len(new_before);
        let new_end = new_start.saturating_add(utf16_len(raw_selected));
        return (out, (new_start, new_end));
    }

    // Keep leading/trailing whitespace outside `**...**` / `*...*` so double-clicking a word with
    // a trailing space (`"Review the write-up "`) emits valid Markdown (`"**Review the write-up** "`).
    let trim_start = raw_selected.len() - raw_selected.trim_start().len();
    let trim_end = raw_selected.len() - raw_selected.trim_end().len();
    let (eff_start, eff_end) = (start + trim_start, end - trim_end);
    let before = &text[..eff_start];
    let selected = &text[eff_start..eff_end];
    let after = &text[eff_end..];

    if is_outer_wrapped(before, after, marker) {
        let new_before = &before[..before.len() - m_len];
        let new_after = &after[m_len..];
        let out = format!("{new_before}{selected}{new_after}");
        let new_start = utf16_len(new_before);
        let new_end = new_start.saturating_add(utf16_len(selected));
        return (out, (new_start, new_end));
    }

    let inner_wrapped = m_len > 0
        && selected.len() > m_len * 2
        && match marker {
            "*" => {
                let lead_stars = selected.bytes().take_while(|&b| b == b'*').count();
                let trail_stars = selected.bytes().rev().take_while(|&b| b == b'*').count();
                lead_stars % 2 == 1
                    && trail_stars % 2 == 1
                    && !has_standalone_star(&selected[m_len..selected.len() - m_len])
            }
            "**" => {
                selected.starts_with("**")
                    && selected.ends_with("**")
                    && !selected[m_len..selected.len() - m_len].contains("**")
            }
            _ => {
                selected.starts_with(marker)
                    && selected.ends_with(marker)
                    && !selected[m_len..selected.len() - m_len].contains(marker)
            }
        };
    if inner_wrapped {
        let inner = &selected[m_len..selected.len() - m_len];
        let out = format!("{before}{inner}{after}");
        let new_start = utf16_len(before);
        let new_end = new_start.saturating_add(utf16_len(inner));
        return (out, (new_start, new_end));
    }

    let out = format!("{before}{marker}{selected}{marker}{after}");
    let new_start = utf16_len(before).saturating_add(m_u16);
    let new_end = new_start.saturating_add(utf16_len(selected));
    (out, (new_start, new_end))
}

/// Inline styled Callout Card docked directly over the page canvas or below a clicked highlight.
/// Single-clicking a margin icon opens a pure clean reading Callout Card (icon + wrapped body,
/// zero top switcher icons or toolbars); double-clicking the card or margin icon opens Edit Mode
/// with the 9-type colorful callout switcher, high-contrast dark-on-white multiline editor, and
/// `Ctrl+B` / `Ctrl+I` inline Markdown shortcuts.
fn build_inline_comment_card(
    annotate: AnnotateState,
    target: Target,
    annotation: &Annotation,
    metrics: callout::CommentPopupMetrics,
    opts: CommentCardOptions,
    draft_cache: Stored<Option<(Target, String)>>,
) -> View {
    let can_edit = opts.can_edit;
    let pinned_mode = opts.pinned_mode;
    let pinned_editing_target = opts.pinned_editing_target;
    let initial_kind = CommentKind::from_pdf_name(&annotation.icon).unwrap_or(CommentKind::Comment);
    let initial_saved = annotation.contents.clone();
    let cached_draft = draft_cache.with(|slot| {
        slot.as_ref()
            .and_then(|(cached_target, text)| (cached_target == &target).then(|| text.clone()))
    });
    let initial_draft = cached_draft.unwrap_or_else(|| initial_saved.clone());
    let start_editing = if pinned_mode {
        opts.force_editing && can_edit
    } else {
        (annotate.popup_comment_editing() || initial_saved.trim().is_empty()) && can_edit
    };

    let active_kind = signal(initial_kind);
    let editing = signal(start_editing);
    let draft = signal(initial_draft.clone());
    let saved_text = signal(initial_saved);
    let last_card_click = signal(None::<Instant>);
    let initial_u16_end = utf16_len(&initial_draft);
    let selection = stored((initial_u16_end, initial_u16_end));
    let forced_selection = signal((initial_u16_end, initial_u16_end));

    if !pinned_mode {
        effect(move || {
            if annotate.popup_comment_editing() && can_edit && !untracked(|| editing.get()) {
                editing.set(true);
            }
        });
    }

    let in_fields = KeyOptions {
        when: nsh_core::keymap::When::Always,
        ..KeyOptions::default()
    };
    let target_esc = target.clone();
    on_key_with("escape", in_fields, move |_| {
        let was_editing = untracked(|| editing.get());
        if pinned_mode && !was_editing {
            return;
        }
        draft_cache.with(|slot| *slot = None);
        batch(|| {
            if untracked(|| pinned_editing_target.get().as_ref() == Some(&target_esc)) {
                pinned_editing_target.set(None);
            }
            annotate.set_popup_comment_editing(false);
            if was_editing {
                editing.set(false);
                if pinned_mode {
                    let prev = untracked(|| saved_text.get());
                    draft.set(prev);
                } else {
                    annotate.set_popup_comment_open(false);
                }
            } else {
                annotate.dismiss_selection_popup();
            }
        });
    });

    let body = dynamic(move || {
        let pack = annotate.comment_icon_pack();
        if editing.get() && can_edit {
            let input_focused = signal(false);
            let input_ref = element_ref();
            input_ref.on_focus_in(move || input_focused.set(true));
            input_ref.on_focus_out(move || input_focused.set(false));

            let apply_format = move |marker: &'static str, target_fmt: &Target| {
                let current = untracked(|| draft.get());
                let sel = selection.with(|s| *s);
                let (updated, next_sel) = toggle_markdown_wrap(&current, sel, marker);
                batch(|| {
                    draft.set(updated.clone());
                    selection.with(|s| *s = next_sel);
                    forced_selection.set(next_sel);
                });
                draft_cache.with(|slot| *slot = Some((target_fmt.clone(), updated)));
            };
            let target_fmt = target.clone();
            effect(move || {
                if !input_focused.get() {
                    return;
                }
                let target_bold = target_fmt.clone();
                on_key_with("mod+b", in_fields, move |_| {
                    apply_format("**", &target_bold);
                });
                let target_italic = target_fmt.clone();
                on_key_with("mod+i", in_fields, move |_| {
                    apply_format("*", &target_italic);
                });
            });

            let switcher = CommentKind::ALL.into_iter().fold(
                view().flex_row().items_center().gap(px(2.0)),
                |row, choice| {
                    let label = t!(choice.label_key());
                    let target_kind = target.clone();
                    let btn = button()
                        .accessibility_label(label.clone())
                        .disabled(!can_edit)
                        .on_press(move || {
                            active_kind.set(choice);
                            annotate.set_popup_comment_editing(true);
                            let cur_draft = untracked(|| draft.get());
                            draft_cache.with(|slot| *slot = Some((target_kind.clone(), cur_draft)));
                            annotate.set_target_comment_kind(&target_kind, choice);
                        })
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .items_center()
                        .justify_center()
                        .bg(move || {
                            if active_kind.get() == choice {
                                Hsla::from(rgba(0xFFFF_FFEE))
                            } else {
                                transparent_black()
                            }
                        })
                        .border_1()
                        .border_color(move || {
                            if active_kind.get() == choice {
                                Hsla::from(rgb(choice.card_border()))
                            } else {
                                transparent_black()
                            }
                        })
                        .hover(|s| s.bg(Hsla::from(rgba(0xFFFF_FFAA))))
                        .active(|s| s.opacity(0.8))
                        .disabled_style(|s| s.opacity(0.6))
                        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                        .child(choice.icon_view_for(pack, 19.0));
                    row.child(crate::toolbar_icons::with_tooltip(label, btn))
                },
            );

            let pin_btn = build_pin_button(
                annotate,
                target.clone(),
                opts.origin,
                pinned_editing_target,
                editing,
                26.0,
                16.0,
            );

            let target_sidebar = target.clone();
            let sidebar_label = t!("annotate.popup.action.open_sidebar");
            let sidebar_btn = crate::toolbar_icons::with_tooltip(
                sidebar_label.clone(),
                button()
                    .accessibility_label(sidebar_label)
                    .on_press(move || {
                        draft_cache.with(|slot| *slot = None);
                        if untracked(|| {
                            pinned_editing_target.get().as_ref() == Some(&target_sidebar)
                        }) {
                            pinned_editing_target.set(None);
                        }
                        annotate.set_popup_comment_editing(false);
                        annotate.open_in_sidebar(&target_sidebar);
                    })
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(Hsla::from(rgba(0xFFFF_FFAA))))
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(shell_icon(ShellIcon::SidebarRight, 18.0, move || {
                        AdaptiveColor::from(Hsla::from(rgb(CALLOUT_MUTED_INK)))
                    })),
            );

            let header_actions = view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(pin_btn)
                .child(sidebar_btn);

            let header = view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(switcher)
                .child(header_actions);
            let header = if let Some(drag) = opts.drag {
                attach_comment_drag(header, annotate, target.clone(), drag)
            } else {
                header
            };

            let saving = stored(false);
            let finish_save = move |target_for_save: &Target| {
                let already = saving.with(|flag| {
                    let prev = *flag;
                    *flag = true;
                    prev
                });
                if already {
                    return;
                }
                let value = untracked(|| draft.get());
                let target_owned = target_for_save.clone();
                draft_cache.with(|slot| *slot = None);
                // Defer teardown + save by one tick so clicking Save finishes its press dispatch
                // cleanly before the edit card shrinks/unmounts (preventing mid-click fallthrough
                // to the canvas) while still leaving edit mode before `edit_revision` bumps.
                drop(set_timeout(Duration::ZERO, move || {
                    batch(|| {
                        saved_text.set(value.clone());
                        if untracked(|| pinned_editing_target.get().as_ref() == Some(&target_owned))
                        {
                            pinned_editing_target.set(None);
                        }
                        annotate.set_popup_comment_editing(false);
                        if !pinned_mode && value.trim().is_empty() {
                            annotate.set_popup_comment_open(false);
                        } else {
                            editing.set(false);
                        }
                        annotate.save_annotation_comment(&target_owned, &value);
                    });
                }));
            };

            let target_change = target.clone();
            let target_submit = target.clone();
            let target_save = target.clone();
            let text_field = input()
                .element_ref(&input_ref)
                .value(move || draft.get())
                .multiline(true)
                .auto_correct(false)
                .min_h(px(metrics.editor_min_h))
                .px_3()
                .py_2()
                .rounded(px((metrics.radius_px * 0.8).clamp(5.0, 12.0)))
                .bg(Hsla::from(rgb(0xFF_FFFF)))
                .border_1()
                .border_color(move || Hsla::from(rgb(active_kind.get().card_border())))
                .focus(|s| s.border_color(move || theme().ring))
                .text_size(px(metrics.font_px))
                .text_color(Hsla::from(rgb(CALLOUT_TEXT_INK)))
                .placeholder_color(Hsla::from(rgb(CALLOUT_MUTED_INK)))
                .caret_color(Hsla::from(rgb(CALLOUT_TEXT_INK)))
                .on_change(move |value: &str| {
                    let owned = value.to_owned();
                    draft.set(owned.clone());
                    draft_cache.with(|slot| *slot = Some((target_change.clone(), owned)));
                })
                .on_selection_change(move |sel: &Selection| {
                    selection.with(|slot| *slot = (sel.start, sel.end));
                })
                .selected_range(move || forced_selection.get())
                .on_submit(move |_: &str| finish_save(&target_submit))
                .placeholder(t!("annotate.popup.comment_placeholder"))
                .label(t!("annotate.popup.comment_title"))
                .auto_focus(true);

            let editor_row = view()
                .w_full()
                .flex_row()
                .items_start()
                .gap(px((10.0 * metrics.zoom).clamp(6.0, 14.0)))
                .child(dynamic(move || {
                    active_kind
                        .get()
                        .icon_view_for(pack, metrics.edit_icon_px)
                        .into_element()
                }))
                .child(view().flex_1().child(text_field));

            let target_cancel = target.clone();
            let cancel_btn = button()
                .accessibility_label(t!("annotate.popup.comment_cancel"))
                .on_press(move || {
                    draft_cache.with(|slot| *slot = None);
                    let prev = untracked(|| saved_text.get());
                    batch(|| {
                        if untracked(|| {
                            pinned_editing_target.get().as_ref() == Some(&target_cancel)
                        }) {
                            pinned_editing_target.set(None);
                        }
                        annotate.set_popup_comment_editing(false);
                        editing.set(false);
                        if !pinned_mode && prev.trim().is_empty() {
                            annotate.set_popup_comment_open(false);
                        }
                        draft.set(prev);
                    });
                })
                .h(px(30.0))
                .px_3()
                .rounded(px(8.0))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(Hsla::from(rgba(0x0000_0012))))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                .child(
                    text(move || t!("annotate.popup.comment_cancel"))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Hsla::from(rgb(CALLOUT_TEXT_INK))),
                );

            let footer = view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    text(FORMAT_SHORTCUT_HINT)
                        .text_size(px(11.0))
                        .text_color(Hsla::from(rgb(CALLOUT_MUTED_INK))),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(cancel_btn)
                        .child(crate::shell::primary_button(
                            "annotate.popup.comment_save",
                            move || finish_save(&target_save),
                        )),
                );

            view()
                .w_full()
                .p_3()
                .gap_2()
                .child(header)
                .child(
                    view()
                        .w_full()
                        .h(px(1.0))
                        .bg(move || Hsla::from(rgb(active_kind.get().card_border())).alpha(0.45)),
                )
                .child(editor_row)
                .child(footer)
                .into_element()
        } else {
            let cur_kind = active_kind.get();
            let current = saved_text.get();
            let dropcap_wrap = annotate.dropcap_wrap_enabled();
            let raw_syntax = annotate.callout_show_raw_syntax();
            let pin_btn_size = (22.0 * metrics.zoom).clamp(18.0, 32.0);
            let pin_icon_size = (14.0 * metrics.zoom).clamp(11.0, 22.0);
            let pin_gap = (4.0 * metrics.zoom).clamp(3.0, 8.0);
            let inner_width =
                (metrics.read_width - metrics.pad_px * 2.0 - pin_btn_size - pin_gap).max(80.0);
            let content: AnyElement = if current.trim().is_empty() {
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px((10.0 * metrics.zoom).clamp(5.0, 16.0)))
                    .child(cur_kind.icon_view_for(pack, metrics.read_icon_px))
                    .child(
                        text(move || t!("annotate.callout.empty_hint"))
                            .flex_1()
                            .text_size(px(metrics.font_px))
                            .line_height(px(metrics.line_height))
                            .text_color(Hsla::from(rgb(CALLOUT_MUTED_INK))),
                    )
                    .into_element()
            } else {
                callout::callout_text_body_scaled(
                    cur_kind,
                    &current,
                    metrics.read_icon_px,
                    inner_width,
                    dropcap_wrap,
                    pack,
                    raw_syntax,
                    metrics.font_px,
                    metrics.line_height,
                )
                .into_element()
            };

            let pin_btn = build_pin_button(
                annotate,
                target.clone(),
                opts.origin,
                pinned_editing_target,
                editing,
                pin_btn_size,
                pin_icon_size,
            );

            let card_row = view()
                .w_full()
                .flex_row()
                .items_start()
                .gap(px(pin_gap))
                .child(view().flex_1().min_w(px(0.0)).child(content))
                .child(pin_btn);

            let mut card_body = view().w_full().p(px(metrics.pad_px)).child(card_row);
            if let Some(drag) = opts.drag {
                card_body = attach_comment_drag(card_body, annotate, target.clone(), drag);
            }
            if can_edit {
                let target_dbl = target.clone();
                card_body
                    .label(t!("annotate.callout.edit"))
                    .on_press(move || {
                        let now = Instant::now();
                        let is_double_click = untracked(|| last_card_click.get())
                            .is_some_and(|prev| now.duration_since(prev) <= DOUBLE_CLICK_WINDOW);
                        if is_double_click {
                            last_card_click.set(None);
                            editing.set(true);
                            if pinned_mode || untracked(|| annotate.is_comment_pinned(&target_dbl))
                            {
                                pinned_editing_target.set(Some(target_dbl.clone()));
                            }
                            annotate.set_popup_comment_editing(true);
                        } else {
                            last_card_click.set(Some(now));
                        }
                    })
                    .into_element()
            } else {
                card_body.into_element()
            }
        }
    });

    view()
        .w(move || {
            px(if editing.get() && can_edit {
                metrics.edit_width
            } else {
                metrics.read_width
            })
        })
        .rounded(px(metrics.radius_px))
        .bg(move || Hsla::from(rgb(active_kind.get().card_bg())))
        .border_1()
        .border_color(move || Hsla::from(rgb(active_kind.get().card_border())))
        .shadow_lg()
        .child(body)
}

/// Wraps a clicked-highlight pill in a right-click menu exposing extra study tools (Cloze,
/// Translate, Read Aloud), markup style conversion, Lock/Unlock, and Open in Sidebar.
fn attach_highlight_context_menu(
    ctx: &ClickedHighlightCtx<'_>,
    current_markup_kind: Option<Markup>,
    pill: View,
) -> impl IntoElement {
    let annotate = ctx.annotate;
    let study = ctx.study;
    let target = ctx.target.clone();
    let editable = ctx.anchor.editable;
    let locked = ctx.annotation.locked;
    let mut menu = context_menu()
        .trigger(pill)
        .popup_class(crate::shell::app_menu::MENU_POPUP_CLASS)
        .popup_style(crate::shell::app_menu::menu_popup_style(240.0, 400.0))
        .child(highlight_menu_row(
            "annotate.popup.action.cloze",
            false,
            move || {
                study.open_cloze();
                dismiss_soon(annotate);
            },
        ))
        .child(highlight_menu_row(
            "annotate.popup.item.translate",
            false,
            move || {
                study.open_translate();
                dismiss_soon(annotate);
            },
        ))
        .child(highlight_menu_row(
            "annotate.popup.item.read_aloud",
            false,
            move || {
                study.toggle_read_aloud();
                dismiss_soon(annotate);
            },
        ));

    if let Some(cur_kind) = current_markup_kind
        && editable
        && !locked
    {
        menu = menu.child(
            menu_separator()
                .h(px(1.0))
                .my(px(4.0))
                .bg(move || theme().border),
        );
        for (kind, key) in [
            (Markup::Highlight, "markup.highlight"),
            (Markup::Underline, "markup.underline"),
            (Markup::Squiggly, "markup.squiggly"),
            (Markup::StrikeOut, "markup.strikeout"),
        ] {
            let target_kind = target.clone();
            menu = menu.child(highlight_menu_row(key, cur_kind == kind, move || {
                annotate.set_target_markup_kind(&target_kind, kind);
            }));
        }
    }

    if editable {
        let target_lock = target.clone();
        let target_sidebar = target;
        let lock_key = if locked {
            "annotate.popup.action.unlock"
        } else {
            "annotate.popup.action.lock"
        };
        menu = menu
            .child(
                menu_separator()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(move || theme().border),
            )
            .child(highlight_menu_row(lock_key, false, move || {
                annotate.toggle_target_lock(&target_lock);
            }))
            .child(highlight_menu_row(
                "annotate.popup.action.open_sidebar",
                false,
                move || {
                    annotate.open_in_sidebar(&target_sidebar);
                },
            ));
    }

    menu
}

/// One row inside the clicked-highlight right-click context menu.
fn highlight_menu_row(
    label_key: &'static str,
    checked: bool,
    on_select: impl Fn() + 'static,
) -> impl IntoElement {
    menu_item()
        .checked(move || checked.then_some(true))
        .accessibility_label(t!(label_key))
        .on_select(on_select)
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .child(
            view()
                .w(px(14.0))
                .h(px(14.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(when(
                    move || checked,
                    move || crate::shell::app_menu::check_mark(13.0, move || theme().primary),
                )),
        )
        .child(
            text(move || t!(label_key))
                .flex_auto()
                .min_w(px(0.0))
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
}

/// Builds the floating pill container (Option A: Tight Precision Hairline) with five pastel color
/// swatches, the 6th custom color picker button, a crisp hairline divider, the tightly grouped
/// serif `A` markup trio, a soft separator, and utility actions ending with the rounded Comment
/// icon at the far right edge.
#[expect(
    clippy::too_many_arguments,
    reason = "selection pill forwards pane controllers and comment picker toggle cleanly"
)]
fn build_pill(
    annotate: AnnotateState,
    canvas: ElementRef,
    study: StudyState,
    bookmarks: BookmarkState,
    anchor: &SelectionPopupAnchor,
    picker_icon: ColorPickerIcon,
    comment_picker_open: Signal<bool>,
    items: &[PopupItem],
) -> View {
    let editable = anchor.editable;
    let selection_kind = anchor.selection_kind();
    let right_inset = if items.is_empty() {
        PILL_INSET_LEFT
    } else {
        PILL_INSET_RIGHT
    };
    let mut pill = view()
        .pointer_events(PointerEvents::Auto)
        .flex_row()
        .items_center()
        .h(px(PILL_HEIGHT))
        .pl(px(PILL_INSET_LEFT))
        .pr(px(right_inset))
        .gap(px(7.0))
        .rounded_full()
        .bg(move || theme().popover)
        .border_1()
        .border_color(pill_hairline_border())
        .shadow_lg();

    if editable {
        let swatches = SWATCHES
            .into_iter()
            .fold(
                view().flex_row().items_center().gap(px(SWATCH_GAP)),
                |row, (color, label_key)| {
                    row.child(swatch_button(
                        annotate,
                        canvas,
                        selection_kind,
                        color,
                        label_key,
                    ))
                },
            )
            .child(custom_color_picker_button(
                annotate,
                selection_kind,
                picker_icon,
            ));
        pill = pill.child(swatches);
    }

    if editable && !items.is_empty() {
        pill = pill.child(view().w(px(1.0)).h(px(24.0)).bg(move || theme().border));
    }

    if !items.is_empty() {
        let markup_items: Vec<PopupItem> = items
            .iter()
            .copied()
            .filter(|item| item.is_text_markup_group())
            .collect();
        let utility_items: Vec<PopupItem> = items
            .iter()
            .copied()
            .filter(|item| !item.is_text_markup_group())
            .collect();
        let mut action_strip = view().flex_row().items_center();

        if !markup_items.is_empty() {
            let trio = markup_items.into_iter().fold(
                view().flex_row().items_center().gap(px(A_GROUP_GAP)),
                |row, item| {
                    row.child(action_button(
                        annotate,
                        canvas,
                        study,
                        bookmarks,
                        selection_kind,
                        picker_icon,
                        comment_picker_open,
                        item,
                    ))
                },
            );
            action_strip = action_strip.child(trio);
        }

        if action_strip_has_gap_needed(items) {
            action_strip = action_strip.child(
                view()
                    .w(px(1.0))
                    .h(px(20.0))
                    .mx(px(6.0))
                    .bg(move || theme().border.opacity(0.68)),
            );
        }

        if !utility_items.is_empty() {
            let utilities = utility_items.into_iter().fold(
                view().flex_row().items_center().gap(px(ACTION_GAP)),
                |row, item| {
                    row.child(action_button(
                        annotate,
                        canvas,
                        study,
                        bookmarks,
                        selection_kind,
                        picker_icon,
                        comment_picker_open,
                        item,
                    ))
                },
            );
            action_strip = action_strip.child(utilities);
        }

        pill = pill.child(action_strip);
    }

    pill
}

/// Whether the pill displays both leading text-markup items and trailing utility items (so Option A
/// inserts a soft hairline separator between the two groups).
fn action_strip_has_gap_needed(items: &[PopupItem]) -> bool {
    let has_markup = items.iter().any(|item| item.is_text_markup_group());
    let has_utility = items.iter().any(|item| !item.is_text_markup_group());
    has_markup && has_utility
}

/// One pastel circular swatch button on the left side of the floating pill.
fn swatch_button(
    annotate: AnnotateState,
    canvas: ElementRef,
    selection_kind: SelectionKind,
    color: u32,
    label_key: &'static str,
) -> impl IntoElement {
    button()
        .accessibility_label(t!(label_key))
        .on_press(move || {
            let kind = match selection_kind {
                SelectionKind::Block => "highlight",
                SelectionKind::Text => untracked(|| annotate.active_markup_tool()).command_kind(),
            };
            canvas.command(
                "markWithColor",
                serde_json::json!({
                    "kind": kind,
                    "color": colors_model::hex(color),
                    "note": false,
                }),
            );
            drop(set_timeout(Duration::ZERO, move || {
                annotate.dismiss_selection_popup();
            }));
        })
        .w(px(SWATCH_SIZE))
        .h(px(SWATCH_SIZE))
        .rounded_full()
        .bg(Hsla::from(rgb(color)))
        .border_1()
        .border_color(Hsla::from(rgba(0x0000_0026)))
        .shadow_sm()
        .hover(|s| s.border_2().border_color(move || theme().ring))
        .active(|s| s.opacity(0.85))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
}

/// The 6th button to the right of the five default color swatches: opens the full custom color
/// picker for the active markup tool using the user's chosen [`ColorPickerIcon`] design.
fn custom_color_picker_button(
    annotate: AnnotateState,
    selection_kind: SelectionKind,
    picker_icon: ColorPickerIcon,
) -> impl IntoElement {
    button()
        .accessibility_label(t!("annotate.popup.item.custom_color"))
        .on_press(move || {
            let tool = match selection_kind {
                SelectionKind::Block => ColorTool::Highlight,
                SelectionKind::Text => untracked(|| annotate.active_markup_tool()).color_tool(),
            };
            annotate.pick(tool);
            drop(set_timeout(Duration::ZERO, move || {
                annotate.dismiss_selection_popup();
            }));
        })
        .w(px(PICKER_BTN_SIZE))
        .h(px(PICKER_BTN_SIZE))
        .rounded(px(7.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.80))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(picker_icon_glyph(picker_icon, PICKER_ICON_SIZE))
}

/// One action icon button on the right side of the floating pill.
#[expect(
    clippy::too_many_arguments,
    reason = "action button wires pane controllers and comment picker toggle"
)]
fn action_button(
    annotate: AnnotateState,
    canvas: ElementRef,
    study: StudyState,
    bookmarks: BookmarkState,
    selection_kind: SelectionKind,
    picker_icon: ColorPickerIcon,
    comment_picker_open: Signal<bool>,
    item: PopupItem,
) -> impl IntoElement {
    let active_mode = match item {
        PopupItem::Highlight => Some(ActiveMarkupTool::Highlight),
        PopupItem::Underline => Some(ActiveMarkupTool::Underline),
        PopupItem::Squiggly => Some(ActiveMarkupTool::Squiggly),
        PopupItem::StrikeOut => Some(ActiveMarkupTool::StrikeOut),
        _ => None,
    };
    let is_active = move || {
        if item == PopupItem::Comment {
            return comment_picker_open.get();
        }
        match selection_kind {
            SelectionKind::Block => active_mode == Some(ActiveMarkupTool::Highlight),
            SelectionKind::Text => {
                active_mode.is_some_and(|mode| annotate.active_markup_tool() == mode)
            }
        }
    };
    button()
        .accessibility_label(t!(item.label_key()))
        .on_press(move || {
            if item == PopupItem::Comment {
                comment_picker_open.update(|open| *open = !*open);
                return;
            }
            comment_picker_open.set(false);
            run_item(annotate, canvas, study, bookmarks, selection_kind, item);
        })
        .w(px(ACTION_SIZE))
        .h(px(ACTION_SIZE))
        .rounded(px(7.0))
        .items_center()
        .justify_center()
        .style_when(is_active, |s| s.bg(move || theme().muted))
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(item_glyph(annotate.live_settings(), item, picker_icon))
}

/// Executes the selected popup item action against the canvas or pane controller.
fn run_item(
    annotate: AnnotateState,
    canvas: ElementRef,
    study: StudyState,
    bookmarks: BookmarkState,
    selection_kind: SelectionKind,
    item: PopupItem,
) {
    match item {
        PopupItem::Highlight => {
            annotate.set_active_markup_tool(ActiveMarkupTool::Highlight);
            let remember = untracked(|| {
                annotate
                    .live_settings()
                    .read(colors::remember_highlight_color)
            });
            let payload = if remember {
                serde_json::json!({ "kind": "highlight", "note": false })
            } else {
                serde_json::json!({
                    "kind": "highlight",
                    "color": colors_model::hex(colors::DEFAULT_HIGHLIGHT_HEX),
                    "note": false,
                })
            };
            canvas.command("markWithColor", payload);
        }
        PopupItem::Underline => {
            annotate.set_active_markup_tool(ActiveMarkupTool::Underline);
            canvas.command(
                "markWithColor",
                serde_json::json!({ "kind": "underline", "note": false }),
            );
        }
        PopupItem::Squiggly => {
            annotate.set_active_markup_tool(ActiveMarkupTool::Squiggly);
            canvas.command(
                "markWithColor",
                serde_json::json!({ "kind": "squiggly", "note": false }),
            );
        }
        PopupItem::StrikeOut => {
            annotate.set_active_markup_tool(ActiveMarkupTool::StrikeOut);
            canvas.command(
                "markWithColor",
                serde_json::json!({ "kind": "strikeOut", "note": false }),
            );
        }
        PopupItem::Comment => {
            canvas.command(
                "markWithColor",
                serde_json::json!({ "kind": "note", "note": true }),
            );
        }
        PopupItem::Copy => {
            canvas.command("copy", JsonValue::Null);
        }
        PopupItem::Replace => {
            canvas.command("replaceText", JsonValue::Null);
        }
        PopupItem::Insert => {
            canvas.command("insertText", JsonValue::Null);
        }
        PopupItem::Dictionary => {
            let term = annotate.selected_text_for_study();
            study.open_dictionary_with_term(term.as_deref());
            if term.is_none() {
                canvas.command("lookupDictionary", JsonValue::Null);
            }
        }
        PopupItem::Translate => {
            study.open_translate();
        }
        PopupItem::ReadAloud => {
            study.toggle_read_aloud();
        }
        PopupItem::Bookmark => {
            bookmarks.run(BookmarkAction::Add, canvas);
        }
        PopupItem::CustomColor => {
            let tool = match selection_kind {
                SelectionKind::Block => ColorTool::Highlight,
                SelectionKind::Text => untracked(|| annotate.active_markup_tool()).color_tool(),
            };
            annotate.pick(tool);
        }
    }
    drop(set_timeout(Duration::ZERO, move || {
        annotate.dismiss_selection_popup();
    }));
}

/// Renders the pure-vector visual icon or typographic glyph for `item`.
fn item_glyph(live: Live, item: PopupItem, picker_icon: ColorPickerIcon) -> AnyElement {
    match item {
        PopupItem::Highlight => image(highlight_a_icon_src())
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .object_fit(ResizeMode::Contain)
            .into_element(),
        PopupItem::Underline => view()
            .relative()
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .child(
                image(serif_a_icon_src())
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(POPUP_SVG_ICON_SIZE))
                    .h(px(POPUP_SVG_ICON_SIZE))
                    .object_fit(ResizeMode::Contain)
                    .tint_color(move || theme().popover_foreground),
            )
            .child(
                image(underline_bar_icon_src())
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(POPUP_SVG_ICON_SIZE))
                    .h(px(POPUP_SVG_ICON_SIZE))
                    .object_fit(ResizeMode::Contain)
                    .tint_color(underline_bar_color()),
            )
            .into_element(),
        PopupItem::Squiggly => view()
            .relative()
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .child(
                image(serif_a_icon_src())
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(POPUP_SVG_ICON_SIZE))
                    .h(px(POPUP_SVG_ICON_SIZE))
                    .object_fit(ResizeMode::Contain)
                    .tint_color(move || theme().popover_foreground),
            )
            .child(
                image(squiggly_wave_icon_src())
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(POPUP_SVG_ICON_SIZE))
                    .h(px(POPUP_SVG_ICON_SIZE))
                    .object_fit(ResizeMode::Contain)
                    .tint_color(squiggly_wave_color()),
            )
            .into_element(),
        PopupItem::Comment => image(comment_icon_src())
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .object_fit(ResizeMode::Contain)
            .tint_color(move || popup_action_tint(live, IconAccent::Emerald))
            .into_element(),
        PopupItem::Copy => image(copy_icon_src())
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .object_fit(ResizeMode::Contain)
            .tint_color(move || popup_action_tint(live, IconAccent::Blue))
            .into_element(),
        PopupItem::StrikeOut => text("S")
            .text_size(px(21.0))
            .font_weight(FontWeight::MEDIUM)
            .line_through()
            .text_color(move || theme().popover_foreground)
            .into_element(),
        PopupItem::Replace => text("⇄")
            .text_size(px(21.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme().popover_foreground)
            .into_element(),
        PopupItem::Insert => text("^")
            .text_size(px(22.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || theme().popover_foreground)
            .into_element(),
        PopupItem::Dictionary => image(dictionary_icon_src())
            .w(px(POPUP_SVG_ICON_SIZE))
            .h(px(POPUP_SVG_ICON_SIZE))
            .object_fit(ResizeMode::Contain)
            .tint_color(move || popup_action_tint(live, IconAccent::Violet))
            .into_element(),
        PopupItem::Translate => text("文")
            .text_size(px(20.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme().popover_foreground)
            .into_element(),
        PopupItem::ReadAloud => text("▶")
            .text_size(px(18.0))
            .text_color(move || theme().popover_foreground)
            .into_element(),
        PopupItem::Bookmark => {
            shell_icon(ShellIcon::RailBookmarks, POPUP_SVG_ICON_SIZE, move || {
                theme().popover_foreground
            })
            .into_element()
        }
        PopupItem::CustomColor => picker_icon_glyph(picker_icon, PICKER_ICON_SIZE),
    }
}

/// Wraps `pill` in a right-click context menu allowing the user to toggle any [`PopupItem`] or reset defaults.
fn attach_customization_menu(live: Live, pill: View) -> impl IntoElement {
    let mut menu = context_menu()
        .trigger(pill)
        .popup_class(crate::shell::app_menu::MENU_POPUP_CLASS)
        .popup_style(crate::shell::app_menu::menu_popup_style(240.0, 400.0));
    for item in PopupItem::ALL {
        let checked = move || live.read(enabled_items).contains(&item);
        menu = menu.child(
            menu_item()
                .checked(move || Some(checked()))
                .accessibility_label(t!(item.label_key()))
                .on_select(move || toggle_item(live, item))
                .flex_row()
                .items_center()
                .gap_2()
                .min_h(px(30.0))
                .py(px(5.0))
                .px_2()
                .rounded(px(6.0))
                .hover(|s| s.bg(move || theme().accent))
                .focus(|s| s.bg(move || theme().accent))
                .child(
                    view()
                        .w(px(14.0))
                        .h(px(14.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .child(when(checked, move || {
                            crate::shell::app_menu::check_mark(13.0, move || theme().primary)
                        })),
                )
                .child(
                    text(move || t!(item.label_key()))
                        .flex_auto()
                        .min_w(px(0.0))
                        .text_size(px(13.0))
                        .text_color(move || theme().popover_foreground),
                ),
        );
    }
    menu.child(
        menu_separator()
            .h(px(1.0))
            .my(px(4.0))
            .bg(move || theme().border),
    )
    .child(
        menu_item()
            .accessibility_label(t!("annotate.popup.reset"))
            .on_select(move || reset_defaults(live))
            .flex_row()
            .items_center()
            .gap_2()
            .min_h(px(30.0))
            .py(px(5.0))
            .px_2()
            .rounded(px(6.0))
            .hover(|s| s.bg(move || theme().accent))
            .focus(|s| s.bg(move || theme().accent))
            .child(view().w(px(14.0)).flex_shrink_0())
            .child(
                text(move || t!("annotate.popup.reset"))
                    .flex_auto()
                    .min_w(px(0.0))
                    .text_size(px(13.0))
                    .text_color(move || theme().muted_foreground),
            ),
    )
}

/// Settings rows allowing the user to pick the custom color picker icon style, enable/disable
/// each selection-popup item, and reset to defaults inside Settings → Annotations & ink.
pub(crate) fn selection_popup_settings_rows(live: Live) -> Vec<View> {
    let mut rows = Vec::with_capacity(PopupItem::ALL.len() + 3);
    let chosen_icon = move || live.read(selected_picker_icon);
    let icon_choices = ColorPickerIcon::ALL.into_iter().fold(
        view().flex_row().items_center().gap(px(8.0)),
        |row, icon| {
            let active = move || chosen_icon() == icon;
            row.child(
                button()
                    .accessibility_label(t!(icon.label_key()))
                    .on_press(move || set_picker_icon(live, icon))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .border_1()
                    .border_color(move || {
                        if active() {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if active() {
                            theme().accent
                        } else {
                            theme().background
                        }
                    })
                    .hover(|s| s.bg(move || theme().accent))
                    .focus_visible(|s| s.border_color(move || theme().ring))
                    .child(picker_icon_glyph(icon, 20.0))
                    .child(
                        text(move || t!(icon.label_key()))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    ),
            )
        },
    );
    rows.push(
        view()
            .px(px(16.0))
            .py(px(12.0))
            .gap(px(8.0))
            .child(
                view()
                    .gap(px(2.0))
                    .child(
                        text(move || t!("annotate.popup.picker_icon"))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        text(move || t!("annotate.popup.picker_icon_hint"))
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            )
            .child(icon_choices),
    );
    rows.push(
        view()
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_t_1()
            .border_t_color(move || theme().border)
            .child(
                view()
                    .flex_1()
                    .gap(px(2.0))
                    .child(
                        text(move || t!("annotate.popup.remember_color"))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        text(move || t!("annotate.popup.remember_color_hint"))
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            )
            .child(on_off(
                "annotate.popup.remember_color",
                move || live.read(colors::remember_highlight_color),
                move |on| colors::set_remember_highlight_color(live, on),
            )),
    );
    rows.push(
        view()
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_t_1()
            .border_t_color(move || theme().border)
            .child(
                view()
                    .flex_1()
                    .gap(px(2.0))
                    .child(
                        text(move || t!("annotate.popup.colored_icons"))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        text(move || t!("annotate.popup.colored_icons_hint"))
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            )
            .child(on_off(
                "annotate.popup.colored_icons",
                move || live.read(popup_colored_icons),
                move |on| set_popup_colored_icons(live, on),
            )),
    );
    for item in PopupItem::ALL {
        let enabled = move || live.read(enabled_items).contains(&item);
        let row = view()
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_t_1()
            .border_t_color(move || theme().border);
        rows.push(
            row.child(
                text(move || t!(item.label_key()))
                    .flex_1()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().foreground),
            )
            .child(on_off(item.label_key(), enabled, move |want| {
                let current = untracked(enabled);
                if want != current {
                    toggle_item(live, item);
                }
            })),
        );
    }
    rows.push(
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_t_1()
            .border_t_color(move || theme().border)
            .child(
                text(move || t!("annotate.popup.customize_hint"))
                    .flex_1()
                    .text_size(px(12.0))
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                button()
                    .accessibility_label(t!("annotate.popup.reset"))
                    .on_press(move || reset_defaults(live))
                    .h(px(28.0))
                    .px_3()
                    .rounded(px(6.0))
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(move || theme().border)
                    .hover(|s| s.bg(move || theme().accent))
                    .focus_visible(|s| s.border_color(move || theme().ring))
                    .child(
                        text(move || t!("annotate.popup.reset"))
                            .text_size(px(12.5))
                            .text_color(move || theme().popover_foreground),
                    ),
            ),
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_items_match_reference_pill() {
        let settings = Settings::default();
        assert_eq!(
            enabled_items(&settings),
            vec![
                PopupItem::Highlight,
                PopupItem::Underline,
                PopupItem::Squiggly,
                PopupItem::Copy,
                PopupItem::Dictionary,
                PopupItem::Comment,
            ]
        );
    }

    #[test]
    fn legacy_item_order_canonicalizes_with_a_trio_first_and_comment_last() {
        let mut settings = Settings::default();
        settings.set_text(
            SELECTION_POPUP_ITEMS,
            Some("highlight,underline,comment,copy,squiggly,dictionary"),
        );
        assert_eq!(
            enabled_items(&settings),
            vec![
                PopupItem::Highlight,
                PopupItem::Underline,
                PopupItem::Squiggly,
                PopupItem::Copy,
                PopupItem::Dictionary,
                PopupItem::Comment,
            ]
        );
    }

    #[test]
    fn colored_popup_icons_follows_ui_mode_and_supports_explicit_override() {
        let mut settings = Settings::default();
        assert!(!popup_colored_icons(&settings));

        settings.set_text(UI_ICON_COLORS, Some("luminous"));
        assert!(popup_colored_icons(&settings));

        settings.set_flag(SELECTION_POPUP_COLORED_ICONS, Some(false));
        assert!(!popup_colored_icons(&settings));

        settings.set_text(UI_ICON_COLORS, Some("monochrome"));
        settings.set_flag(SELECTION_POPUP_COLORED_ICONS, Some(true));
        assert!(popup_colored_icons(&settings));
    }

    #[test]
    fn toggling_items_round_trips_through_settings() {
        let mut settings = Settings::default();
        toggle_item_in(&mut settings, PopupItem::Translate);
        assert!(enabled_items(&settings).contains(&PopupItem::Translate));
        assert!(settings.text(SELECTION_POPUP_ITEMS).is_some());

        toggle_item_in(&mut settings, PopupItem::Dictionary);
        assert!(!enabled_items(&settings).contains(&PopupItem::Dictionary));

        toggle_item_in(&mut settings, PopupItem::Translate);
        toggle_item_in(&mut settings, PopupItem::Dictionary);
        assert_eq!(enabled_items(&settings), PopupItem::DEFAULT.to_vec());
        assert!(
            settings.text(SELECTION_POPUP_ITEMS).is_none(),
            "returning to defaults removes the settings key"
        );
    }

    #[test]
    fn positioning_prefers_above_selection_and_flips_below_near_top_edge() {
        let width = estimate_pill_width(true, 4);
        let centered = SelectionPopupAnchor {
            x: 400.0,
            top_y: 220.0,
            bottom_y: 240.0,
            view_w: 800.0,
            view_h: 600.0,
            editable: true,
            block: false,
            annotation: None,
            annotation_count: 0,
            selected_text: None,
        };
        let (left, top) = popup_position(centered, width);
        assert!((top - (220.0 - PILL_HEIGHT - GAP)).abs() < 0.01);
        assert!((left - (400.0 - width / 2.0)).abs() < 0.01);

        let near_top = SelectionPopupAnchor {
            x: 40.0,
            top_y: 24.0,
            bottom_y: 44.0,
            view_w: 800.0,
            view_h: 600.0,
            editable: true,
            block: false,
            annotation: None,
            annotation_count: 0,
            selected_text: None,
        };
        let (clamped_left, flipped_top) = popup_position(near_top, width);
        assert!((flipped_top - (44.0 + GAP)).abs() < 0.01);
        assert!((clamped_left - MARGIN).abs() < 0.01);
    }

    #[test]
    fn parses_clicked_annotation_anchor_and_matches_swatch_rgb() {
        let anchor = SelectionPopupAnchor::parse(&serde_json::json!({
            "visible": true,
            "x": 300.0,
            "topY": 160.0,
            "bottomY": 210.0,
            "viewW": 1000.0,
            "viewH": 800.0,
            "editable": true,
            "annotation": { "page": 3, "id": "hl-42" },
        }))
        .expect("annotation anchor parses");
        assert_eq!(
            anchor.annotation,
            Some(Target {
                page: 3,
                id: String::from("hl-42"),
            })
        );
        assert_eq!(anchor.annotation_count, 1);

        let group_anchor = SelectionPopupAnchor::parse(&serde_json::json!({
            "visible": true,
            "x": 300.0,
            "topY": 160.0,
            "bottomY": 210.0,
            "viewW": 1000.0,
            "viewH": 800.0,
            "editable": true,
            "annotation": { "page": 1, "id": "*selection*", "count": 4 },
        }))
        .expect("lasso group anchor parses");
        assert_eq!(
            group_anchor.annotation,
            Some(Target {
                page: 1,
                id: String::from("*selection*"),
            })
        );
        assert_eq!(group_anchor.annotation_count, 4);

        let empty_id = SelectionPopupAnchor::parse(&serde_json::json!({
            "visible": true,
            "x": 300.0,
            "topY": 160.0,
            "bottomY": 210.0,
            "viewW": 1000.0,
            "viewH": 800.0,
            "editable": true,
            "annotation": { "page": 0, "id": "" },
        }))
        .expect("anchor with empty id still parses as selection");
        assert!(empty_id.annotation.is_none());

        let yellow = colors_model::ToolStyle::new(0xFD_E047, 1.0).rgb();
        assert!(rgb_near(Some(yellow), 0xFD_E047));
        assert!(!rgb_near(Some(yellow), 0x86_EFAC));
        assert!(!rgb_near(None, 0xFD_E047));
    }

    #[test]
    fn parses_block_anchor_and_filters_block_compatible_items() {
        let anchor = SelectionPopupAnchor::parse(&serde_json::json!({
            "visible": true,
            "x": 250.0,
            "topY": 120.0,
            "bottomY": 240.0,
            "viewW": 1000.0,
            "viewH": 800.0,
            "editable": true,
            "block": true,
        }))
        .expect("block anchor parses");
        assert!(anchor.block);
        assert!(anchor.editable);
        assert_eq!(anchor.selection_kind(), SelectionKind::Block);

        let plain = SelectionPopupAnchor::parse(&serde_json::json!({
            "visible": true,
            "x": 250.0,
            "topY": 120.0,
            "bottomY": 140.0,
            "viewW": 1000.0,
            "viewH": 800.0,
            "editable": true,
            "text": "  Stability  ",
        }))
        .expect("plain anchor parses");
        assert!(!plain.block);
        assert_eq!(plain.selection_kind(), SelectionKind::Text);
        assert_eq!(plain.selected_text.as_deref(), Some("Stability"));

        let block_items: Vec<PopupItem> = PopupItem::ALL
            .into_iter()
            .filter(|item| item.supports_block())
            .collect();
        assert_eq!(
            block_items,
            vec![
                PopupItem::Highlight,
                PopupItem::Copy,
                PopupItem::Bookmark,
                PopupItem::CustomColor,
                PopupItem::Comment,
            ]
        );
    }

    #[test]
    fn swatches_restore_five_original_pastel_defaults_and_picker_icons_round_trip() {
        let expected = colors_model::Palette::Standard.swatches(ColorTool::Highlight);
        let actual: Vec<u32> = SWATCHES.iter().map(|(color, _)| *color).collect();
        assert_eq!(actual, expected.to_vec());

        let mut settings = Settings::default();
        assert_eq!(selected_picker_icon(&settings), ColorPickerIcon::Grid);
        for icon in ColorPickerIcon::ALL {
            write_picker_icon(&mut settings, icon);
            assert_eq!(selected_picker_icon(&settings), icon);
            if icon == ColorPickerIcon::Grid {
                assert!(settings.text(COLOR_PICKER_ICON).is_none());
            } else {
                assert_eq!(settings.text(COLOR_PICKER_ICON), Some(icon.id()));
            }
        }
    }

    #[test]
    fn toggle_markdown_wrap_wraps_and_unwraps_bold_and_italic() {
        // Wrap selected substring with bold (`**`) and keep inner text selected.
        let (bolded, sel) = toggle_markdown_wrap("Hello world!", (6, 11), "**");
        assert_eq!(bolded, "Hello **world**!");
        assert_eq!(sel, (8, 13));

        // Toggling bold again unwraps the immediately surrounding `**` markers.
        let (unbolded, sel) = toggle_markdown_wrap(&bolded, sel, "**");
        assert_eq!(unbolded, "Hello world!");
        assert_eq!(sel, (6, 11));

        // Selecting markers inclusively also unwraps cleanly.
        let (unwrapped_inner, sel) = toggle_markdown_wrap("Hello **world**!", (6, 15), "**");
        assert_eq!(unwrapped_inner, "Hello world!");
        assert_eq!(sel, (6, 11));

        // Wrap and unwrap italic (`*`).
        let (italicized, sel) = toggle_markdown_wrap("Hello world!", (6, 11), "*");
        assert_eq!(italicized, "Hello *world*!");
        assert_eq!(sel, (7, 12));
        let (plain, sel) = toggle_markdown_wrap(&italicized, sel, "*");
        assert_eq!(plain, "Hello world!");
        assert_eq!(sel, (6, 11));

        // Italicizing an already-bolded span adds `*` to form `***world***` rather than stripping
        // bold, and toggling italic off restores `**world**`.
        let (both, sel) = toggle_markdown_wrap("Hello **world**!", (8, 13), "*");
        assert_eq!(both, "Hello ***world***!");
        assert_eq!(sel, (9, 14));
        let (back_to_bold, sel) = toggle_markdown_wrap(&both, sel, "*");
        assert_eq!(back_to_bold, "Hello **world**!");
        assert_eq!(sel, (8, 13));

        // Leading and trailing spaces stay outside markers so Ctrl+B / Ctrl+I always emit valid
        // Markdown even when the user dragged across a trailing space.
        let (trimmed_bold, sel) =
            toggle_markdown_wrap("Review the write-up in this area", (0, 20), "**");
        assert_eq!(trimmed_bold, "**Review the write-up** in this area");
        assert_eq!(sel, (2, 21));
        let (trimmed_both, sel) = toggle_markdown_wrap(&trimmed_bold, sel, "*");
        assert_eq!(trimmed_both, "***Review the write-up*** in this area");
        assert_eq!(sel, (3, 22));
    }

    #[test]
    fn toggle_markdown_wrap_inserts_placeholder_on_empty_selection() {
        let (out, sel) = toggle_markdown_wrap("Note: ", (6, 6), "**");
        assert_eq!(out, "Note: **bold**");
        assert_eq!(sel, (8, 12));

        let (out, sel) = toggle_markdown_wrap("Note: ", (6, 6), "*");
        assert_eq!(out, "Note: *italic*");
        assert_eq!(sel, (7, 13));

        let (out, sel) = toggle_markdown_wrap("Start end", (6, 6), "**");
        assert_eq!(out, "Start **bold**end");
        assert_eq!(sel, (8, 12));
    }

    #[test]
    fn toggle_markdown_wrap_handles_multibyte_utf8_and_emoji_utf16_offsets() {
        // "Hi " = 3 UTF-16 units, "😊" = 2 UTF-16 units (surrogate pair), " " = 1 -> "world" is (6, 11).
        let (wrapped, sel) = toggle_markdown_wrap("Hi 😊 world", (6, 11), "**");
        assert_eq!(wrapped, "Hi 😊 **world**");
        assert_eq!(sel, (8, 13));

        let (unwrapped, sel) = toggle_markdown_wrap(&wrapped, sel, "**");
        assert_eq!(unwrapped, "Hi 😊 world");
        assert_eq!(sel, (6, 11));

        // Wrapping the emoji itself preserves exact UTF-16 surrogate-pair boundaries.
        let (wrapped_emoji, sel) = toggle_markdown_wrap("Hi 😊!", (3, 5), "*");
        assert_eq!(wrapped_emoji, "Hi *😊*!");
        assert_eq!(sel, (4, 6));
        let (unwrapped_emoji, sel) = toggle_markdown_wrap(&wrapped_emoji, sel, "*");
        assert_eq!(unwrapped_emoji, "Hi 😊!");
        assert_eq!(sel, (3, 5));

        // Reversed and out-of-bounds UTF-16 offsets clamp safely without panicking.
        let (clamped, sel) = toggle_markdown_wrap("Café ☕", (99, 0), "**");
        assert_eq!(clamped, "**Café ☕**");
        assert_eq!(sel, (2, 8));
    }

    #[test]
    fn toggle_markdown_wrap_handles_multispan_whitespace_and_padded_markers() {
        // Multi-span selections must NOT strip outer markers across separate formatted spans.
        let (bold_multi, sel) = toggle_markdown_wrap("**foo** **bar**", (0, 15), "**");
        assert_ne!(bold_multi, "foo** **bar");
        assert_eq!(bold_multi, "****foo** **bar****");
        assert_eq!(sel, (2, 17));

        let (italic_multi, sel) = toggle_markdown_wrap("*foo* *bar*", (0, 11), "*");
        assert_ne!(italic_multi, "foo* *bar");
        assert_eq!(italic_multi, "**foo* *bar**");
        assert_eq!(sel, (1, 12));

        // Nested bold inside a single italic span still unwraps the outer italic cleanly.
        let (nested_unwrap, sel) = toggle_markdown_wrap("*hello **bold** world*", (0, 22), "*");
        assert_eq!(nested_unwrap, "hello **bold** world");
        assert_eq!(sel, (0, 20));

        // Whitespace-only selections never emit invalid `"**   **"` / `"*   *"` markers.
        let (ws_bold, sel) = toggle_markdown_wrap("Hello   world", (5, 8), "**");
        assert_eq!(ws_bold, "Hello   world");
        assert_eq!(sel, (5, 8));
        assert!(!ws_bold.contains("**   **"));

        let (ws_italic, sel) = toggle_markdown_wrap("   ", (0, 3), "*");
        assert_eq!(ws_italic, "   ");
        assert_eq!(sel, (0, 3));

        // Pre-existing bold/italic with leading or trailing space inside markers unwraps cleanly
        // instead of double-wrapping.
        let (unwrapped_padded_bold, sel) =
            toggle_markdown_wrap("**Review the write-up **", (2, 22), "**");
        assert_eq!(unwrapped_padded_bold, "Review the write-up ");
        assert_eq!(sel, (0, 20));

        let (unwrapped_padded_italic, sel) = toggle_markdown_wrap("* note *", (1, 7), "*");
        assert_eq!(unwrapped_padded_italic, " note ");
        assert_eq!(sel, (0, 6));
    }
}
