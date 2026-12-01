//! Colorful callout comment types, float-wrapped Callout Card layout, and left/right page margin
//! comment icons overlay.
//!
//! Supports 9 rich callout types (`Warning`, `Tip`, `Note`, `Comment`, `Info`, `Todo`, `Question`,
//! `Important`, `Verified`), rendered using full-color embedded SVGs (never tinted) with pastel
//! card surfaces and crisp dark `#1f2421` body text.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use base64::Engine as _;
use ecclesia_core::annot::Annotation;
use ecclesia_features::annotate::edit;
use ecclesia_features::annotate::margin::ToScreen;
use ecclesia_features::annotate::notes::{self, Target};
use ecclesia_mupdf::PagePoint;
use nsh_base::{button, theme};
use nsh_core::prelude::*;

use super::AnnotateState;

/// Crisp dark ink color used for body copy inside pastel Callout Cards (high contrast in both light
/// and dark application themes).
pub(crate) const CALLOUT_TEXT_INK: u32 = 0x1F_2421;

/// Secondary dark ink for metadata and subtle actions on pastel Callout Cards.
pub(crate) const CALLOUT_MUTED_INK: u32 = 0x4B_5563;

/// Line height of body copy inside Callout Cards in logical DIPs.
pub(crate) const CALLOUT_LINE_HEIGHT: f32 = 18.0;

/// Approximate average character advance for 13 px proportional UI text in logical DIPs.
const AVG_CHAR_WIDTH_PX: f32 = 7.2;

/// Horizontal gap between the top-left callout icon and the text sitting beside it.
const ICON_TEXT_GAP_PX: f32 = 10.0;

/// Interactive button dimension for margin comment icons on the page edge.
const MARGIN_BTN_SIZE: f32 = 26.0;

/// Full-color SVG icon size rendered inside each margin comment button.
const MARGIN_ICON_SIZE: f32 = 22.0;

