//! Colorful callout comment types, drop-cap float-wrapped Callout Card layout with inline Markdown
//! formatting, and customizable draggable page margin comment icons overlay.
//!
//! Supports 9 rich callout types (`Warning`, `Tip`, `Note`, `Comment`, `Info`, `Todo`, `Question`,
//! `Important`, `Verified`), rendered using full-color embedded SVGs (never tinted) with pastel
//! card surfaces and crisp dark `#1f2421` body text.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use ecclesia_core::annot::Annotation;
use ecclesia_features::annotate::edit;
use ecclesia_features::annotate::margin::ToScreen;
use ecclesia_features::annotate::notes::{self, Target};
use ecclesia_mupdf::PagePoint;
use nsh_base::{context_menu, menu_item, menu_separator, theme};
use nsh_core::prelude::*;

use super::AnnotateState;

/// Crisp dark ink color used for body copy inside pastel Callout Cards (high contrast in both light
/// and dark application themes).
pub(crate) const CALLOUT_TEXT_INK: u32 = 0x1F_2421;

/// Secondary dark ink for metadata and subtle actions on pastel Callout Cards.
pub(crate) const CALLOUT_MUTED_INK: u32 = 0x4B_5563;

/// Line height of body copy inside Callout Cards in logical DIPs.
pub(crate) const CALLOUT_LINE_HEIGHT: f32 = 18.0;

/// Settings key for the margin comment icon size in logical pixels.
pub(crate) const COMMENT_MARGIN_ICON_SIZE: &str = "comment_margin_icon_size";

/// Default margin comment icon size in logical pixels at 100% document zoom.
pub(crate) const DEFAULT_MARGIN_ICON_SIZE: f32 = 36.0;

/// Minimum customizable margin comment icon size in logical pixels.
pub(crate) const MIN_MARGIN_ICON_SIZE: f32 = 16.0;

/// Maximum customizable margin comment icon size in logical pixels.
pub(crate) const MAX_MARGIN_ICON_SIZE: f32 = 96.0;

/// Settings key for the inline comment popup base font size in points at 100% document zoom.
pub(crate) const COMMENT_POPUP_FONT_PT: &str = "comment_popup_font_pt";

/// Default comment popup font size in points (`11 pt` at 100% document zoom).
pub(crate) const DEFAULT_COMMENT_POPUP_FONT_PT: f32 = 11.0;

/// Minimum customizable comment popup font size in points.
pub(crate) const MIN_COMMENT_POPUP_FONT_PT: f32 = 8.0;

/// Maximum customizable comment popup font size in points.
pub(crate) const MAX_COMMENT_POPUP_FONT_PT: f32 = 24.0;

/// Settings key for the inline comment popup base width in logical pixels at 100% document zoom.
pub(crate) const COMMENT_POPUP_WIDTH: &str = "comment_popup_width";

/// Default inline comment popup width in logical pixels at 100% document zoom.
pub(crate) const DEFAULT_COMMENT_POPUP_WIDTH: f32 = 320.0;

/// Minimum customizable inline comment popup width in logical pixels.
pub(crate) const MIN_COMMENT_POPUP_WIDTH: f32 = 200.0;

/// Maximum customizable inline comment popup width in logical pixels.
pub(crate) const MAX_COMMENT_POPUP_WIDTH: f32 = 520.0;

/// Settings key toggling whether inline comment popups scale proportionally with document zoom.
pub(crate) const COMMENT_POPUP_SCALE_WITH_ZOOM: &str = "comment_popup_scale_with_zoom";

/// Settings key for the maximum zoom scaling percentage (`100`..=`300`, default `200` = `2.0x`)
/// applied to margin comment icons and comment popups when zooming in.
pub(crate) const COMMENT_MAX_ZOOM_SCALE: &str = "comment_max_zoom_scale";

/// Default maximum comment zoom scale in percent (`200%` = `2.0x`).
pub(crate) const DEFAULT_COMMENT_MAX_ZOOM_PCT: f32 = 200.0;

/// Minimum customizable maximum comment zoom scale in percent (`100%` = `1.0x`).
pub(crate) const MIN_COMMENT_MAX_ZOOM_PCT: f32 = 100.0;

/// Maximum customizable maximum comment zoom scale in percent (`300%` = `3.0x`).
pub(crate) const MAX_COMMENT_MAX_ZOOM_PCT: f32 = 300.0;

/// Settings key toggling drop-cap wrapping of long callout text underneath the top-left icon.
pub(crate) const CALLOUT_DROPCAP_WRAP: &str = "callout_dropcap_wrap";

/// Settings key choosing whether comments display raw Markdown syntax (`true`) or formatted
/// bold/italic output (`false`, default).
pub(crate) const CALLOUT_SHOW_RAW_SYNTAX: &str = "callout_show_raw_syntax";

/// Settings key selecting the comment callout icon pack (`"classic_gloss"`, `"classic_scroll"`, `"classic"`).
pub(crate) const COMMENT_ICON_PACK: &str = "comment_icon_pack";

/// Horizontal gap between the top-left callout icon and the text sitting beside it.
const ICON_TEXT_GAP_PX: f32 = 10.0;

/// Extra padding added around the margin comment icon SVG to form its interactive badge size.
const MARGIN_BTN_PADDING: f32 = 6.0;

/// Extra vertical clearance between stacked auto-positioned margin comment icons.
const MARGIN_SLOT_GAP: f32 = 4.0;

/// Logical UI pixels per PDF point (`1 pt = 1/72 in`) at 100% document zoom.
const UI_PX_PER_PT_AT_100: f32 = if cfg!(target_os = "macos") {
    1.0
} else {
    96.0 / 72.0
};

/// Minimum rendered margin comment icon size (logical px) when zoomed far out so badges stay clickable.
const MIN_SCALED_MARGIN_ICON_SIZE: f32 = 12.0;

/// Minimum clearance between an auto-placed margin comment icon and the left or right edge of the
/// page in PDF points (`5 mm = 5 / 25.4 * 72 ≈ 14.17 pt`), scaled proportionally with zoom.
const MARGIN_EDGE_CLEARANCE_MM: f32 = 5.0;
const MARGIN_EDGE_PAGE_PT: f32 = MARGIN_EDGE_CLEARANCE_MM * 72.0 / 25.4;
const MARGIN_EDGE_FLOOR_PX: f32 = 4.0;

/// Scales the user's configured margin comment icon size, badge padding, and stack spacing
/// proportionally with the page's zoom factor (`page_scale / UI_PX_PER_PT_AT_100`), clamped to
/// `[0.25, max_zoom]` so icons shrink cleanly at low zoom without becoming unclickable or oversized.
fn scaled_margin_icon_metrics(
    base_icon_size: f32,
    page_scale: f32,
    max_zoom: f32,
) -> (f32, f32, f32) {
    let base = base_icon_size.clamp(MIN_MARGIN_ICON_SIZE, MAX_MARGIN_ICON_SIZE);
    let max_z = max_zoom.clamp(1.0, 3.0);
    let zoom = if page_scale.is_finite() && page_scale > 0.0 {
        (page_scale / UI_PX_PER_PT_AT_100).clamp(0.25, max_z)
    } else {
        1.0
    };
    let icon_size = (base * zoom).clamp(MIN_SCALED_MARGIN_ICON_SIZE, MAX_MARGIN_ICON_SIZE * max_z);
    let pad = (MARGIN_BTN_PADDING * zoom).clamp(2.0, MARGIN_BTN_PADDING * 1.5);
    let slot_gap = (MARGIN_SLOT_GAP * zoom).clamp(2.0, MARGIN_SLOT_GAP * 1.5);
    (icon_size, icon_size + pad, slot_gap)
}

/// Zoom-scaled dimensions for the inline Callout Card popup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CommentPopupMetrics {
    /// Effective zoom multiplier applied to the popup (`0.35..=max_zoom`, or `1.0` when disabled).
    pub(crate) zoom: f32,
    /// Card width in reading mode (logical pixels), clamped inside the viewport.
    pub(crate) read_width: f32,
    /// Card width in edit mode (logical pixels), wide enough for the 9-type switcher and buttons.
    pub(crate) edit_width: f32,
    /// Estimated card height for viewport placement clamping.
    pub(crate) est_height: f32,
    /// Body font size in logical pixels (`base_font_pt * UI_PX_PER_PT_AT_100 * zoom`).
    pub(crate) font_px: f32,
    /// Line height in logical pixels.
    pub(crate) line_height: f32,
    /// Callout icon size in reading mode (logical pixels).
    pub(crate) read_icon_px: f32,
    /// Callout icon size in edit mode (logical pixels).
    pub(crate) edit_icon_px: f32,
    /// Card interior padding (logical pixels).
    pub(crate) pad_px: f32,
    /// Corner radius (logical pixels).
    pub(crate) radius_px: f32,
    /// Multiline editor minimum height (logical pixels).
    pub(crate) editor_min_h: f32,
}

/// Computes zoom-scaled inline comment popup geometry from user settings and the target page's
/// `ToScreen` scale (`page_scale` logical UI pixels per PDF point).
pub(crate) fn compute_comment_popup_metrics(
    base_font_pt: f32,
    base_width: f32,
    scale_with_zoom: bool,
    max_zoom: f32,
    page_scale: Option<f32>,
    view_w: f32,
) -> CommentPopupMetrics {
    let font_pt = base_font_pt.clamp(MIN_COMMENT_POPUP_FONT_PT, MAX_COMMENT_POPUP_FONT_PT);
    let width_100 = base_width.clamp(MIN_COMMENT_POPUP_WIDTH, MAX_COMMENT_POPUP_WIDTH);
    let max_z = max_zoom.clamp(1.0, 3.0);
    let zoom = if scale_with_zoom {
        match page_scale {
            Some(s) if s.is_finite() && s > 0.0 => (s / UI_PX_PER_PT_AT_100).clamp(0.35, max_z),
            _ => 1.0,
        }
    } else {
        1.0
    };
    let max_view_w = if view_w.is_finite() && view_w > 180.0 {
        (view_w - 16.0).max(160.0)
    } else {
        f32::INFINITY
    };
    let read_width = (width_100 * zoom).clamp(136.0, 680.0).min(max_view_w);
    let edit_width = (width_100 * zoom).clamp(288.0, 680.0).min(max_view_w);
    let font_px = (font_pt * UI_PX_PER_PT_AT_100 * zoom).clamp(8.5, 48.0);
    let line_height = (font_px * 1.38).max(font_px + 3.0);
    // Size the reading-mode callout icon to span ~2 text lines so drop-cap wrapping places 2 full
    // lines beside the icon before flowing underneath on line 3 at every font size and zoom level.
    let read_icon_px = (line_height * 2.05).clamp(18.0, 140.0);
    let edit_icon_px = (30.0 * zoom).clamp(22.0, 56.0);
    let pad_px = (12.0 * zoom).clamp(6.0, 20.0);
    let radius_px = (10.0 * zoom).clamp(6.0, 16.0);
    let editor_min_h = (68.0 * zoom).clamp(52.0, 140.0);
    let est_height = (176.0 * zoom).clamp(84.0, 340.0);
    CommentPopupMetrics {
        zoom,
        read_width,
        edit_width,
        est_height,
        font_px,
        line_height,
        read_icon_px,
        edit_icon_px,
        pad_px,
        radius_px,
        editor_min_h,
    }
}

/// Pointer movement distance (logical DIPs) before a press on a margin icon becomes a drag.
const DRAG_THRESHOLD_PX: f32 = 4.0;

/// Maximum interval between two clicks on the same margin icon to open directly in edit mode.
const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);

/// Maximum preview characters shown in a margin icon's hover tooltip.
const TOOLTIP_PREVIEW_CHARS: usize = 80;

const ICON_WARNING_SVG: &[u8] = include_bytes!("../../assets/icons/comment-warning.svg");
const ICON_TIP_SVG: &[u8] = include_bytes!("../../assets/icons/comment-tip.svg");
const ICON_NOTE_SVG: &[u8] = include_bytes!("../../assets/icons/comment-note.svg");
const ICON_COMMENT_SVG: &[u8] = include_bytes!("../../assets/icons/comment-comment.svg");
const ICON_INFO_SVG: &[u8] = include_bytes!("../../assets/icons/comment-info.svg");
const ICON_TODO_SVG: &[u8] = include_bytes!("../../assets/icons/comment-todo.svg");
const ICON_QUESTION_SVG: &[u8] = include_bytes!("../../assets/icons/comment-question.svg");
const ICON_IMPORTANT_SVG: &[u8] = include_bytes!("../../assets/icons/comment-important.svg");
const ICON_CHECK_SVG: &[u8] = include_bytes!("../../assets/icons/comment-check.svg");

const GLOSS_WARNING_SVG: &[u8] = include_bytes!("../../assets/icons/classic/classic-warning.svg");
const GLOSS_LIGHTBULB_ON_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-lightbulb-on.svg");
const GLOSS_TEXT_EDITOR_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-text-editor.svg");
const GLOSS_COMMENT_YELLOW_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-comment-yellow.svg");
const GLOSS_INFO_SVG: &[u8] = include_bytes!("../../assets/icons/classic/classic-info.svg");
const GLOSS_TODO_SVG: &[u8] = include_bytes!("../../assets/icons/classic/classic-todo.svg");
const GLOSS_QUESTION_CIRCLE_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-question-circle.svg");
const GLOSS_STOP_HAND_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-stop-hand.svg");
const GLOSS_HANDSHAKE_GO_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-handshake-go.svg");
const GLOSS_HISTORY_SVG: &[u8] = include_bytes!("../../assets/icons/classic/classic-history.svg");
const GLOSS_IMPORTANT_FLAG_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-important-flag.svg");
const GLOSS_THUMBS_UP_RIBBON_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-thumbs-up-ribbon.svg");

/// Selectable full-color icon packs for callout comments across popups, Callout Cards, margin
/// cards, and the draggable page margin icon overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CommentIconPack {
    /// Default Classic Gloss icon pack (text-editor Note, warning triangle, stop-hand Important,
    /// handshake Verified).
    #[default]
    ClassicGloss,
    /// Alternate Classic Scroll & Ribbon icon pack (history scroll Note, stop-hand Warning, red
    /// flag Important, thumbs-up ribbon Verified).
    ClassicScroll,
    /// Original EcclesiaPDF sculpted vector callout icon pack.
    Classic,
}

impl CommentIconPack {
    /// All selectable comment icon packs in settings display order.
    pub(crate) const ALL: [Self; 3] = [Self::ClassicGloss, Self::ClassicScroll, Self::Classic];

    /// Stable identifier stored in `settings.toml` under [`COMMENT_ICON_PACK`].
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::ClassicGloss => "classic_gloss",
            Self::ClassicScroll => "classic_scroll",
            Self::Classic => "classic",
        }
    }

    /// Parses a stored settings identifier back into a [`CommentIconPack`], defaulting unknown or
    /// empty values to [`Self::ClassicGloss`].
    pub(crate) fn from_id(id: &str) -> Self {
        match id.trim() {
            "classic_gloss" => Self::ClassicGloss,
            "classic_scroll" => Self::ClassicScroll,
            "classic" => Self::Classic,
            _ => Self::ClassicGloss,
        }
    }

    /// Localization key for this icon pack's human-readable name.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::ClassicGloss => "settings.comment_icon_pack.classic_gloss",
            Self::ClassicScroll => "settings.comment_icon_pack.classic_scroll",
            Self::Classic => "settings.comment_icon_pack.classic",
        }
    }
}

/// Reads the configured comment icon pack from settings (default [`CommentIconPack::ClassicGloss`]).
pub(crate) fn comment_icon_pack(live: crate::settings::Live) -> CommentIconPack {
    live.read(|s| s.text(COMMENT_ICON_PACK).map(CommentIconPack::from_id))
        .unwrap_or_default()
}

#[derive(Clone, Copy)]
#[repr(usize)]
enum IconAsset {
    ClassicWarning = 0,
    ClassicTip = 1,
    ClassicNote = 2,
    ClassicComment = 3,
    ClassicInfo = 4,
    ClassicTodo = 5,
    ClassicQuestion = 6,
    ClassicImportant = 7,
    ClassicCheck = 8,
    GlossWarning = 9,
    GlossLightbulbOn = 10,
    GlossTextEditor = 11,
    GlossCommentYellow = 12,
    GlossInfo = 13,
    GlossTodo = 14,
    GlossQuestionCircle = 15,
    GlossStopHand = 16,
    GlossHandshakeGo = 17,
    GlossHistory = 18,
    GlossImportantFlag = 19,
    GlossThumbsUpRibbon = 20,
}

impl IconAsset {
    const COUNT: usize = 21;

    const fn bytes(self) -> &'static [u8] {
        match self {
            Self::ClassicWarning => ICON_WARNING_SVG,
            Self::ClassicTip => ICON_TIP_SVG,
            Self::ClassicNote => ICON_NOTE_SVG,
            Self::ClassicComment => ICON_COMMENT_SVG,
            Self::ClassicInfo => ICON_INFO_SVG,
            Self::ClassicTodo => ICON_TODO_SVG,
            Self::ClassicQuestion => ICON_QUESTION_SVG,
            Self::ClassicImportant => ICON_IMPORTANT_SVG,
            Self::ClassicCheck => ICON_CHECK_SVG,
            Self::GlossWarning => GLOSS_WARNING_SVG,
            Self::GlossLightbulbOn => GLOSS_LIGHTBULB_ON_SVG,
            Self::GlossTextEditor => GLOSS_TEXT_EDITOR_SVG,
            Self::GlossCommentYellow => GLOSS_COMMENT_YELLOW_SVG,
            Self::GlossInfo => GLOSS_INFO_SVG,
            Self::GlossTodo => GLOSS_TODO_SVG,
            Self::GlossQuestionCircle => GLOSS_QUESTION_CIRCLE_SVG,
            Self::GlossStopHand => GLOSS_STOP_HAND_SVG,
            Self::GlossHandshakeGo => GLOSS_HANDSHAKE_GO_SVG,
            Self::GlossHistory => GLOSS_HISTORY_SVG,
            Self::GlossImportantFlag => GLOSS_IMPORTANT_FLAG_SVG,
            Self::GlossThumbsUpRibbon => GLOSS_THUMBS_UP_RIBBON_SVG,
        }
    }

    fn data_uri(self) -> &'static str {
        static CACHE: [OnceLock<String>; IconAsset::COUNT] =
            [const { OnceLock::new() }; IconAsset::COUNT];
        CACHE[self as usize]
            .get_or_init(|| {
                format!(
                    "data:image/svg+xml;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(self.bytes())
                )
            })
            .as_str()
    }
}

/// Reads the configured margin comment icon size in logical pixels, clamped to
/// [`MIN_MARGIN_ICON_SIZE`]..=[`MAX_MARGIN_ICON_SIZE`] (default [`DEFAULT_MARGIN_ICON_SIZE`]).
pub(crate) fn margin_icon_size(live: crate::settings::Live) -> f32 {
    live.read(|s| s.number(COMMENT_MARGIN_ICON_SIZE))
        .filter(|n| n.is_finite())
        .map_or(DEFAULT_MARGIN_ICON_SIZE, |n| {
            (n as f32).clamp(MIN_MARGIN_ICON_SIZE, MAX_MARGIN_ICON_SIZE)
        })
}

/// Reads the configured comment popup base font size in points at 100% zoom (default `11 pt`).
pub(crate) fn comment_popup_font_pt(live: crate::settings::Live) -> f32 {
    live.read(|s| s.number(COMMENT_POPUP_FONT_PT))
        .filter(|n| n.is_finite())
        .map_or(DEFAULT_COMMENT_POPUP_FONT_PT, |n| {
            (n as f32).clamp(MIN_COMMENT_POPUP_FONT_PT, MAX_COMMENT_POPUP_FONT_PT)
        })
}

/// Reads the configured comment popup base width in logical pixels at 100% zoom (default `320 px`).
pub(crate) fn comment_popup_width(live: crate::settings::Live) -> f32 {
    live.read(|s| s.number(COMMENT_POPUP_WIDTH))
        .filter(|n| n.is_finite())
        .map_or(DEFAULT_COMMENT_POPUP_WIDTH, |n| {
            (n as f32).clamp(MIN_COMMENT_POPUP_WIDTH, MAX_COMMENT_POPUP_WIDTH)
        })
}

/// Reads whether inline comment popups scale proportionally with document zoom (default `true`).
pub(crate) fn comment_popup_scale_with_zoom(live: crate::settings::Live) -> bool {
    live.read(|s| s.flag(COMMENT_POPUP_SCALE_WITH_ZOOM))
        .unwrap_or(true)
}

/// Reads the maximum zoom multiplier for margin comment icons and comment popups (default `2.0x`).
pub(crate) fn comment_max_zoom_scale(live: crate::settings::Live) -> f32 {
    let pct = live
        .read(|s| s.number(COMMENT_MAX_ZOOM_SCALE))
        .filter(|n| n.is_finite())
        .map_or(DEFAULT_COMMENT_MAX_ZOOM_PCT, |n| {
            (n as f32).clamp(MIN_COMMENT_MAX_ZOOM_PCT, MAX_COMMENT_MAX_ZOOM_PCT)
        });
    (pct / 100.0).clamp(1.0, 3.0)
}

/// Reads whether long callout card text should wrap flush-left underneath the top-left icon
/// (default `true`).
pub(crate) fn dropcap_wrap_enabled(live: crate::settings::Live) -> bool {
    live.read(|s| s.flag(CALLOUT_DROPCAP_WRAP)).unwrap_or(true)
}

/// Reads whether comments display raw Markdown syntax instead of formatted bold/italic runs
/// (default `false` = formatted output).
pub(crate) fn show_raw_syntax(live: crate::settings::Live) -> bool {
    live.read(|s| s.flag(CALLOUT_SHOW_RAW_SYNTAX))
        .unwrap_or(false)
}

/// Nine colorful callout comment types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CommentKind {
    Warning,
    Tip,
    Note,
    Comment,
    Info,
    Todo,
    Question,
    Important,
    Verified,
}

impl CommentKind {
    /// All nine callout types in picker display order.
    pub(crate) const ALL: [Self; 9] = [
        Self::Warning,
        Self::Tip,
        Self::Note,
        Self::Comment,
        Self::Info,
        Self::Todo,
        Self::Question,
        Self::Important,
        Self::Verified,
    ];