/// Minimum vertical spacing between adjacent margin comment icons on the same `(page, side)`.
const MARGIN_MIN_SPACING: f32 = 28.0;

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

    /// Cached `data:image/svg+xml;base64,...` URI for this callout's full-color SVG asset.
    pub(crate) fn icon_uri(self) -> String {
        static CACHE: [OnceLock<String>; 9] = [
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
        let (slot, bytes): (usize, &[u8]) = match self {
            Self::Warning => (0, ICON_WARNING_SVG),
            Self::Tip => (1, ICON_TIP_SVG),
            Self::Note => (2, ICON_NOTE_SVG),
            Self::Comment => (3, ICON_COMMENT_SVG),
            Self::Info => (4, ICON_INFO_SVG),
            Self::Todo => (5, ICON_TODO_SVG),
            Self::Question => (6, ICON_QUESTION_SVG),
            Self::Important => (7, ICON_IMPORTANT_SVG),
            Self::Verified => (8, ICON_CHECK_SVG),
        };
        CACHE[slot]
            .get_or_init(|| {
                format!(
                    "data:image/svg+xml;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                )
            })
            .clone()
    }

    /// Renders this callout's full-color SVG at `size` logical DIPs WITHOUT any tint so all
    /// original gradients and highlights stay vibrant.
    pub(crate) fn icon_view(self, size: f32) -> impl IntoElement {
        image(self.icon_uri())
            .w(px(size))
            .h(px(size))
            .flex_shrink(0.0)
            .object_fit(ResizeMode::Contain)
            .accessibility_elements_hidden(true)
    }
}

/// Splits `text` into `(beside, below)` so the first lines sit beside a top-left icon of size
/// `icon_px` inside a card of inner width `card_inner_width`, and all remaining text wraps
/// cleanly underneath the icon at full width.
pub(crate) fn split_wrap_around_icon(
    text: &str,
    icon_px: f32,
    card_inner_width: f32,
) -> (String, String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }

    let beside_line_cap = ((icon_px + 2.0) / CALLOUT_LINE_HEIGHT)
        .ceil()
        .clamp(2.0, 3.0) as usize;
    let beside_width = (card_inner_width - icon_px - ICON_TEXT_GAP_PX).max(48.0);
    let max_chars = (beside_width / AVG_CHAR_WIDTH_PX).floor().max(8.0) as usize;

    let mut beside_lines: Vec<String> = Vec::with_capacity(beside_line_cap);
    let mut below_paragraphs: Vec<String> = Vec::new();
    let mut overflowed = false;

    for raw_para in trimmed.split('\n') {
        let para = raw_para.trim();
        if overflowed {
            below_paragraphs.push(para.to_owned());
            continue;
        }
        if para.is_empty() {
            if beside_lines.len() < beside_line_cap {
                beside_lines.push(String::new());
            } else {
                overflowed = true;
                below_paragraphs.push(String::new());
            }
            continue;
        }

        let mut current = String::new();
        let mut current_len = 0usize;
        let mut remainder: Vec<&str> = Vec::new();

        for word in para.split_whitespace() {
            if overflowed {
                remainder.push(word);
                continue;
            }
            let wlen = word.chars().count();
            if current_len == 0 {
                if beside_lines.len() < beside_line_cap {
                    current.push_str(word);
                    current_len = wlen;
                } else {
                    overflowed = true;
                    remainder.push(word);
                }
            } else if current_len + 1 + wlen <= max_chars {
                current.push(' ');
                current.push_str(word);
                current_len += 1 + wlen;
            } else {
                beside_lines.push(std::mem::take(&mut current));
                current_len = 0;
                if beside_lines.len() < beside_line_cap {
                    current.push_str(word);
                    current_len = wlen;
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
            below_paragraphs.push(remainder.join(" "));
        }
    }

    let beside = beside_lines.join("\n");
    let below = below_paragraphs.join("\n").trim_end().to_owned();
    (beside, below)
}

/// Renders the exact Callout Card text body: top-left colorful icon with text starting immediately
/// in front of the icon and wrapping cleanly underneath the icon at full width on line 2/3+.
pub(crate) fn callout_text_body(
    kind: CommentKind,
    body: &str,
    icon_px: f32,
    card_inner_width: f32,
) -> View {
    let (beside, below) = split_wrap_around_icon(body, icon_px, card_inner_width);
    let top_row = view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(ICON_TEXT_GAP_PX))
        .child(kind.icon_view(icon_px))
        .child(
            text(beside)
                .flex_1()
                .text_size(px(13.0))
                .line_height(px(CALLOUT_LINE_HEIGHT))
                .text_color(Hsla::from(rgb(CALLOUT_TEXT_INK))),
        );

    let mut container = view().w_full().gap(px(2.0)).child(top_row);
    if !below.is_empty() {
        container = container.child(
            text(below)
                .w_full()
                .text_size(px(13.0))
                .line_height(px(CALLOUT_LINE_HEIGHT))
                .text_color(Hsla::from(rgb(CALLOUT_TEXT_INK))),
        );
    }
    container
}

/// One positioned margin comment icon computed for the visible page overlay.
#[derive(Debug, Clone, PartialEq)]
struct MarginIconSlot {
    target: Target,
    kind: CommentKind,
    preview: String,
    is_left: bool,
    x: f32,
    y: f32,
}

/// Screen-space bounding rectangle of one visible page.
#[derive(Debug, Clone, Copy)]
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

/// Pure placement + per-`(page, side)` collision-avoidance solver for margin comment icons.
fn compute_margin_icon_slots(
    maps: &[(usize, ToScreen, f32, f32)],
    annotations_by_page: &[(usize, Vec<Annotation>)],
) -> Vec<MarginIconSlot> {
    let rects: Vec<PageScreenRect> = maps
        .iter()
        .map(|&(page, to_screen, w, h)| page_screen_rect(page, to_screen, w, h))
        .collect();

    let mut grouped: BTreeMap<(usize, bool), Vec<MarginIconSlot>> = BTreeMap::new();

    for &(page, to_screen, _, _) in maps {
        let Some(page_rect) = rects.iter().find(|r| r.page == page).copied() else {
            continue;
        };
        let Some((_, annots)) = annotations_by_page.iter().find(|(p, _)| *p == page) else {
            continue;
        };

        let has_left_neighbor = rects.iter().any(|other| {
            other.page != page
                && other.bottom > page_rect.top
                && other.top < page_rect.bottom
                && other.right <= page_rect.left + 44.0
                && other.right >= page_rect.left - 44.0
        });
        let has_right_neighbor = rects.iter().any(|other| {
            other.page != page
                && other.bottom > page_rect.top
                && other.top < page_rect.bottom
                && other.left >= page_rect.right - 44.0
                && other.left <= page_rect.right + 44.0
        });

        let left_x = if !has_left_neighbor && page_rect.left >= MARGIN_BTN_SIZE + 8.0 {
            (page_rect.left - MARGIN_BTN_SIZE - 4.0).max(4.0)
        } else {
            (page_rect.left + 6.0).max(4.0)
        };
        let right_x = if !has_right_neighbor && page_rect.left >= MARGIN_BTN_SIZE + 8.0 {
            page_rect.right + 4.0
        } else {
            (page_rect.right - MARGIN_BTN_SIZE - 4.0).max(4.0)
        };
        let page_mid_x = (page_rect.left + page_rect.right) * 0.5;

        for annotation in annots {
            let Some(kind) = CommentKind::for_annotation(annotation) else {
                continue;
            };
            let Some(bounds) = edit::bounds(annotation) else {
                continue;
            };
            let cx = (bounds.x0 + bounds.x1) * 0.5;
            let cy = (bounds.y0 + bounds.y1) * 0.5;
            let (sx, sy) = to_screen.apply(PagePoint { x: cx, y: cy });
            let is_left = sx <= page_mid_x;
            if sy < -MARGIN_BTN_SIZE {
                continue;
            }
            let x = if is_left { left_x } else { right_x };
            let y = (sy - MARGIN_BTN_SIZE * 0.5).max(4.0);
            let normalized = notes::normalize(&annotation.contents);
            let preview = notes::first_line(&normalized, TOOLTIP_PREVIEW_CHARS);

            grouped
                .entry((page, is_left))
                .or_default()
                .push(MarginIconSlot {
                    target: Target {
                        page: annotation.page,
                        id: annotation.id.clone(),
                    },
                    kind,
                    preview,
                    is_left,
                    x,
                    y,
                });
        }
    }

    let mut out = Vec::new();
    for mut slots in grouped.into_values() {
        slots.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.target.id.cmp(&b.target.id)));
        let mut next_min_y = f32::NEG_INFINITY;
        for slot in &mut slots {
            if slot.y < next_min_y {
                slot.y = next_min_y;
            }
            next_min_y = slot.y + MARGIN_MIN_SPACING;
        }
        out.extend(slots);
    }
    out
}