    /// Stable PDF annotation `/Name` string stored in `annotation.icon`.
    pub(crate) const fn pdf_name(self) -> &'static str {
        match self {
            Self::Warning => "CalloutWarning",
            Self::Tip => "CalloutTip",
            Self::Note => "CalloutNote",
            Self::Comment => "CalloutComment",
            Self::Info => "CalloutInfo",
            Self::Todo => "CalloutTodo",
            Self::Question => "CalloutQuestion",
            Self::Important => "CalloutImportant",
            Self::Verified => "CalloutCheck",
        }
    }

    /// Parses a stored PDF annotation `/Name` back into a [`CommentKind`].
    pub(crate) fn from_pdf_name(name: &str) -> Option<Self> {
        match name.trim() {
            "CalloutWarning" => Some(Self::Warning),
            "CalloutTip" => Some(Self::Tip),
            "CalloutNote" => Some(Self::Note),
            "CalloutComment" => Some(Self::Comment),
            "CalloutInfo" => Some(Self::Info),
            "CalloutTodo" => Some(Self::Todo),
            "CalloutQuestion" => Some(Self::Question),
            "CalloutImportant" => Some(Self::Important),
            "CalloutCheck" => Some(Self::Verified),
            _ => None,
        }
    }

    /// Resolves the callout kind for `annotation` when it should appear as a callout comment
    /// (explicit callout icon, or a non-empty non-textbox legacy comment defaulting to `Comment`).
    pub(crate) fn for_annotation(annotation: &Annotation) -> Option<Self> {
        Self::from_pdf_name(&annotation.icon).or_else(|| {
            (!annotation.contents.trim().is_empty() && !annotation.is_text_box())
                .then_some(Self::Comment)
        })
    }

    /// Localization key for this callout type's human-readable name.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Warning => "annotate.callout.warning",
            Self::Tip => "annotate.callout.tip",
            Self::Note => "annotate.callout.note",
            Self::Comment => "annotate.callout.comment",
            Self::Info => "annotate.callout.info",
            Self::Todo => "annotate.callout.todo",
            Self::Question => "annotate.callout.question",
            Self::Important => "annotate.callout.important",
            Self::Verified => "annotate.callout.verified",
        }
    }

    /// Soft pastel PDF highlight color (`0xRRGGBB`) paired with this callout type.
    pub(crate) const fn highlight_hex(self) -> u32 {
        match self {
            Self::Warning => 0xFC_D34D,
            Self::Tip => 0xE0_E7FF,
            Self::Note => 0xFE_F08A,
            Self::Comment => 0xFD_E047,
            Self::Info => 0xA5_F3FC,
            Self::Todo => 0xFD_BA74,
            Self::Question => 0x93_C5FD,
            Self::Important => 0xFD_A4AF,
            Self::Verified => 0x86_EFAC,
        }
    }

    /// Clean pastel callout card background tint (`0xRRGGBB`) paired with dark `#1f2421` ink.
    pub(crate) const fn card_bg(self) -> u32 {
        match self {
            Self::Warning => 0xFE_F3C7,
            Self::Tip => 0xF1_F5F9,
            Self::Note => 0xFE_FCE8,
            Self::Comment => 0xFF_FBEB,
            Self::Info => 0xEC_FEFF,
            Self::Todo => 0xFF_EDD5,
            Self::Question => 0xEF_F6FF,
            Self::Important => 0xFF_F1F2,
            Self::Verified => 0xF0_FDF4,
        }
    }

    /// Crisp callout card border color (`0xRRGGBB`).
    pub(crate) const fn card_border(self) -> u32 {
        match self {
            Self::Warning => 0xF5_9E0B,
            Self::Tip => 0x94_A3B8,
            Self::Note => 0xEA_B308,
            Self::Comment => 0xFB_BF24,
            Self::Info => 0x67_E8F9,
            Self::Todo => 0xFD_BA74,
            Self::Question => 0x60_A5FA,
            Self::Important => 0xFB_7185,
            Self::Verified => 0x4A_DE80,
        }
    }

    const fn asset_for(self, pack: CommentIconPack) -> IconAsset {
        match (pack, self) {
            (CommentIconPack::ClassicGloss, Self::Warning) => IconAsset::GlossWarning,
            (CommentIconPack::ClassicGloss, Self::Tip) => IconAsset::GlossLightbulbOn,
            (CommentIconPack::ClassicGloss, Self::Note) => IconAsset::GlossTextEditor,
            (CommentIconPack::ClassicGloss, Self::Comment) => IconAsset::GlossCommentYellow,
            (CommentIconPack::ClassicGloss, Self::Info) => IconAsset::GlossInfo,
            (CommentIconPack::ClassicGloss, Self::Todo) => IconAsset::GlossTodo,
            (CommentIconPack::ClassicGloss, Self::Question) => IconAsset::GlossQuestionCircle,
            (CommentIconPack::ClassicGloss, Self::Important) => IconAsset::GlossStopHand,
            (CommentIconPack::ClassicGloss, Self::Verified) => IconAsset::GlossHandshakeGo,

            (CommentIconPack::ClassicScroll, Self::Warning) => IconAsset::GlossStopHand,
            (CommentIconPack::ClassicScroll, Self::Tip) => IconAsset::GlossLightbulbOn,
            (CommentIconPack::ClassicScroll, Self::Note) => IconAsset::GlossHistory,
            (CommentIconPack::ClassicScroll, Self::Comment) => IconAsset::GlossCommentYellow,
            (CommentIconPack::ClassicScroll, Self::Info) => IconAsset::GlossInfo,
            (CommentIconPack::ClassicScroll, Self::Todo) => IconAsset::GlossTodo,
            (CommentIconPack::ClassicScroll, Self::Question) => IconAsset::GlossQuestionCircle,
            (CommentIconPack::ClassicScroll, Self::Important) => IconAsset::GlossImportantFlag,
            (CommentIconPack::ClassicScroll, Self::Verified) => IconAsset::GlossThumbsUpRibbon,

            (CommentIconPack::Classic, Self::Warning) => IconAsset::ClassicWarning,
            (CommentIconPack::Classic, Self::Tip) => IconAsset::ClassicTip,
            (CommentIconPack::Classic, Self::Note) => IconAsset::ClassicNote,
            (CommentIconPack::Classic, Self::Comment) => IconAsset::ClassicComment,
            (CommentIconPack::Classic, Self::Info) => IconAsset::ClassicInfo,
            (CommentIconPack::Classic, Self::Todo) => IconAsset::ClassicTodo,
            (CommentIconPack::Classic, Self::Question) => IconAsset::ClassicQuestion,
            (CommentIconPack::Classic, Self::Important) => IconAsset::ClassicImportant,
            (CommentIconPack::Classic, Self::Verified) => IconAsset::ClassicCheck,
        }
    }

    /// Cached `data:image/svg+xml;base64,...` URI for this callout's full-color SVG asset in `pack`.
    pub(crate) fn icon_uri_for(self, pack: CommentIconPack) -> &'static str {
        self.asset_for(pack).data_uri()
    }

    /// Renders this callout's full-color SVG from `pack` at `size` logical DIPs WITHOUT any tint
    /// so all original gradients and highlights stay vibrant.
    pub(crate) fn icon_view_for(self, pack: CommentIconPack, size: f32) -> impl IntoElement {
        image(self.icon_uri_for(pack))
            .w(px(size))
            .h(px(size))
            .flex_shrink(0.0)
            .object_fit(ResizeMode::Contain)
            .accessibility_elements_hidden(true)
    }

    /// Cached `data:image/svg+xml;base64,...` URI for this callout's default (`ClassicGloss`) full-color
    /// SVG asset.
    #[allow(dead_code)]
    pub(crate) fn icon_uri(self) -> &'static str {
        self.icon_uri_for(CommentIconPack::ClassicGloss)
    }

    /// Renders this callout's default (`ClassicGloss`) full-color SVG at `size` logical DIPs WITHOUT any
    /// tint so all original gradients and highlights stay vibrant.
    #[allow(dead_code)]
    pub(crate) fn icon_view(self, size: f32) -> impl IntoElement {
        self.icon_view_for(CommentIconPack::ClassicGloss, size)
    }
}

/// One styled inline text span parsed from simple Markdown (`***bold italic***`, `**bold**`,
/// `*italic*`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TextRun {
    text: String,
    bold: bool,
    italic: bool,
}

fn push_run(out: &mut Vec<TextRun>, slice: &str, bold: bool, italic: bool) {
    if slice.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.bold == bold
        && last.italic == italic
    {
        last.text.push_str(slice);
        return;
    }
    out.push(TextRun {
        text: slice.to_owned(),
        bold,
        italic,
    });
}

/// Finds the byte offset of a closing `delim` (`"***"` or `"**"`) on the same line, ensuring
/// non-empty content with at least one non-whitespace character (tolerates trailing whitespace
/// accidentally wrapped inside `**... **` while refusing empty/whitespace-only spans).
fn find_closing_multi(line: &str, delim: &str) -> Option<usize> {
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(delim) {
        let end = search_from + rel;
        if end > 0 && line[..end].chars().any(|c| !c.is_whitespace()) {
            return Some(end);
        }
        search_from = end + 1;
    }
    None
}

/// Finds the byte offset of a standalone closing single `'*'` (not part of `**`) on the same line,
/// ensuring non-empty content whose last character is not whitespace (so math like `2 * 3 * 4`
/// never pairs with an earlier unclosed `*`).
fn find_closing_single_star(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    for i in 1..bytes.len() {
        if bytes[i] == b'*'
            && bytes[i - 1] != b'*'
            && (i + 1 == bytes.len() || bytes[i + 1] != b'*')
            && line[..i]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace())
        {
            return Some(i);
        }
    }
    None
}

fn parse_inline_runs(input: &str, bold: bool, italic: bool, out: &mut Vec<TextRun>) {
    let mut pos = 0usize;
    while pos < input.len() {
        let rest = &input[pos..];
        let Some(star) = rest.find('*') else {
            push_run(out, rest, bold, italic);
            break;
        };
        if star > 0 {
            push_run(out, &rest[..star], bold, italic);
            pos += star;
        }

        let rem = &input[pos..];
        let line_end = rem.find('\n').unwrap_or(rem.len());
        let line = &rem[..line_end];

        if !bold && !italic && line.starts_with("***") {
            let after = &line[3..];
            if after.chars().next().is_some_and(|c| !c.is_whitespace())
                && let Some(end) = find_closing_multi(after, "***")
            {
                push_run(out, &after[..end], true, true);
                pos += 3 + end + 3;
                continue;
            }
        }

        if !bold && line.starts_with("**") {
            let after = &line[2..];
            if after.chars().next().is_some_and(|c| !c.is_whitespace())
                && let Some(end) = find_closing_multi(after, "**")
            {
                parse_inline_runs(&after[..end], true, italic, out);
                pos += 2 + end + 2;
                continue;
            }
        }

        if !italic && line.starts_with('*') && !line.starts_with("**") {
            let after = &line[1..];
            if after.chars().next().is_some_and(|c| !c.is_whitespace())
                && let Some(end) = find_closing_single_star(after)
            {
                parse_inline_runs(&after[..end], bold, true, out);
                pos += 1 + end + 1;
                continue;
            }
        }

        // Unmatched or non-delimiting `*`: preserve literally without swallowing text.
        push_run(out, "*", bold, italic);
        pos += 1;
    }
}

/// Parses simple inline Markdown (`***bold italic***`, `**bold**`, `*italic*`) into styled text
/// runs without swallowing unmatched `*` characters or bullet/math asterisks.
fn parse_inline_markdown(input: &str) -> Vec<TextRun> {
    let mut out = Vec::new();
    parse_inline_runs(input, false, false, &mut out);
    out
}

/// Renders a slice of parsed [`TextRun`]s into an NSH [`Text`] element with bold and italic spans.
fn render_runs(runs: &[TextRun], text_color: Hsla, font_px: f32, line_height: f32) -> Text {
    if runs.is_empty() {
        return text("")
            .text_size(px(font_px))
            .line_height(px(line_height))
            .text_color(text_color);
    }
    if runs.len() == 1 && !runs[0].bold && !runs[0].italic {
        return text(runs[0].text.clone())
            .text_size(px(font_px))
            .line_height(px(line_height))
            .text_color(text_color);
    }

    let mut root = text("")
        .text_size(px(font_px))
        .line_height(px(line_height))
        .text_color(text_color);
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let mut span = text(run.text.clone())
            .text_size(px(font_px))
            .line_height(px(line_height))
            .text_color(text_color);
        if run.bold {
            span = span.font_weight(FontWeight::BOLD);
        }
        if run.italic {
            span = span.italic();
        }
        root = root.child(span);
    }
    root
}

/// One non-whitespace word preserving mixed inline styles across its character slices.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StyledWord {
    parts: Vec<TextRun>,
}

fn runs_to_paragraphs(runs: &[TextRun]) -> Vec<Vec<StyledWord>> {
    let mut paragraphs: Vec<Vec<StyledWord>> = vec![Vec::new()];
    let mut current_word: Vec<TextRun> = Vec::new();

    let flush_word = |paragraphs: &mut Vec<Vec<StyledWord>>, word: &mut Vec<TextRun>| {
        if !word.is_empty() {
            paragraphs
                .last_mut()
                .expect("at least one paragraph")
                .push(StyledWord {
                    parts: std::mem::take(word),
                });
        }
    };

    for run in runs {
        let mut seg_start: Option<usize> = None;
        for (idx, ch) in run.text.char_indices() {
            if ch == '\n' {
                if let Some(start) = seg_start.take() {
                    let piece = &run.text[start..idx];
                    push_run(&mut current_word, piece, run.bold, run.italic);
                }
                flush_word(&mut paragraphs, &mut current_word);
                paragraphs.push(Vec::new());
            } else if ch.is_whitespace() {
                if let Some(start) = seg_start.take() {
                    let piece = &run.text[start..idx];
                    push_run(&mut current_word, piece, run.bold, run.italic);
                }
                flush_word(&mut paragraphs, &mut current_word);
            } else if seg_start.is_none() {
                seg_start = Some(idx);
            }
        }
        if let Some(start) = seg_start {
            let piece = &run.text[start..];
            push_run(&mut current_word, piece, run.bold, run.italic);
        }
    }
    flush_word(&mut paragraphs, &mut current_word);
    paragraphs
}

/// Estimates the horizontal glyph advance in logical pixels for a single character in proportional
/// sans-serif UI text (Segoe UI) at `font_px`.
fn estimate_char_width_px(ch: char, font_px: f32, bold: bool) -> f32 {
    let ratio = match ch {
        'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '|' | '\''
        | '`' | '(' | ')' | '[' | ']' => 0.28,
        '-' | '/' | '\\' | '"' | '1' => 0.38,
        'm' | 'w' | 'M' | 'W' | '@' | '%' | '&' => 0.78,
        'A'..='Z' => 0.62,
        c if (c as u32) >= 0x2E80 => 0.95,
        _ => 0.50,
    };
    let bold_scale = if bold { 1.06 } else { 1.0 };
    font_px * ratio * bold_scale
}

/// Estimates the rendered pixel width of a styled word by summing per-character advances across
/// all of its inline-styled segments.
fn estimate_word_width_px(word: &StyledWord, font_px: f32) -> f32 {
    word.parts
        .iter()
        .flat_map(|part| {
            part.text
                .chars()
                .map(move |ch| estimate_char_width_px(ch, font_px, part.bold))
        })
        .sum()
}

fn flatten_lines_to_runs(lines: Vec<Vec<StyledWord>>) -> Vec<TextRun> {
    let mut out = Vec::new();
    for (line_idx, words) in lines.into_iter().enumerate() {
        if line_idx > 0 {
            push_run(&mut out, "\n", false, false);
        }
        for (word_idx, word) in words.into_iter().enumerate() {
            if word_idx > 0 {
                let (space_bold, space_italic) = match (out.last(), word.parts.first()) {
                    (Some(prev), Some(next))
                        if prev.bold == next.bold && prev.italic == next.italic =>
                    {
                        (prev.bold, prev.italic)
                    }
                    _ => (false, false),
                };
                push_run(&mut out, " ", space_bold, space_italic);
            }
            for part in word.parts {
                push_run(&mut out, &part.text, part.bold, part.italic);
            }
        }
    }
    out
}

/// Splits parsed `runs` into `(beside_runs, below_runs)` at word boundaries using weighted
/// proportional glyph-advance widths so the first `(icon_px / line_height).floor().clamp(2, 4)`
/// lines (at least 2 lines) sit beside the top-left icon and all subsequent text flows flush-left
/// directly beneath the icon while preserving bold/italic styling across the split.
fn split_runs_around_icon(
    runs: &[TextRun],
    icon_px: f32,
    card_inner_width: f32,
    font_px: f32,
    line_height: f32,
    gap_px: f32,
) -> (Vec<TextRun>, Vec<TextRun>) {
    if runs.iter().all(|r| r.text.trim().is_empty()) {
        return (Vec::new(), Vec::new());
    }

    let beside_line_cap = (icon_px / line_height.max(8.0)).floor().clamp(2.0, 4.0) as usize;
    let beside_width = (card_inner_width - icon_px - gap_px).max(40.0);
    let max_line_px = beside_width * 0.96;
    let effective_font_px = font_px.max(6.0);
    let space_w = effective_font_px * 0.28;

    let paragraphs = runs_to_paragraphs(runs);
    let mut beside_lines: Vec<Vec<StyledWord>> = Vec::with_capacity(beside_line_cap);
    let mut below_paragraphs: Vec<Vec<StyledWord>> = Vec::new();
    let mut overflowed = false;

    for para in paragraphs {
        if overflowed {
            below_paragraphs.push(para);
            continue;
        }
        if para.is_empty() {
            if beside_lines.len() < beside_line_cap {
                beside_lines.push(Vec::new());
            } else {
                overflowed = true;
                below_paragraphs.push(Vec::new());
            }
            continue;
        }

        let mut current: Vec<StyledWord> = Vec::new();
        let mut current_w = 0.0f32;
        let mut remainder: Vec<StyledWord> = Vec::new();

        for word in para {
            if overflowed {
                remainder.push(word);
                continue;
            }
            let word_w = estimate_word_width_px(&word, effective_font_px);
            if current.is_empty() {
                if beside_lines.len() < beside_line_cap {
                    current.push(word);
                    current_w = word_w;
                } else {
                    overflowed = true;
                    remainder.push(word);
                }
            } else if current_w + space_w + word_w <= max_line_px {
                current.push(word);
                current_w += space_w + word_w;
            } else {
                beside_lines.push(std::mem::take(&mut current));
                if beside_lines.len() < beside_line_cap {
                    current.push(word);
                    current_w = word_w;
                } else {
                    overflowed = true;
                    remainder.push(word);
                }
            }
        }

        if !current.is_empty() {
            beside_lines.push(current);
        }
        if !remainder.is_empty() {
            below_paragraphs.push(remainder);
        }
    }

    while below_paragraphs.last().is_some_and(Vec::is_empty) {
        below_paragraphs.pop();
    }

    (
        flatten_lines_to_runs(beside_lines),
        flatten_lines_to_runs(below_paragraphs),
    )
}

/// Renders the styled Callout Card body with inline Markdown (`***bold italic***`, `**bold**`,
/// `*italic*`), or literal Markdown syntax when `raw_syntax` is `true`, at standard `13 px` UI size.
pub(crate) fn callout_text_body(
    kind: CommentKind,
    body_text: &str,
    icon_px: f32,
    card_inner_width: f32,
    dropcap_wrap: bool,
    pack: CommentIconPack,
    raw_syntax: bool,
) -> View {
    callout_text_body_scaled(
        kind,
        body_text,
        icon_px,
        card_inner_width,
        dropcap_wrap,
        pack,
        raw_syntax,
        13.0,
        CALLOUT_LINE_HEIGHT,
    )
}

/// Renders the styled Callout Card body at an explicit zoom-scaled `(font_px, line_height)`.
#[expect(
    clippy::too_many_arguments,
    reason = "renders callout body with explicit zoom-scaled font and layout metrics"
)]
pub(crate) fn callout_text_body_scaled(
    kind: CommentKind,
    body_text: &str,
    icon_px: f32,
    card_inner_width: f32,
    dropcap_wrap: bool,
    pack: CommentIconPack,
    raw_syntax: bool,
    font_px: f32,
    line_height: f32,
) -> View {
    let ink = Hsla::from(rgb(CALLOUT_TEXT_INK));
    let gap_px = (ICON_TEXT_GAP_PX * (font_px / 13.0)).clamp(5.0, 18.0);
    let trimmed = body_text.trim();
    let all_runs = if raw_syntax {
        if trimmed.is_empty() {
            Vec::new()
        } else {
            vec![TextRun {
                text: trimmed.to_owned(),
                bold: false,
                italic: false,
            }]
        }
    } else {
        parse_inline_markdown(trimmed)
    };

    if !dropcap_wrap {
        return view()
            .w_full()
            .flex_row()
            .items_start()
            .gap(px(gap_px))
            .child(kind.icon_view_for(pack, icon_px))
            .child(view().flex_1().min_w(px(0.0)).child(render_runs(
                &all_runs,
                ink,
                font_px,
                line_height,
            )));
    }

    let (beside_runs, below_runs) = split_runs_around_icon(
        &all_runs,
        icon_px,
        card_inner_width,
        font_px,
        line_height,
        gap_px,
    );
    let top_row = view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(gap_px))
        .child(kind.icon_view_for(pack, icon_px))
        .child(
            render_runs(&beside_runs, ink, font_px, line_height)
                .flex_1()
                .min_w(px(0.0)),
        );

    let mut container = view().w_full().gap(px(2.0)).child(top_row);
    if !below_runs.is_empty() {
        container = container.child(render_runs(&below_runs, ink, font_px, line_height).w_full());
    }
    container
}

/// Exact affine inverse of [`ToScreen::apply`]: maps screen coordinates `(sx, sy)` back into PDF
/// page points, returning `None` for singular or non-finite transforms.
pub(crate) fn invert_to_screen(to_screen: ToScreen, sx: f32, sy: f32) -> Option<PagePoint> {
    let [a, b, c, d, e, f] = to_screen.m;
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() < 1e-6 {
        return None;
    }
    let dx = sx - e;
    let dy = sy - f;
    let x = (d * dx - c * dy) / det;
    let y = (-b * dx + a * dy) / det;
    (x.is_finite() && y.is_finite()).then_some(PagePoint { x, y })
}

/// One positioned margin comment icon computed for the visible page overlay.
#[derive(Debug, Clone, PartialEq)]
struct MarginIconSlot {
    target: Target,
    page: usize,
    kind: CommentKind,
    preview: String,
    is_left: bool,
    custom_positioned: bool,
    x: f32,
    y: f32,
    /// Zoom-scaled icon glyph size in logical pixels.
    icon_size: f32,
    /// Zoom-scaled interactive badge box size in logical pixels.
    btn_size: f32,
}

/// Screen-space bounding rectangle of one visible page.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PageScreenRect {
    page: usize,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

fn page_screen_rect(page: usize, to_screen: ToScreen, page_w: f32, page_h: f32) -> PageScreenRect {
    let corners = [
        to_screen.apply(PagePoint { x: 0.0, y: 0.0 }),
        to_screen.apply(PagePoint { x: page_w, y: 0.0 }),
        to_screen.apply(PagePoint { x: 0.0, y: page_h }),
        to_screen.apply(PagePoint {
            x: page_w,
            y: page_h,
        }),
    ];
    let left = corners.iter().map(|p| p.0).reduce(f32::min).unwrap_or(0.0);
    let right = corners.iter().map(|p| p.0).reduce(f32::max).unwrap_or(0.0);
    let top = corners.iter().map(|p| p.1).reduce(f32::min).unwrap_or(0.0);
    let bottom = corners.iter().map(|p| p.1).reduce(f32::max).unwrap_or(0.0);
    PageScreenRect {
        page,
        left,
        right,
        top,
        bottom,
    }
}

/// Clamps a comment icon's top-left screen position `(x, y)` so the full `btn_size × btn_size`
/// badge stays strictly inside `rect`.
fn clamp_icon_top_left_to_page(rect: PageScreenRect, x: f32, y: f32, btn_size: f32) -> (f32, f32) {
    let max_x = (rect.right - btn_size).max(rect.left);
    let max_y = (rect.bottom - btn_size).max(rect.top);
    (x.clamp(rect.left, max_x), y.clamp(rect.top, max_y))
}