/// Absolute pass-through overlay mounted inside `canvas_host` displaying colorful comment callout
/// icons along the left or right margin of each visible page (whichever edge is closer to the
/// annotation). Clicking any icon selects the annotation and opens its styled Callout Card.
pub(crate) fn comment_margin_icons_overlay(annotate: AnnotateState) -> impl IntoElement {
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(dynamic(move || {
            let maps = annotate.page_maps_snapshot();
            let _rev = annotate.edit_revision();
            if maps.is_empty() {
                return view().into_element();
            }
            let annotations_by_page: Vec<(usize, Vec<Annotation>)> = maps
                .iter()
                .map(|&(page, ..)| (page, untracked(|| annotate.page(page))))
                .collect();
            let slots = compute_margin_icon_slots(&maps, &annotations_by_page);
            if slots.is_empty() {
                return view().into_element();
            }

            let mut layer = view()
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::BoxNone);
            for slot in slots {
                let kind_name = t!(slot.kind.label_key());
                let tooltip_label = if slot.preview.is_empty() {
                    kind_name
                } else {
                    t!(
                        "annotate.callout.margin_tooltip_with_text",
                        kind = kind_name,
                        text = slot.preview
                    )
                };
                let placement = if slot.is_left {
                    Placement::Right
                } else {
                    Placement::Left
                };
                let target = slot.target;
                let bg = slot.kind.card_bg();
                let border = slot.kind.card_border();
                let btn = button()
                    .accessibility_label(tooltip_label.clone())
                    .on_press(move || annotate.open_callout_card(&target))
                    .w(px(MARGIN_BTN_SIZE))
                    .h(px(MARGIN_BTN_SIZE))
                    .rounded(px(7.0))
                    .items_center()
                    .justify_center()
                    .bg(Hsla::from(rgb(bg)))
                    .border_1()
                    .border_color(Hsla::from(rgb(border)))
                    .shadow_sm()
                    .hover(|s| s.border_2().border_color(move || theme().ring))
                    .active(|s| s.opacity(0.82))
                    .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                    .child(slot.kind.icon_view(MARGIN_ICON_SIZE));

                layer = layer.child(
                    view()
                        .absolute()
                        .left(px(slot.x))
                        .top(px(slot.y))
                        .pointer_events(PointerEvents::Auto)
                        .tooltip(crate::toolbar_icons::placed_tooltip(
                            tooltip_label,
                            placement,
                        ))
                        .child(btn),
                );
            }
            layer.into_element()
        }))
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

    #[test]
    fn all_nine_comment_kinds_round_trip_pdf_names_and_embed_svg_data_uris() {
        assert_eq!(CommentKind::ALL.len(), 9);
        for kind in CommentKind::ALL {
            assert_eq!(CommentKind::from_pdf_name(kind.pdf_name()), Some(kind));
            assert!(
                kind.icon_uri().starts_with("data:image/svg+xml;base64,"),
                "{kind:?} icon URI must be base64 SVG"
            );
            let key = format!("\"{}\":", kind.label_key());
            assert!(
                crate::l10n::EN.contains(&key),
                "{key} missing from app/locales/en.json"
            );
        }
        assert_eq!(CommentKind::Info.highlight_hex(), 0xA5_F3FC);
        assert_eq!(CommentKind::Info.card_bg(), 0xEC_FEFF);
        assert_eq!(CommentKind::Info.card_border(), 0x67_E8F9);
        assert_eq!(CommentKind::Todo.highlight_hex(), 0xFD_BA74);
        assert_eq!(CommentKind::Todo.card_bg(), 0xFF_EDD5);
        assert_eq!(CommentKind::Todo.card_border(), 0xFD_BA74);
        assert_eq!(CommentKind::from_pdf_name("Unknown"), None);
    }

    #[test]
    fn split_wrap_handles_empty_short_medium_and_long_multiline_text() {
        assert_eq!(
            split_wrap_around_icon("   \n ", 36.0, 300.0),
            (String::new(), String::new())
        );

        // Short text stays entirely beside the icon.
        let (beside, below) = split_wrap_around_icon("Verify this citation.", 36.0, 300.0);
        assert_eq!(beside, "Verify this citation.");
        assert!(below.is_empty());

        // Medium text (2 lines beside a 28px icon, cap = ceil(30/18) = 2 lines) fits beside icon.
        let medium = "First sentence sits right next to the callout icon cleanly.";
        let (beside_m, below_m) = split_wrap_around_icon(medium, 28.0, 300.0);
        assert_eq!(beside_m.lines().count(), 2);
        assert!(below_m.is_empty());

        // Long text fills beside-icon lines (cap = 2 for 28px icon) and spills cleanly into full-width `below`.
        let long = "This detailed scholarly note begins directly in front of the colorful callout icon and then continues seamlessly underneath the icon across the entire width of the card without wasting horizontal space.";
        let (beside_l, below_l) = split_wrap_around_icon(long, 28.0, 300.0);
        assert_eq!(beside_l.lines().count(), 2);
        assert!(!below_l.is_empty());
        let rejoined = format!(
            "{} {}",
            beside_l.replace('\n', " "),
            below_l.replace('\n', " ")
        );
        assert_eq!(rejoined, long);

        // Larger 36px icon yields 3 lines beside the icon: ceil((36 + 2) / 18) = 3.
        let (beside_36, below_36) = split_wrap_around_icon(long, 36.0, 300.0);
        assert_eq!(beside_36.lines().count(), 3);
        assert!(!below_36.is_empty());
        let rejoined_36 = format!(
            "{} {}",
            beside_36.replace('\n', " "),
            below_36.replace('\n', " ")
        );
        assert_eq!(rejoined_36, long);

        // Explicit paragraph breaks are preserved across beside and below.
        let multi = "Line one.\nLine two.\nLine three underneath.\nLine four underneath.";
        let (beside_p, below_p) = split_wrap_around_icon(multi, 28.0, 300.0);
        assert_eq!(beside_p, "Line one.\nLine two.");
        assert_eq!(below_p, "Line three underneath.\nLine four underneath.");
    }

    #[test]
    fn margin_icon_solver_picks_closer_edge_and_avoids_vertical_collisions() {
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

        let slots = compute_margin_icon_slots(&maps, &[(0, vec![left_a, left_b, right_c])]);
        assert_eq!(slots.len(), 3);

        let left_slots: Vec<&MarginIconSlot> = slots.iter().filter(|s| s.is_left).collect();
        let right_slots: Vec<&MarginIconSlot> = slots.iter().filter(|s| !s.is_left).collect();
        assert_eq!(left_slots.len(), 2);
        assert_eq!(right_slots.len(), 1);
        assert!(left_slots[0].x < 100.0, "left icon hugs left page gutter");
        assert!(
            right_slots[0].x > 700.0,
            "right icon hugs right page gutter"
        );
        assert_eq!(right_slots[0].kind, CommentKind::Comment);
        assert!(
            left_slots[1].y - left_slots[0].y >= MARGIN_MIN_SPACING - 1e-3,
            "nearby icons on the same side stack without overlapping"
        );
    }
}