/// Pure placement + per-`(page, side)` collision-avoidance solver for margin comment icons.
///
/// Every comment icon (auto-placed or user-dragged) is kept strictly inside its page rectangle.
/// Annotations with an explicit `annotation.icon_pos` are projected directly to their chosen
/// page location (clamped to the page bounds) and bypass the automatic margin collision solver.
fn compute_margin_icon_slots(
    maps: &[(usize, ToScreen, f32, f32)],
    annotations_by_page: &[(usize, Vec<Annotation>)],
    base_icon_size: f32,
    max_zoom: f32,
) -> Vec<MarginIconSlot> {
    let rects: Vec<PageScreenRect> = maps
        .iter()
        .map(|&(page, to_screen, w, h)| page_screen_rect(page, to_screen, w, h))
        .collect();

    struct MarginColumn {
        min_y: f32,
        max_y: f32,
        min_spacing: f32,
        slots: Vec<MarginIconSlot>,
    }

    let mut grouped: BTreeMap<(usize, bool), MarginColumn> = BTreeMap::new();
    let mut custom_slots: Vec<MarginIconSlot> = Vec::new();

    for &(page, to_screen, _, _) in maps {
        let Some(page_rect) = rects.iter().find(|r| r.page == page).copied() else {
            continue;
        };
        let Some((_, annots)) = annotations_by_page.iter().find(|(p, _)| *p == page) else {
            continue;
        };

        let page_width_px = (page_rect.right - page_rect.left).max(0.0);
        let page_height_px = (page_rect.bottom - page_rect.top).max(0.0);
        let [a, b, ..] = to_screen.m;
        let page_scale = a.hypot(b);
        let (icon_size, btn_size, slot_gap) =
            scaled_margin_icon_metrics(base_icon_size, page_scale, max_zoom);
        let min_spacing = btn_size + slot_gap;
        let edge_gap = (MARGIN_EDGE_PAGE_PT * page_scale).max(MARGIN_EDGE_FLOOR_PX);

        // Keep auto-placed icons strictly INSIDE the page's left/right margins (never in the
        // outer grey gutter outside the page).
        let max_x_inset = (page_width_px - btn_size).max(0.0) * 0.5;
        let inner_x_gap = edge_gap.min(max_x_inset);
        let left_x = page_rect.left + inner_x_gap;
        let right_x = (page_rect.right - btn_size - inner_x_gap).max(page_rect.left);
        let max_y_inset = (page_height_px - btn_size).max(0.0) * 0.5;
        let inner_y_gap =
            (6.0_f32 * (page_scale / UI_PX_PER_PT_AT_100).clamp(0.4, 1.5)).min(max_y_inset);
        let min_y = page_rect.top + inner_y_gap;
        let max_y = (page_rect.bottom - btn_size - inner_y_gap).max(min_y);
        let page_mid_x = (page_rect.left + page_rect.right) * 0.5;

        for annotation in annots {
            let Some(kind) = CommentKind::for_annotation(annotation) else {
                continue;
            };
            let normalized = notes::normalize(&annotation.contents);
            let preview = notes::first_line(&normalized, TOOLTIP_PREVIEW_CHARS);
            let target = Target {
                page: annotation.page,
                id: annotation.id.clone(),
            };

            if let Some(custom_pt) = annotation.icon_pos {
                let (sx, sy) = to_screen.apply(custom_pt);
                let (clamped_x, clamped_y) = clamp_icon_top_left_to_page(
                    page_rect,
                    sx - btn_size * 0.5,
                    sy - btn_size * 0.5,
                    btn_size,
                );
                custom_slots.push(MarginIconSlot {
                    target,
                    page,
                    kind,
                    preview,
                    is_left: clamped_x + btn_size * 0.5 <= page_mid_x,
                    custom_positioned: true,
                    x: clamped_x,
                    y: clamped_y,
                    icon_size,
                    btn_size,
                });
                continue;
            }

            let Some(bounds) = edit::bounds(annotation) else {
                continue;
            };
            let cx = (bounds.x0 + bounds.x1) * 0.5;
            let cy = (bounds.y0 + bounds.y1) * 0.5;
            let (sx, sy) = to_screen.apply(PagePoint { x: cx, y: cy });
            let is_left = sx <= page_mid_x;
            let x = if is_left { left_x } else { right_x };
            let y = (sy - btn_size * 0.5).clamp(min_y, max_y);

            // Never drop off-top icons before solving column overlaps: keeping all annotations on
            // the page in the solver guarantees every icon's vertical offset relative to the page
            // stays strictly scroll-invariant (zero bounce as upper icons pass the top edge).
            grouped
                .entry((page, is_left))
                .or_insert_with(|| MarginColumn {
                    min_y,
                    max_y,
                    min_spacing,
                    slots: Vec::new(),
                })
                .slots
                .push(MarginIconSlot {
                    target,
                    page,
                    kind,
                    preview,
                    is_left,
                    custom_positioned: false,
                    x,
                    y,
                    icon_size,
                    btn_size,
                });
        }
    }

    let mut out = Vec::new();
    for MarginColumn {
        min_y,
        max_y,
        min_spacing,
        mut slots,
    } in grouped.into_values()
    {
        slots.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.target.id.cmp(&b.target.id)));
        // Forward pass: avoid vertical overlaps.
        let mut next_min_y = min_y;
        for slot in &mut slots {
            if slot.y < next_min_y {
                slot.y = next_min_y;
            }
            next_min_y = slot.y + min_spacing;
        }
        // Backward pass: if stacking pushed icons past the bottom of the page, pull the column
        // upward so every icon stays strictly inside `[min_y, max_y]`.
        if slots.last().is_some_and(|last| last.y > max_y) {
            let mut prev_max_y = max_y;
            for slot in slots.iter_mut().rev() {
                if slot.y > prev_max_y {
                    slot.y = prev_max_y;
                }
                slot.y = slot.y.clamp(min_y, max_y);
                prev_max_y = (slot.y - min_spacing).max(min_y);
            }
        }
        out.extend(slots);
    }
    out.extend(custom_slots);
    out
}

/// Active drag metadata for freely repositioning a margin comment icon anywhere inside its page.
///
/// Mutated only on drag start, threshold crossing, and drag end; live pointer movement updates
/// `drag_delta` separately so only the dragged icon's compositor transform updates per frame.
#[derive(Debug, Clone, PartialEq)]
struct ActiveDrag {
    target: Target,
    page: usize,
    page_rect: PageScreenRect,
    btn_size: f32,
    origin_x: f32,
    origin_y: f32,
    start_x: f32,
    start_y: f32,
    moved: bool,
}

fn hsla_alpha(hex: u32, alpha: f32) -> Hsla {
    let mut color = Hsla::from(rgb(hex));
    color.a = alpha;
    color
}

/// Stable structural descriptor for a mounted margin comment icon (rebuilt only when visible
/// pages, annotation edits, or the icon pack change, never while scrolling).
#[derive(Debug, Clone, PartialEq, Eq)]
struct MarginIconItem {
    target: Target,
    page: usize,
    kind: CommentKind,
    preview: String,
    custom_positioned: bool,
}

/// Live scroll/zoom geometry for one mounted margin comment icon.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MarginIconGeom {
    x: f32,
    y: f32,
    icon_size: f32,
    btn_size: f32,
    is_left: bool,
}

impl Default for MarginIconGeom {
    fn default() -> Self {
        Self {
            x: -10_000.0,
            y: -10_000.0,
            icon_size: DEFAULT_MARGIN_ICON_SIZE,
            btn_size: DEFAULT_MARGIN_ICON_SIZE + MARGIN_BTN_PADDING,
            is_left: true,
        }
    }
}

fn margin_icon_badge_reactive(
    kind: CommentKind,
    pack: CommentIconPack,
    geom: impl Fn() -> MarginIconGeom + Copy + 'static,
) -> View {
    view()
        .w(move || Length::from(px(geom().btn_size)))
        .h(move || Length::from(px(geom().btn_size)))
        .rounded(move || px((geom().btn_size * 0.22).clamp(4.0, 14.0)))
        .items_center()
        .justify_center()
        .bg(hsla_alpha(kind.card_bg(), 0.88))
        .border_1()
        .border_color(hsla_alpha(kind.card_border(), 0.72))
        .shadow_sm()
        .child(
            image(kind.icon_uri_for(pack))
                .w(move || Length::from(px(geom().icon_size)))
                .h(move || Length::from(px(geom().icon_size)))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
                .accessibility_elements_hidden(true),
        )
}

fn margin_icon_menu_row(
    label_key: &'static str,
    destructive: bool,
    on_select: impl Fn() + 'static,
) -> impl IntoElement {
    menu_item()
        .destructive(destructive)
        .accessibility_label(t!(label_key))
        .on_select(on_select)
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2p5()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .child(
            text(move || t!(label_key))
                .flex_auto()
                .min_w(px(0.0))
                .text_size(px(13.0))
                .text_color(move || {
                    if destructive {
                        theme().destructive
                    } else {
                        theme().popover_foreground
                    }
                }),
        )
}

/// Absolute pass-through overlay mounted inside `canvas_host` displaying colorful comment callout
/// icons along the left or right margin of each visible page (or at any user-dragged position on
/// the page).
///
/// - Single click opens the styled Callout Card in clean reading mode (or edit mode if empty).
/// - Double click opens directly in edit mode.
/// - Dragging repositions the icon anywhere on the page and persists its page coordinate.
/// - Right click exposes Edit, Reset position to margin, Open in sidebar, and Delete.
pub(crate) fn comment_margin_icons_overlay(annotate: AnnotateState) -> impl IntoElement {
    let active_drag: Signal<Option<ActiveDrag>> = signal(None);
    let drag_delta: Signal<(f32, f32)> = signal((0.0, 0.0));
    let last_click: Signal<Option<(Target, Instant)>> = signal(None);
    cleanup(move || {
        active_drag.set(None);
        drag_delta.set((0.0, 0.0));
        last_click.set(None);
    });

    let finish_drag = move |release_x: f32, release_y: f32| {
        let Some(active) = untracked(|| active_drag.get()) else {
            return;
        };
        let dx = release_x - active.start_x;
        let dy = release_y - active.start_y;
        let moved = active.moved || dx.hypot(dy) > DRAG_THRESHOLD_PX;
        if moved {
            let maps = untracked(|| annotate.page_maps_snapshot());
            if let Some((_, to_screen, page_w, page_h)) =
                maps.into_iter().find(|(p, ..)| *p == active.page)
            {
                let page_rect = page_screen_rect(active.page, to_screen, page_w, page_h);
                let btn_size = active.btn_size;
                let (clamped_x, clamped_y) = clamp_icon_top_left_to_page(
                    page_rect,
                    active.origin_x + dx,
                    active.origin_y + dy,
                    btn_size,
                );
                let center_x = clamped_x + btn_size * 0.5;
                let center_y = clamped_y + btn_size * 0.5;
                if let Some(mut pt) = invert_to_screen(to_screen, center_x, center_y) {
                    pt.x = pt.x.clamp(0.0, page_w.max(0.0));
                    pt.y = pt.y.clamp(0.0, page_h.max(0.0));
                    // Persist before clearing `active_drag` so the badge never flashes back to its
                    // old slot on release.
                    annotate.set_target_icon_pos(&active.target, Some(pt));
                }
            }
            last_click.set(None);
            active_drag.set(None);
            drag_delta.set((0.0, 0.0));
            return;
        }

        active_drag.set(None);
        drag_delta.set((0.0, 0.0));

        let now = Instant::now();
        let is_double = untracked(|| {
            last_click.with(|prev| {
                prev.as_ref().is_some_and(|(prev_target, at)| {
                    *prev_target == active.target && now.duration_since(*at) <= DOUBLE_CLICK_WINDOW
                })
            })
        });
        if is_double {
            last_click.set(None);
            annotate.open_callout_card_editing(&active.target);
        } else {
            last_click.set(Some((active.target.clone(), now)));
            annotate.open_callout_card(&active.target);
        }
    };

    // Read page annotations from MuPDF ONLY when visible pages enter/leave view or a non-ink edit
    // occurs, never during scrolling or pure ink drawing (eliminating UI-thread MuPDF mutex stalls).
    let cached_annotations = computed(move || {
        let pages = annotate.shown_pages_snapshot();
        let _rev = annotate.editing.non_ink_revision();
        pages
            .into_iter()
            .map(|page| (page, untracked(|| annotate.page(page))))
            .collect::<Vec<(usize, Vec<Annotation>)>>()
    });

    // Stable list of mounted icon nodes; changes only on page entry/exit or annotation edits,
    // never on scroll or zoom, so SVG images, context menus, and tooltips stay mounted in place.
    let icon_items = computed(move || {
        cached_annotations.with(|by_page| {
            let mut items = Vec::new();
            for (page, annots) in by_page {
                for annotation in annots {
                    let Some(kind) = CommentKind::for_annotation(annotation) else {
                        continue;
                    };
                    if annotation.icon_pos.is_none() && edit::bounds(annotation).is_none() {
                        continue;
                    }
                    let normalized = notes::normalize(&annotation.contents);
                    let preview = notes::first_line(&normalized, TOOLTIP_PREVIEW_CHARS);
                    items.push(MarginIconItem {
                        target: Target {
                            page: annotation.page,
                            id: annotation.id.clone(),
                        },
                        page: *page,
                        kind,
                        preview,
                        custom_positioned: annotation.icon_pos.is_some(),
                    });
                }
            }
            items
        })
    });

    // Pure f32 geometry memo updated synchronously on scroll/zoom in microseconds with zero DOM
    // churn and zero MuPDF locking.
    let live_layout = computed(move || {
        let maps = annotate.page_maps_snapshot();
        if maps.is_empty() {
            return (
                Vec::<(Target, MarginIconGeom)>::new(),
                Vec::<PageScreenRect>::new(),
            );
        }
        let icon_size = annotate.margin_icon_size();
        let max_zoom = annotate.comment_max_zoom_scale();
        let page_rects: Vec<PageScreenRect> = maps
            .iter()
            .map(|&(page, to_screen, w, h)| page_screen_rect(page, to_screen, w, h))
            .collect();
        let slots = cached_annotations
            .with(|by_page| compute_margin_icon_slots(&maps, by_page, icon_size, max_zoom));
        let geoms = slots
            .into_iter()
            .map(|slot| {
                (
                    slot.target,
                    MarginIconGeom {
                        x: slot.x,
                        y: slot.y,
                        icon_size: slot.icon_size,
                        btn_size: slot.btn_size,
                        is_left: slot.is_left,
                    },
                )
            })
            .collect();
        (geoms, page_rects)
    });

    let base_layer = dynamic(move || {
        let items = icon_items.get();
        let pack = annotate.comment_icon_pack();
        // Structural rebuilds (page change, edit, icon pack switch) replace responder nodes, so
        // clear any stale drag state here; plain scrolling never re-runs this closure.
        untracked(|| {
            active_drag.set(None);
            drag_delta.set((0.0, 0.0));
        });
        if items.is_empty() {
            return view().into_element();
        }

        let mut layer = view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::BoxNone);

        for item in items {
            let kind_name = t!(item.kind.label_key());
            let tooltip_label = if item.preview.is_empty() {
                kind_name
            } else {
                t!(
                    "annotate.callout.margin_tooltip_with_text",
                    kind = kind_name,
                    text = item.preview
                )
            };

            let target = item.target;
            let target_geom = target.clone();
            let geom_memo = computed(move || {
                live_layout.with(|(geoms, _)| {
                    geoms
                        .iter()
                        .find(|(t, _)| *t == target_geom)
                        .map(|(_, g)| *g)
                        .unwrap_or_default()
                })
            });
            let geom = move || geom_memo.get();
            let initial_is_left = untracked(|| geom().is_left);
            let placement = if initial_is_left {
                Placement::Right
            } else {
                Placement::Left
            };

            let target_drag = target.clone();
            let target_tx = target.clone();
            let target_ty = target.clone();
            let target_z = target.clone();
            let target_style = target.clone();
            let target_edit = target.clone();
            let target_reset = target.clone();
            let target_sidebar = target.clone();
            let target_delete = target;
            let slot_page = item.page;
            let slot_kind = item.kind;
            let custom_positioned = item.custom_positioned;

            let badge = margin_icon_badge_reactive(slot_kind, pack, geom)
                .role(AccessibilityRole::Button)
                .label(tooltip_label.clone())
                .cursor(Cursor::Grab)
                .hover(|s| s.border_2().border_color(move || theme().ring))
                .style_when(
                    move || {
                        active_drag.with(|d| {
                            d.as_ref()
                                .is_some_and(|a| a.moved && a.target == target_style)
                        })
                    },
                    |s| s.cursor(Cursor::Grabbing).shadow_md().opacity(0.92),
                )
                .claim_touches(TouchClaim::on_start())
                .keep_touches(true)
                .on_responder_grant(move |ev: &ResponderEvent| {
                    let cur = untracked(geom);
                    let page_rect = untracked(|| {
                        live_layout
                            .with(|(_, rects)| rects.iter().find(|r| r.page == slot_page).copied())
                    })
                    .unwrap_or(PageScreenRect {
                        page: slot_page,
                        left: cur.x,
                        right: cur.x + cur.btn_size,
                        top: cur.y,
                        bottom: cur.y + cur.btn_size,
                    });
                    drag_delta.set((0.0, 0.0));
                    active_drag.set(Some(ActiveDrag {
                        target: target_drag.clone(),
                        page: slot_page,
                        page_rect,
                        btn_size: cur.btn_size,
                        origin_x: cur.x,
                        origin_y: cur.y,
                        start_x: ev.page.x.0,
                        start_y: ev.page.y.0,
                        moved: false,
                    }));
                })
                .on_responder_move(move |ev: &ResponderEvent| {
                    let Some(active) = untracked(|| active_drag.get()) else {
                        return;
                    };
                    let raw_dx = ev.page.x.0 - active.start_x;
                    let raw_dy = ev.page.y.0 - active.start_y;
                    let (clamped_x, clamped_y) = clamp_icon_top_left_to_page(
                        active.page_rect,
                        active.origin_x + raw_dx,
                        active.origin_y + raw_dy,
                        active.btn_size,
                    );
                    let dx = clamped_x - active.origin_x;
                    let dy = clamped_y - active.origin_y;
                    if active.moved {
                        drag_delta.set((dx, dy));
                    } else if raw_dx.hypot(raw_dy) > DRAG_THRESHOLD_PX {
                        drag_delta.set((dx, dy));
                        active_drag.update(|slot| {
                            if let Some(a) = slot.as_mut() {
                                a.moved = true;
                            }
                        });
                    }
                })
                .on_responder_release(move |ev: &ResponderEvent| {
                    finish_drag(ev.page.x.0, ev.page.y.0);
                })
                .on_responder_terminate(move |_: &ResponderEvent| {
                    active_drag.set(None);
                    drag_delta.set((0.0, 0.0));
                });

            let mut menu = context_menu()
                .trigger(badge)
                .popup_class(crate::shell::app_menu::MENU_POPUP_CLASS)
                .popup_style(crate::shell::app_menu::menu_popup_style(224.0, 380.0))
                .child(margin_icon_menu_row(
                    "annotate.callout.edit_comment",
                    false,
                    move || annotate.open_callout_card_editing(&target_edit),
                ));
            if custom_positioned {
                menu = menu.child(margin_icon_menu_row(
                    "annotate.callout.reset_position",
                    false,
                    move || annotate.set_target_icon_pos(&target_reset, None),
                ));
            }
            menu = menu
                .child(margin_icon_menu_row(
                    "annotate.popup.action.open_sidebar",
                    false,
                    move || annotate.open_in_sidebar(&target_sidebar),
                ))
                .child(
                    menu_separator()
                        .h(px(1.0))
                        .my(px(4.0))
                        .bg(move || theme().border),
                )
                .child(margin_icon_menu_row(
                    "annotate.callout.delete",
                    true,
                    move || annotate.delete_target(&target_delete),
                ));

            layer = layer.child(
                view()
                    .absolute()
                    .left(move || Length::from(px(geom().x)))
                    .top(move || Length::from(px(geom().y)))
                    .translate_x(move || {
                        let dragging = active_drag
                            .with(|d| d.as_ref().is_some_and(|a| a.moved && a.target == target_tx));
                        px(if dragging { drag_delta.get().0 } else { 0.0 })
                    })
                    .translate_y(move || {
                        let dragging = active_drag
                            .with(|d| d.as_ref().is_some_and(|a| a.moved && a.target == target_ty));
                        px(if dragging { drag_delta.get().1 } else { 0.0 })
                    })
                    .z_index(move || {
                        let dragging = active_drag
                            .with(|d| d.as_ref().is_some_and(|a| a.moved && a.target == target_z));
                        if dragging { 50 } else { 0 }
                    })
                    .pointer_events(PointerEvents::Auto)
                    .tooltip(crate::toolbar_icons::placed_tooltip(
                        tooltip_label,
                        placement,
                    ))
                    .child(menu),
            );
        }
        layer.into_element()
    });

    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(base_layer)
}

#[cfg(test)]
mod tests {
    use ecclesia_core::annot::{Markup, Shape, Style};
    use ecclesia_mupdf::Quad;

    use super::*;

    fn quad(x0: f32, y0: f32, x1: f32, y1: f32) -> Quad {
        Quad {
            ul: PagePoint { x: x0, y: y0 },
            ur: PagePoint { x: x1, y: y0 },
            ll: PagePoint { x: x0, y: y1 },
            lr: PagePoint { x: x1, y: y1 },
        }
    }

    fn plain_text(runs: &[TextRun]) -> String {
        let mut s = String::new();
        for run in runs {
            s.push_str(&run.text);
        }
        s
    }

    #[test]
    fn all_nine_comment_kinds_round_trip_pdf_names_and_embed_svg_data_uris() {
        assert_eq!(CommentIconPack::default(), CommentIconPack::ClassicGloss);
        assert_eq!(
            CommentIconPack::ALL,
            [
                CommentIconPack::ClassicGloss,
                CommentIconPack::ClassicScroll,
                CommentIconPack::Classic,
            ]
        );
        assert_eq!(CommentIconPack::from_id(""), CommentIconPack::ClassicGloss);
        assert_eq!(
            CommentIconPack::from_id("unknown"),
            CommentIconPack::ClassicGloss
        );
        assert_eq!(
            CommentIconPack::ClassicGloss.label_key(),
            "settings.comment_icon_pack.classic_gloss"
        );
        assert_eq!(
            CommentIconPack::ClassicScroll.label_key(),
            "settings.comment_icon_pack.classic_scroll"
        );
        assert_eq!(
            CommentIconPack::Classic.label_key(),
            "settings.comment_icon_pack.classic"
        );

        assert_eq!(CommentKind::ALL.len(), 9);
        for pack in CommentIconPack::ALL {
            assert_eq!(CommentIconPack::from_id(pack.id()), pack);
            for kind in CommentKind::ALL {
                let uri = kind.icon_uri_for(pack);
                assert!(
                    uri.starts_with("data:image/svg+xml;base64,"),
                    "{pack:?} {kind:?} icon URI must be base64 SVG"
                );
                assert!(
                    uri.len() > "data:image/svg+xml;base64,".len(),
                    "{pack:?} {kind:?} icon URI must carry embedded SVG bytes"
                );
            }
        }
        for kind in CommentKind::ALL {
            assert_eq!(CommentKind::from_pdf_name(kind.pdf_name()), Some(kind));
            assert_eq!(
                kind.icon_uri(),
                kind.icon_uri_for(CommentIconPack::ClassicGloss),
                "default icon_uri must delegate to ClassicGloss pack"
            );
            let key = format!("\"{}\":", kind.label_key());
            assert!(
                crate::l10n::EN.contains(&key),
                "{key} missing from app/locales/en.json"
            );
        }
        // Pack-distinct icons differ across packs while shared glossy icons match.
        assert_ne!(
            CommentKind::Note.icon_uri_for(CommentIconPack::ClassicGloss),
            CommentKind::Note.icon_uri_for(CommentIconPack::ClassicScroll)
        );
        assert_ne!(
            CommentKind::Note.icon_uri_for(CommentIconPack::ClassicGloss),
            CommentKind::Note.icon_uri_for(CommentIconPack::Classic)
        );
        assert_ne!(
            CommentKind::Warning.icon_uri_for(CommentIconPack::ClassicGloss),
            CommentKind::Warning.icon_uri_for(CommentIconPack::ClassicScroll)
        );
        assert_ne!(
            CommentKind::Important.icon_uri_for(CommentIconPack::ClassicGloss),
            CommentKind::Important.icon_uri_for(CommentIconPack::ClassicScroll)
        );
        assert_ne!(
            CommentKind::Verified.icon_uri_for(CommentIconPack::ClassicGloss),
            CommentKind::Verified.icon_uri_for(CommentIconPack::ClassicScroll)
        );
        assert_eq!(
            CommentKind::Important.icon_uri_for(CommentIconPack::ClassicGloss),
            CommentKind::Warning.icon_uri_for(CommentIconPack::ClassicScroll)
        );

        assert_eq!(CommentKind::Info.highlight_hex(), 0xA5_F3FC);
        assert_eq!(CommentKind::Info.card_bg(), 0xEC_FEFF);
        assert_eq!(CommentKind::Info.card_border(), 0x67_E8F9);
        assert_eq!(CommentKind::Todo.highlight_hex(), 0xFD_BA74);
        assert_eq!(CommentKind::Todo.card_bg(), 0xFF_EDD5);
        assert_eq!(CommentKind::Todo.card_border(), 0xFD_BA74);
        assert_eq!(CommentKind::from_pdf_name("Unknown"), None);
    }

    #[test]
    fn inline_markdown_parses_bold_italic_bold_italic_and_preserves_unmatched_stars() {
        assert_eq!(
            parse_inline_markdown("Plain **bold** *italic* ***both***."),
            vec![
                TextRun {
                    text: "Plain ".to_owned(),
                    bold: false,
                    italic: false,
                },
                TextRun {
                    text: "bold".to_owned(),
                    bold: true,
                    italic: false,
                },
                TextRun {
                    text: " ".to_owned(),
                    bold: false,
                    italic: false,
                },
                TextRun {
                    text: "italic".to_owned(),
                    bold: false,
                    italic: true,
                },
                TextRun {
                    text: " ".to_owned(),
                    bold: false,
                    italic: false,
                },
                TextRun {
                    text: "both".to_owned(),
                    bold: true,
                    italic: true,
                },
                TextRun {
                    text: ".".to_owned(),
                    bold: false,
                    italic: false,
                },
            ]
        );

        // Unmatched stars and multiplication / bullet spacing are preserved literally.
        assert_eq!(
            parse_inline_markdown("Check *unclosed and **still open and 2 * 3 * 4"),
            vec![TextRun {
                text: "Check *unclosed and **still open and 2 * 3 * 4".to_owned(),
                bold: false,
                italic: false,
            }]
        );

        // Trailing whitespace accidentally included before closing ** still renders bold, while
        // properly trimmed *italic* renders italic without breaking `2 * 3 * 4` math asterisks.
        assert_eq!(
            parse_inline_markdown("**Review the write-up ** in this area and *adjust* it"),
            vec![
                TextRun {
                    text: "Review the write-up ".to_owned(),
                    bold: true,
                    italic: false,
                },
                TextRun {
                    text: " in this area and ".to_owned(),
                    bold: false,
                    italic: false,
                },
                TextRun {
                    text: "adjust".to_owned(),
                    bold: false,
                    italic: true,
                },
                TextRun {
                    text: " it".to_owned(),
                    bold: false,
                    italic: false,
                },
            ]
        );
    }

    #[test]
    fn dropcap_split_calibrates_lines_beside_icon_and_preserves_markdown_across_wrap() {
        let empty = parse_inline_markdown("   \n ");
        assert_eq!(
            split_runs_around_icon(
                &empty,
                36.0,
                300.0,
                13.0,
                CALLOUT_LINE_HEIGHT,
                ICON_TEXT_GAP_PX
            ),
            (Vec::new(), Vec::new())
        );

        // Short text stays entirely beside the icon.
        let short = parse_inline_markdown("Verify **this** citation.");
        let (beside_s, below_s) = split_runs_around_icon(
            &short,
            36.0,
            300.0,
            13.0,
            CALLOUT_LINE_HEIGHT,
            ICON_TEXT_GAP_PX,
        );
        assert_eq!(plain_text(&beside_s), "Verify this citation.");
        assert!(beside_s.iter().any(|r| r.bold && r.text == "this"));
        assert!(below_s.is_empty());

        // For 36px icon and 18px line height, floor(36/18) = 2 lines sit beside the icon, and line 3
        // flows immediately flush-left underneath while keeping bold styling across the split.
        let long = "This detailed scholarly note begins directly beside the callout icon and **continues with a long bold phrase that spans across line two onto line three cleanly** without wasting space.";
        let parsed = parse_inline_markdown(long);
        let (beside_36, below_36) = split_runs_around_icon(
            &parsed,
            36.0,
            300.0,
            13.0,
            CALLOUT_LINE_HEIGHT,
            ICON_TEXT_GAP_PX,
        );
        assert_eq!(plain_text(&beside_36).lines().count(), 2);
        assert!(!below_36.is_empty());
        assert!(
            below_36.iter().any(|r| r.bold),
            "bold formatting must survive the beside->below drop-cap split"
        );
        let rejoined = format!(
            "{} {}",
            plain_text(&beside_36).replace('\n', " "),
            plain_text(&below_36).replace('\n', " ")
        );
        assert_eq!(
            rejoined,
            long.replace("**", ""),
            "all words must remain intact in exact order"
        );

        // Smaller 28px icon still keeps at least 2 lines beside the icon, flowing line 3 underneath.
        let multi = "Line one.\nLine two underneath.\nLine three underneath.";
        let parsed_multi = parse_inline_markdown(multi);
        let (beside_p, below_p) = split_runs_around_icon(
            &parsed_multi,
            28.0,
            300.0,
            13.0,
            CALLOUT_LINE_HEIGHT,
            ICON_TEXT_GAP_PX,
        );
        assert_eq!(plain_text(&beside_p), "Line one.\nLine two underneath.");
        assert_eq!(plain_text(&below_p), "Line three underneath.");

        // Both drop-cap ON/OFF and formatted/raw modes construct cleanly with inline Markdown.
        let _dropcap_on = callout_text_body(
            CommentKind::Note,
            long,
            36.0,
            300.0,
            true,
            CommentIconPack::ClassicGloss,
            false,
        );
        let _dropcap_off = callout_text_body(
            CommentKind::Note,
            long,
            36.0,
            300.0,
            false,
            CommentIconPack::ClassicScroll,
            true,
        );
    }

    #[test]
    fn invert_to_screen_round_trips_rotations_scales_and_offsets() {
        let transforms = [
            // 0 deg, scaled 1.5x, offset
            ToScreen::through((120.0, 45.0), (121.5, 45.0), (120.0, 46.5)),
            // 90 deg clockwise, scaled 2x
            ToScreen::through((640.0, 30.0), (640.0, 32.0), (638.0, 30.0)),
            // 180 deg, scaled 0.75x
            ToScreen::through((500.0, 700.0), (499.25, 700.0), (500.0, 699.25)),
            // 270 deg clockwise, scaled 1.25x
            ToScreen::through((80.0, 900.0), (80.0, 898.75), (81.25, 900.0)),
        ];
        let sample = PagePoint {
            x: 142.5,
            y: 318.25,
        };
        for map in transforms {
            let (sx, sy) = map.apply(sample);
            let recovered = invert_to_screen(map, sx, sy).expect("invertible transform");
            assert!(
                (recovered.x - sample.x).abs() < 1e-3 && (recovered.y - sample.y).abs() < 1e-3,
                "expected {sample:?}, got {recovered:?} for {map:?}"
            );
        }
        // Singular matrix returns None.
        let singular = ToScreen {
            m: [0.0, 0.0, 0.0, 0.0, 10.0, 20.0],
        };
        assert_eq!(invert_to_screen(singular, 10.0, 20.0), None);
    }

    #[test]
    fn margin_icon_solver_scales_with_icon_size_and_respects_custom_icon_pos() {
        let to_screen = ToScreen::through((100.0, 20.0), (101.0, 20.0), (100.0, 21.0));
        let maps = vec![(0, to_screen, 600.0, 800.0)];

        let mut left_a = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(60.0, 100.0, 200.0, 114.0)]),
            Style::default(),
            "reader",
        );
        left_a.id = "a".to_owned();
        left_a.icon = CommentKind::Warning.pdf_name().to_owned();
        left_a.contents = "Check left 1".to_owned();

        let mut left_b = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(80.0, 104.0, 220.0, 118.0)]),
            Style::default(),
            "reader",
        );
        left_b.id = "b".to_owned();
        left_b.icon = CommentKind::Info.pdf_name().to_owned();
        left_b.contents = "Check left 2".to_owned();

        let mut right_c = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(380.0, 200.0, 540.0, 214.0)]),
            Style::default(),
            "reader",
        );
        right_c.id = "c".to_owned();
        right_c.contents = "Legacy right comment".to_owned();

        // Freely dragged comment placed right in the middle of the page.
        let mut custom_d = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(60.0, 100.0, 200.0, 114.0)]),
            Style::default(),
            "reader",
        );
        custom_d.id = "d".to_owned();
        custom_d.icon = CommentKind::Tip.pdf_name().to_owned();
        custom_d.contents = "Custom center icon".to_owned();
        custom_d.icon_pos = Some(PagePoint { x: 300.0, y: 250.0 });

        let slots = compute_margin_icon_slots(
            &maps,
            &[(0, vec![left_a, left_b, right_c, custom_d])],
            DEFAULT_MARGIN_ICON_SIZE,
            2.0,
        );
        assert_eq!(slots.len(), 4);

        let (_, btn_size, slot_gap) =
            scaled_margin_icon_metrics(DEFAULT_MARGIN_ICON_SIZE, 1.0, 2.0);
        let expected_min_spacing = btn_size + slot_gap;
        let expected_edge_gap = (MARGIN_EDGE_PAGE_PT * 1.0).max(MARGIN_EDGE_FLOOR_PX);

        let auto_left: Vec<&MarginIconSlot> = slots
            .iter()
            .filter(|s| !s.custom_positioned && s.is_left)
            .collect();
        let auto_right: Vec<&MarginIconSlot> = slots
            .iter()
            .filter(|s| !s.custom_positioned && !s.is_left)
            .collect();
        let custom = slots
            .iter()
            .find(|s| s.target.id == "d")
            .expect("custom slot present");

        assert_eq!(auto_left.len(), 2);
        assert_eq!(auto_right.len(), 1);
        // Auto-placed icons stay strictly INSIDE the page bounds (never in the outer gutter),
        // inset proportionally from the left and right page edges.
        assert!(
            auto_left[0].x - 100.0 >= expected_edge_gap - 1e-3,
            "left icon must sit inside the page at least 5mm in page space (x={})",
            auto_left[0].x
        );
        assert!(
            700.0 - (auto_right[0].x + btn_size) >= expected_edge_gap - 1e-3,
            "right icon must sit inside the page at least 5mm in page space (x={}, btn={btn_size})",
            auto_right[0].x
        );
        for slot in &slots {
            assert!(
                slot.x >= 100.0 - 1e-3 && slot.x + btn_size <= 700.0 + 1e-3,
                "slot {} escaped horizontal page bounds: x={}, btn={btn_size}",
                slot.target.id,
                slot.x
            );
            assert!(
                slot.y >= 20.0 - 1e-3 && slot.y + btn_size <= 820.0 + 1e-3,
                "slot {} escaped vertical page bounds: y={}, btn={btn_size}",
                slot.target.id,
                slot.y
            );
        }
        assert_eq!(auto_right[0].kind, CommentKind::Comment);

        // Out-of-bounds custom icon_pos and bottom-stacked icons are strictly clamped inside page.
        let mut outside_custom = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(60.0, 100.0, 200.0, 114.0)]),
            Style::default(),
            "reader",
        );
        outside_custom.id = "oob".to_owned();
        outside_custom.contents = "Clamped back into page".to_owned();
        outside_custom.icon_pos = Some(PagePoint {
            x: -120.0,
            y: 950.0,
        });
        let mut bottom_a = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(60.0, 780.0, 200.0, 795.0)]),
            Style::default(),
            "reader",
        );
        bottom_a.id = "ba".to_owned();
        bottom_a.contents = "Near bottom 1".to_owned();
        let mut bottom_b = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(60.0, 785.0, 200.0, 798.0)]),
            Style::default(),
            "reader",
        );
        bottom_b.id = "bb".to_owned();
        bottom_b.contents = "Near bottom 2".to_owned();
        let clamped_slots = compute_margin_icon_slots(
            &maps,
            &[(0, vec![outside_custom, bottom_a, bottom_b])],
            DEFAULT_MARGIN_ICON_SIZE,
            2.0,
        );
        for slot in &clamped_slots {
            assert!(
                slot.x >= 100.0 - 1e-3 && slot.x + btn_size <= 700.0 + 1e-3,
                "clamped slot {} escaped horizontal page bounds: x={}",
                slot.target.id,
                slot.x
            );
            assert!(
                slot.y >= 20.0 - 1e-3 && slot.y + btn_size <= 820.0 + 1e-3,
                "clamped slot {} escaped vertical page bounds: y={}",
                slot.target.id,
                slot.y
            );
        }

        // When zoomed in (no outer gutter), both left and right inner icons stay >= 5mm from page edges.
        let zoomed_screen = ToScreen::through((12.0, 20.0), (14.0, 20.0), (12.0, 22.0));
        let zoomed_maps = vec![(0, zoomed_screen, 600.0, 800.0)];
        let mut z_left = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(60.0, 100.0, 200.0, 114.0)]),
            Style::default(),
            "reader",
        );
        z_left.id = "zl".to_owned();
        z_left.contents = "Zoomed left".to_owned();
        let mut z_right = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(380.0, 200.0, 540.0, 214.0)]),
            Style::default(),
            "reader",
        );
        z_right.id = "zr".to_owned();
        z_right.contents = "Zoomed right".to_owned();
        let zoomed_slots = compute_margin_icon_slots(
            &zoomed_maps,
            &[(0, vec![z_left, z_right])],
            DEFAULT_MARGIN_ICON_SIZE,
            2.0,
        );
        let z_left_slot = zoomed_slots.iter().find(|s| s.target.id == "zl").unwrap();
        let z_right_slot = zoomed_slots.iter().find(|s| s.target.id == "zr").unwrap();
        let expected_zoomed_gap = MARGIN_EDGE_PAGE_PT * 2.0;
        assert!(
            z_left_slot.x - 12.0 >= expected_zoomed_gap - 1e-3,
            "left inner icon must be at least 5mm from left page edge"
        );
        assert!(
            1212.0 - (z_right_slot.x + z_right_slot.btn_size) >= expected_zoomed_gap - 1e-3,
            "right inner icon must be at least 5mm from right page edge"
        );
        assert!(
            auto_left[1].y - auto_left[0].y >= expected_min_spacing - 1e-3,
            "nearby icons on the same side stack using scaled spacing"
        );

        // Custom-positioned icon stays exactly where placed (not snapped to page edge).
        let (expected_sx, expected_sy) = to_screen.apply(PagePoint { x: 300.0, y: 250.0 });
        assert!(custom.custom_positioned);
        assert!((custom.x - (expected_sx - btn_size * 0.5)).abs() < 1e-3);
        assert!((custom.y - (expected_sy - btn_size * 0.5)).abs() < 1e-3);
    }

    #[test]
    fn margin_icons_scale_proportionally_with_document_zoom() {
        let mut ann = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(60.0, 120.0, 220.0, 134.0)]),
            Style::default(),
            "reader",
        );
        ann.id = "z1".to_owned();
        ann.contents = "Zoom test".to_owned();

        let slot_at_zoom = |zoom: f32| {
            let s = UI_PX_PER_PT_AT_100 * zoom;
            let to_screen = ToScreen::through((40.0, 20.0), (40.0 + s, 20.0), (40.0, 20.0 + s));
            compute_margin_icon_slots(
                &[(0, to_screen, 600.0, 800.0)],
                &[(0, vec![ann.clone()])],
                DEFAULT_MARGIN_ICON_SIZE,
                2.0,
            )
            .into_iter()
            .next()
            .expect("slot present")
        };

        let at_60 = slot_at_zoom(0.6);
        let at_100 = slot_at_zoom(1.0);
        let at_150 = slot_at_zoom(1.5);
        let at_300 = slot_at_zoom(3.0);

        assert!((DEFAULT_MARGIN_ICON_SIZE - 36.0).abs() < 1e-3);
        assert!((at_100.icon_size - DEFAULT_MARGIN_ICON_SIZE).abs() < 1e-3);
        assert!((at_60.icon_size - DEFAULT_MARGIN_ICON_SIZE * 0.6).abs() < 1e-3);
        assert!((at_150.icon_size - DEFAULT_MARGIN_ICON_SIZE * 1.5).abs() < 1e-3);
        assert!((at_300.icon_size - DEFAULT_MARGIN_ICON_SIZE * 2.0).abs() < 1e-3);
        assert!(at_60.btn_size < at_100.btn_size && at_100.btn_size < at_150.btn_size);
    }

    #[test]
    fn comment_popup_metrics_scale_with_zoom_and_respect_settings() {
        let m_100 = compute_comment_popup_metrics(
            DEFAULT_COMMENT_POPUP_FONT_PT,
            DEFAULT_COMMENT_POPUP_WIDTH,
            true,
            2.0,
            Some(UI_PX_PER_PT_AT_100),
            1280.0,
        );
        assert!((m_100.zoom - 1.0).abs() < 1e-3);
        assert!((m_100.font_px - 11.0 * UI_PX_PER_PT_AT_100).abs() < 1e-3);
        assert!((m_100.read_width - DEFAULT_COMMENT_POPUP_WIDTH).abs() < 1e-3);

        let m_50 = compute_comment_popup_metrics(
            DEFAULT_COMMENT_POPUP_FONT_PT,
            DEFAULT_COMMENT_POPUP_WIDTH,
            true,
            2.0,
            Some(UI_PX_PER_PT_AT_100 * 0.5),
            1280.0,
        );
        assert!((m_50.zoom - 0.5).abs() < 1e-3);
        assert!(m_50.read_width < m_100.read_width);
        assert!(m_50.font_px < m_100.font_px);
        assert!(m_50.font_px >= 8.5);

        let m_250 = compute_comment_popup_metrics(
            DEFAULT_COMMENT_POPUP_FONT_PT,
            DEFAULT_COMMENT_POPUP_WIDTH,
            true,
            2.0,
            Some(UI_PX_PER_PT_AT_100 * 2.5),
            1280.0,
        );
        assert!((m_250.zoom - 2.0).abs() < 1e-3, "capped at 2.0x max zoom");
        assert!((m_250.font_px - (11.0 * UI_PX_PER_PT_AT_100 * 2.0)).abs() < 1e-3);

        let m_fixed = compute_comment_popup_metrics(
            14.0,
            300.0,
            false,
            2.0,
            Some(UI_PX_PER_PT_AT_100 * 0.5),
            1280.0,
        );
        assert!((m_fixed.zoom - 1.0).abs() < 1e-3);
        assert!((m_fixed.font_px - 14.0 * UI_PX_PER_PT_AT_100).abs() < 1e-3);

        // At default 11 pt / 100% zoom, a two-line comment stays beside the icon (2 lines beside,
        // 0 lines below), and only line 3 crosses flush-left underneath the icon.
        let inner_w = m_100.read_width - m_100.pad_px * 2.0;
        let gap = (ICON_TEXT_GAP_PX * (m_100.font_px / 13.0)).clamp(5.0, 18.0);
        let two_line = parse_inline_markdown("clarity is needed here in this sentence");
        let (b2, u2) = split_runs_around_icon(
            &two_line,
            m_100.read_icon_px,
            inner_w,
            m_100.font_px,
            m_100.line_height,
            gap,
        );
        assert!(u2.is_empty(), "two-line comment must stay beside the icon");
        assert!(plain_text(&b2).lines().count() <= 2);

        let three_line = parse_inline_markdown(
            "clarity is needed here in this sentence because the third line should wrap cleanly underneath the callout icon",
        );
        let (b3, u3) = split_runs_around_icon(
            &three_line,
            m_100.read_icon_px,
            inner_w,
            m_100.font_px,
            m_100.line_height,
            gap,
        );
        assert_eq!(plain_text(&b3).lines().count(), 2);
        assert!(!u3.is_empty());

        // Across 50% shrink, 100%, 200%, and 250% zoom, a two-line comment keeps all words beside
        // the icon (below is empty), and a longer 4-line note keeps 2 lines beside and wraps the
        // rest flush-left underneath.
        let short_note_text = "proper punctuation should be added here.";
        let short_note = parse_inline_markdown(short_note_text);
        let long_note_text = "proper punctuation should be added here so the reader can follow the argument smoothly across every sentence, and all remaining commentary flows flush-left underneath the callout icon without leaving awkward gaps beside the icon at any zoom level.";
        let long_note = parse_inline_markdown(long_note_text);
        for zoom in [0.5_f32, 1.0, 2.0, 2.5] {
            let m = compute_comment_popup_metrics(
                DEFAULT_COMMENT_POPUP_FONT_PT,
                DEFAULT_COMMENT_POPUP_WIDTH,
                true,
                3.0,
                Some(UI_PX_PER_PT_AT_100 * zoom),
                1600.0,
            );
            assert!(
                m.read_icon_px / m.line_height >= 2.0,
                "read_icon_px should span at least 2 lines at {zoom}x zoom (icon={}, lh={})",
                m.read_icon_px,
                m.line_height
            );
            let z_inner_w = m.read_width - m.pad_px * 2.0;
            let z_gap = (ICON_TEXT_GAP_PX * (m.font_px / 13.0)).clamp(5.0, 18.0);

            let (beside_short, below_short) = split_runs_around_icon(
                &short_note,
                m.read_icon_px,
                z_inner_w,
                m.font_px,
                m.line_height,
                z_gap,
            );
            assert!(
                below_short.is_empty(),
                "short two-line note must stay beside the icon at {zoom}x zoom (below={:?})",
                plain_text(&below_short)
            );
            assert!(
                plain_text(&beside_short).lines().count() <= 2,
                "short note must occupy at most 2 lines beside the icon at {zoom}x zoom"
            );
            assert_eq!(
                plain_text(&beside_short).replace('\n', " "),
                short_note_text,
                "all words of short note must stay beside the icon at {zoom}x zoom"
            );

            let (beside_long, below_long) = split_runs_around_icon(
                &long_note,
                m.read_icon_px,
                z_inner_w,
                m.font_px,
                m.line_height,
                z_gap,
            );
            assert_eq!(
                plain_text(&beside_long).lines().count(),
                2,
                "long 4-line note must keep 2 lines beside the icon at {zoom}x zoom"
            );
            assert!(
                !below_long.is_empty(),
                "long 4-line note must wrap remaining lines below the icon at {zoom}x zoom"
            );
            let rejoined_long = format!(
                "{} {}",
                plain_text(&beside_long).replace('\n', " "),
                plain_text(&below_long).replace('\n', " ")
            );
            assert_eq!(
                rejoined_long, long_note_text,
                "long note words must remain intact in exact order at {zoom}x zoom"
            );
        }
    }

    #[test]
    fn margin_icon_slots_compute_scale_from_transform_on_rotated_page() {
        // 90° rotated 400x800 page at scale 2.0: screen width is 1600px (from page_h * 2),
        // screen height is 800px (from page_w * 2). `page_scale` must be 2.0, not 1600/400 = 4.0.
        let rotated = ToScreen::through((1612.0, 20.0), (1612.0, 22.0), (1610.0, 20.0));
        let maps = vec![(0, rotated, 400.0, 800.0)];
        let mut ann = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, vec![quad(80.0, 680.0, 160.0, 720.0)]),
            Style::default(),
            "reader",
        );
        ann.id = "rot".to_owned();
        ann.contents = "Rotated margin note".to_owned();
        let slots =
            compute_margin_icon_slots(&maps, &[(0, vec![ann])], DEFAULT_MARGIN_ICON_SIZE, 2.0);
        assert_eq!(slots.len(), 1);
        let expected_gap = MARGIN_EDGE_PAGE_PT * 2.0;
        assert!(
            (slots[0].x - (12.0 + expected_gap)).abs() < 1e-3,
            "rotated page edge gap should use scale 2.0 (expected {}, got {})",
            12.0 + expected_gap,
            slots[0].x
        );
    }

    #[test]
    fn margin_icon_slots_scroll_in_exact_lockstep_without_bounce_across_top_edge() {
        let make = |id: &str, y0: f32, y1: f32, custom: Option<PagePoint>| {
            let mut ann = Annotation::new(
                0,
                Shape::Markup(Markup::Highlight, vec![quad(60.0, y0, 200.0, y1)]),
                Style::default(),
                "reader",
            );
            ann.id = id.to_owned();
            ann.icon = CommentKind::Note.pdf_name().to_owned();
            ann.contents = format!("Note {id}");
            ann.icon_pos = custom;
            ann
        };
        // Three stacked icons near the top of the page (forcing collision push-down) plus a
        // custom-positioned icon.
        let annots = vec![
            make("top1", 40.0, 54.0, None),
            make("top2", 44.0, 58.0, None),
            make("top3", 48.0, 62.0, None),
            make(
                "custom",
                100.0,
                114.0,
                Some(PagePoint { x: 250.0, y: 60.0 }),
            ),
        ];

        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let base_y = 30.0_f32;
            let base_map = ToScreen::through(
                (80.0, base_y),
                (80.0 + scale, base_y),
                (80.0, base_y + scale),
            );
            let base_slots = compute_margin_icon_slots(
                &[(0, base_map, 600.0, 800.0)],
                &[(0, annots.clone())],
                DEFAULT_MARGIN_ICON_SIZE,
                2.0,
            );
            assert_eq!(base_slots.len(), 4);

            // Scroll downward in fine and large steps so top1 and top2 move well above y = 0.
            for delta in [-15.0_f32, -60.0, -140.0, -260.0, 80.0] {
                let scrolled_y = base_y + delta;
                let scrolled_map = ToScreen::through(
                    (80.0, scrolled_y),
                    (80.0 + scale, scrolled_y),
                    (80.0, scrolled_y + scale),
                );
                let scrolled_slots = compute_margin_icon_slots(
                    &[(0, scrolled_map, 600.0, 800.0)],
                    &[(0, annots.clone())],
                    DEFAULT_MARGIN_ICON_SIZE,
                    2.0,
                );
                assert_eq!(
                    scrolled_slots.len(),
                    base_slots.len(),
                    "scroll delta {delta} at scale {scale} must keep all page slots in solver"
                );
                for base in &base_slots {
                    let cur = scrolled_slots
                        .iter()
                        .find(|s| s.target == base.target)
                        .expect("slot present after scroll");
                    assert!(
                        (cur.x - base.x).abs() < 1e-3,
                        "icon {} drifted horizontally at scale {scale}, delta {delta}: {} vs {}",
                        base.target.id,
                        cur.x,
                        base.x
                    );
                    assert!(
                        ((cur.y - base.y) - delta).abs() < 1e-3,
                        "icon {} bounced vertically at scale {scale}, delta {delta}: expected {}, got {}",
                        base.target.id,
                        base.y + delta,
                        cur.y
                    );
                }
            }
        }
    }
}
