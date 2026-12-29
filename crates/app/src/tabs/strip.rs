//! The tab strip (R.12, plan §10.1): the open files in the title bar, in NSH's tab list, so the arrow keys move
//! between them and screen readers hear one list. The shown tab takes the page's colour, as if the page came up into
//! it; a dot marks unsaved changes, a pin the pinned tabs (which keep no close button). A middle click closes a tab.
//! Then the open button and, at the right end, the button of the tab list.
//!
//! A tab group (R.13) shows as a chip in its colour before its tabs, which are underlined in that colour. The chip
//! names the group and, while it is collapsed, counts its hidden tabs; pressing it collapses or expands the group, a
//! right click opens its edit dialog.

use std::path::Path;
use std::sync::OnceLock;

use base64::Engine as _;
use ecclesia_store::workspaces::Workspace;
use nsh_base::{
    MenuItemElement, SubmenuElement, TooltipElement, button, context_menu, menu_item,
    menu_separator, submenu, tabs, theme, tooltip,
};
use nsh_core::EllipsizeMode;
use nsh_core::element::desktop::{WindowRef, current_window};
use nsh_core::prelude::*;

use super::group_dialog::color_name;
use super::model::Tab;
use super::{
    GroupColor, GroupId, TAB_BOTTOM_GAP_PX, TAB_STYLE, TAB_TOP_GAP_PX, TAB_UNSAVED_ICON,
    TabBorderMode, TabFileIcon, TabHoverPopupStyle, TabId, TabState, TabStyle, Tabs,
    UnsavedTabIcon, min_width_px, rendered_tab_height_px, resolved_tab_outline_colors,
    show_tab_file_icons, tab_file_icon_view, tab_font_size_px, tab_height_px,
    tab_hover_popup_style, tab_outline_color, title_bar_height_px,
};
use crate::commands::{self, CommandId};
use crate::editing::{Editing, SaveState};
use crate::panes::{PaneAction, Panes, Side};
use crate::workspaces::Workspaces;

/// Width of pinned compact tabs and O(1) strip bound.
const PINNED_TAB_WIDTH: f32 = 44.0;
/// Maximum number of tab buttons mounted concurrently in the strip so 300+ open tabs stay O(1).
const MAX_STRIP_TABS: usize = 20;
/// Horizontal gap between tabs in D1 Capsules pill mode (logical pixels).
const CAPSULES_TAB_GAP: f32 = 3.0;
/// Horizontal gap between tabs in blended modes (D2 Elevated, D3 Fluid, D5 IndigoTrack).
const BLENDED_TAB_GAP: f32 = 0.0;
/// Horizontal gap between tabs in Floating Light and Floating Dark modes (logical pixels).
const FLOATING_TAB_GAP: f32 = 2.0;
/// Horizontal gap between tabs in Outlined folder-tab mode (logical pixels) so adjacent borders stay crisp.
const OUTLINED_TAB_GAP: f32 = 1.0;
/// Minimum horizontal pointer travel before a left-button press becomes a tab reorder drag.
const DRAG_START_THRESHOLD_PX: f32 = 6.0;
/// Fraction of one tab slot stride the pointer must cross before stepping one slot (prevents ping-pong).
const DRAG_STEP_THRESHOLD_RATIO: f32 = 0.55;
/// Absolute minimum unpinned tab width on ultra-narrow strips so the close button stays visible.
const MIN_SAFE_TAB_WIDTH_PX: f32 = 72.0;
/// Fixed horizontal chrome inside `tab_strip` around `scroller` (Open button 28 px + strip gaps +
/// IndigoTrack track padding margin).
const STRIP_FIXED_CHROME_PX: f32 = 46.0;
/// Extra horizontal width reserved inside `tab_strip` when the `+N` overflow badge is shown.
const OVERFLOW_PILL_CHROME_PX: f32 = 44.0;
/// Extra horizontal width reserved inside `tab_strip` when the compact save-state pill is shown.
const SAVE_STATE_PILL_CHROME_PX: f32 = 86.0;
/// Minimum measured strip width before showing the quiet `"Saved"` indicator so narrow windows
/// prioritize tab readability; active states (`Saving`, `Unsaved`, `Error`) always stay visible.
const MIN_STRIP_WIDTH_FOR_CLEAN_STATUS_PX: f32 = 300.0;
/// Estimated horizontal chrome outside `tab_strip` in the main window title bar (app menu, Home
/// button, workspace switcher, and right-hand window controls), used only as a fallback before the
/// strip's first layout callback reports its exact measured width.
const ESTIMATED_OUTER_TITLEBAR_CHROME_PX: f32 = 520.0;
/// Fallback window width in logical pixels before platform bounds are available.
const FALLBACK_WINDOW_WIDTH_PX: f32 = 1280.0;

/// Live state of a tab being horizontally reordered by pointer drag.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TabDrag {
    tab: TabId,
    pinned: bool,
    /// Pointer X anchored to the tab's current slot (advances by ±slot stride on each reorder step).
    anchor_x: f32,
}

/// Returns the inter-tab horizontal gap in logical pixels for `style`.
#[must_use]
const fn tab_gap_for_style(style: TabStyle) -> f32 {
    match style {
        TabStyle::Capsules => CAPSULES_TAB_GAP,
        TabStyle::FloatingLight | TabStyle::FloatingDark => FLOATING_TAB_GAP,
        TabStyle::Outlined => OUTLINED_TAB_GAP,
        TabStyle::Elevated | TabStyle::Fluid | TabStyle::IndigoTrack => BLENDED_TAB_GAP,
    }
}

/// Live width of `window` in logical pixels (subscribes reactively via [`WindowRef::state`]),
/// falling back to [`FALLBACK_WINDOW_WIDTH_PX`] until the platform reports window bounds.
#[must_use]
fn current_window_width(window: &WindowRef) -> f32 {
    window
        .state()
        .map(|s| {
            if s.content_bounds.size.width.0 > 1.0 {
                s.content_bounds.size.width.0
            } else {
                s.bounds.size.width.0
            }
        })
        .filter(|w| w.is_finite() && *w > 1.0)
        .unwrap_or(FALLBACK_WINDOW_WIDTH_PX)
}

/// Computes the effective logical width of each unpinned tab, strictly honoring the user's
/// configured `tab_min_width_px` so opening many files triggers horizontal scrolling instead of
/// shrinking tabs below the configured minimum. Only clamps when the entire scroller viewport is
/// narrower than a single tab so the right-hand close button stays reachable.
#[must_use]
fn responsive_unpinned_tab_width(configured_px: f32, available_scroller_px: f32) -> f32 {
    if !configured_px.is_finite() || configured_px <= 0.0 {
        return super::DEFAULT_TAB_MIN_WIDTH_PX as f32;
    }
    if !available_scroller_px.is_finite() || available_scroller_px <= 0.0 {
        return configured_px;
    }
    available_scroller_px
        .max(MIN_SAFE_TAB_WIDTH_PX)
        .min(configured_px)
}

/// Returns the horizontal stride (tab width plus inter-tab gap) for one slot in the strip.
fn tab_slot_stride(pinned: bool, min_tab_px: f32, style: TabStyle) -> f32 {
    let width = if pinned { PINNED_TAB_WIDTH } else { min_tab_px };
    width + tab_gap_for_style(style)
}

/// Computes how many whole tab slots a horizontal drag delta (`delta_x`) should step, together
/// with the horizontal distance consumed by those steps.
///
/// Stepping activates once `|delta_x| >= slot_stride * 0.55` and consumes `steps * slot_stride`
/// from the drag anchor, providing hysteresis so a moved tab never ping-pongs back and forth.
fn compute_drag_steps(delta_x: f32, slot_stride: f32) -> (isize, f32) {
    if !delta_x.is_finite() || !slot_stride.is_finite() || slot_stride <= 0.0 {
        return (0, 0.0);
    }
    let threshold = slot_stride * DRAG_STEP_THRESHOLD_RATIO;
    let abs_dx = delta_x.abs();
    if abs_dx < threshold {
        return (0, 0.0);
    }
    let count = (((abs_dx - threshold) / slot_stride).floor().min(10_000.0) as isize) + 1;
    let steps = if delta_x.is_sign_positive() {
        count
    } else {
        -count
    };
    (steps, steps as f32 * slot_stride)
}

const HOME_ICON_SVG: &[u8] = include_bytes!("../../assets/icons/home.svg");
const UNSAVED_AMBER_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-unsaved-warning-amber.svg");
const UNSAVED_CRIMSON_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-unsaved-warning-crimson.svg");
const UNSAVED_PENCIL_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-unsaved-pencil.svg");
const UNSAVED_MODIFIED_PAGE_SVG: &[u8] =
    include_bytes!("../../assets/icons/classic/classic-unsaved-modified-page.svg");

pub(crate) fn home_icon_src() -> &'static str {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| {
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(HOME_ICON_SVG)
        )
    })
    .as_str()
}

/// Cached full-color base64 SVG data URI for the chosen unsaved-annotation tab badge.
pub(crate) fn unsaved_icon_src(icon: UnsavedTabIcon) -> &'static str {
    fn encode(slot: &'static OnceLock<String>, bytes: &[u8]) -> &'static str {
        slot.get_or_init(|| {
            format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        })
        .as_str()
    }
    static AMBER: OnceLock<String> = OnceLock::new();
    static CRIMSON: OnceLock<String> = OnceLock::new();
    static PENCIL: OnceLock<String> = OnceLock::new();
    static PAGE: OnceLock<String> = OnceLock::new();
    match icon {
        UnsavedTabIcon::AmberWarning => encode(&AMBER, UNSAVED_AMBER_SVG),
        UnsavedTabIcon::CrimsonWarning => encode(&CRIMSON, UNSAVED_CRIMSON_SVG),
        UnsavedTabIcon::GoldPencil => encode(&PENCIL, UNSAVED_PENCIL_SVG),
        UnsavedTabIcon::ModifiedPage => encode(&PAGE, UNSAVED_MODIFIED_PAGE_SVG),
    }
}

/// Shared strip handles passed to each tab item in the strip.
#[derive(Clone, Copy)]
struct TabStripCx {
    state: TabState,
    panes: Panes,
    home_open: Signal<bool>,
    editing: Editing,
    markdown: crate::markdown_view::MarkdownState,
    workspaces: Workspaces,
    drag: Signal<Option<TabDrag>>,
    strip_items: Memo<(Vec<Item>, usize)>,
    effective_tab_px: Memo<f32>,
}

/// The strip: horizontally scrollable O(1) window of tabs sized by the configured minimum width,
/// the open button, an overflow badge (`+N`), and blank drag space.
pub(crate) fn tab_strip(
    state: TabState,
    panes: Panes,
    home_open: Signal<bool>,
    editing: Editing,
    markdown: crate::markdown_view::MarkdownState,
    workspaces: Workspaces,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let tab_style = move || state.live.read(|s| TabStyle::parse(s.text(TAB_STYLE)));
    let strip = computed(move || state.tabs.with(|t| windowed_items(t, MAX_STRIP_TABS)));
    let overflow = move || strip.with(|(_, hidden)| *hidden);
    let drag = signal(None::<TabDrag>);
    let strip_width = signal(0.0_f32);
    let window = current_window();
    let effective_tab_px = computed(move || {
        let configured = state.live.read(min_width_px);
        let measured = strip_width.get();
        let strip_w = if measured > 1.0 {
            measured
        } else {
            (current_window_width(&window) - ESTIMATED_OUTER_TITLEBAR_CHROME_PX)
                .max(MIN_SAFE_TAB_WIDTH_PX + STRIP_FIXED_CHROME_PX)
        };
        let has_overflow = strip.with(|(_, hidden)| *hidden > 0);
        let has_save_badge =
            visible_save_state(editing.active_save_state(), home_open.get(), measured).is_some();
        let reserved = STRIP_FIXED_CHROME_PX
            + if has_overflow {
                OVERFLOW_PILL_CHROME_PX
            } else {
                0.0
            }
            + if has_save_badge {
                SAVE_STATE_PILL_CHROME_PX
            } else {
                0.0
            };
        let available_scroller_px = (strip_w - reserved).max(0.0);
        responsive_unpinned_tab_width(configured, available_scroller_px)
    });
    let cx = TabStripCx {
        state,
        panes,
        home_open,
        editing,
        markdown,
        workspaces,
        drag,
        strip_items: strip,
        effective_tab_px,
    };
    let title_bar_h = move || state.live.read(title_bar_height_px);
    let list = tabs()
        .orientation(nsh_core::geometry::Axis::Horizontal)
        .flex_row()
        .flex_shrink(0.0)
        .style_when(
            move || tab_style() == TabStyle::Capsules,
            |s| {
                s.h_full()
                    .pt(px(TAB_TOP_GAP_PX))
                    .pb(px(TAB_BOTTOM_GAP_PX))
                    .items_center()
                    .gap(px(CAPSULES_TAB_GAP))
            },
        )
        .style_when(
            move || tab_style() == TabStyle::Elevated,
            |s| {
                s.h_full()
                    .pt(px(TAB_TOP_GAP_PX))
                    .pb(px(TAB_BOTTOM_GAP_PX))
                    .items_center()
                    .gap(px(BLENDED_TAB_GAP))
            },
        )
        .style_when(
            move || tab_style() == TabStyle::Fluid,
            |s| {
                s.h_full()
                    .pt(px(TAB_TOP_GAP_PX))
                    .pb(px(TAB_BOTTOM_GAP_PX))
                    .items_center()
                    .gap(px(BLENDED_TAB_GAP))
            },
        )
        .style_when(
            move || tab_style() == TabStyle::Outlined,
            |s| {
                s.h_full()
                    .pt(px(TAB_TOP_GAP_PX))
                    .pb(px(TAB_BOTTOM_GAP_PX))
                    .items_center()
                    .gap(px(OUTLINED_TAB_GAP))
            },
        )
        .style_when(
            move || tab_style() == TabStyle::IndigoTrack,
            |s| {
                s.mt(px(TAB_TOP_GAP_PX))
                    .mb(px(TAB_BOTTOM_GAP_PX))
                    .h(move || px(rendered_tab_height_px(title_bar_h())))
                    .items_center()
                    .gap(px(BLENDED_TAB_GAP))
                    .px(px(3.0))
                    .py(px(2.0))
                    .rounded_full()
                    .bg(move || theme().secondary)
            },
        )
        .style_when(
            move || {
                matches!(
                    tab_style(),
                    TabStyle::FloatingLight | TabStyle::FloatingDark
                )
            },
            |s| {
                s.h_full()
                    .pt(px(TAB_TOP_GAP_PX))
                    .pb(px(TAB_BOTTOM_GAP_PX))
                    .items_center()
                    .gap(px(FLOATING_TAB_GAP))
            },
        )
        .child(each(
            move || strip.with(|(items, _)| items.clone()),
            |item: &Item| *item,
            move |item, _| match item.with_untracked(|item| *item) {
                Item::Group(id) => group_chip(state, id).into_element(),
                Item::Tab(id) => tab_view(cx, id, run).into_element(),
            },
        ));
    let scroller = scroll()
        .horizontal()
        .scrollbar(nsh_core::ScrollbarSetting::Hidden)
        .fading_edge_length(Reactive::Static(nsh_core::FadingEdge::both(px(16.0))))
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(list);
    view()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .flex_row()
        .items_center()
        .gap_1()
        .overflow_hidden()
        .on_layout(move |frame: &Bounds<Points>| {
            let w = frame.size.width.0;
            if w.is_finite()
                && w > 1.0
                && untracked(|| strip_width.try_get()).is_some_and(|prev| (prev - w).abs() > 1.0)
            {
                let _ = strip_width.try_set(w);
            }
        })
        .style_when(
            move || drag.with(Option::is_some),
            |s| s.cursor(Cursor::Grabbing),
        )
        .on_mouse_move(move |event: &MouseEvent| {
            if drag.get_untracked().is_some() && event.pressed_button != Some(MouseButton::Left) {
                drag.set(None);
            }
        })
        .on_mouse_up(move |_: &MouseEvent| {
            if drag.get_untracked().is_some() {
                drag.set(None);
            }
        })
        .on_mouse_leave(move |event: &MouseEvent| {
            if drag.get_untracked().is_some() && event.pressed_button != Some(MouseButton::Left) {
                drag.set(None);
            }
        })
        .child(scroller)
        .child(strip_button(
            CommandId::OpenFile,
            run,
            tab_style,
            text("+").text_size(px(18.0)).text_color(move || {
                tab_style()
                    .floating_palette()
                    .map_or_else(|| theme().sidebar_foreground, |p| p.inactive_fg)
            }),
        ))
        .child(when(
            move || overflow() > 0,
            move || overflow_pill(overflow, tab_style, run),
        ))
        .child(view().flex_1().min_w(px(0.0)).h_full())
        .child(save_state_badge(editing, home_open, tab_style, strip_width))
}

/// Determines which save-state badge (if any) should appear in the tab strip for the current
/// active document, hiding only the quiet `"Saved"` label on very narrow strips.
#[must_use]
fn visible_save_state(
    state: Option<SaveState>,
    home_open: bool,
    measured_strip_w: f32,
) -> Option<SaveState> {
    if home_open {
        return None;
    }
    let state = state?;
    if state == SaveState::Clean
        && measured_strip_w > 1.0
        && measured_strip_w < MIN_STRIP_WIDTH_FOR_CLEAN_STATUS_PX
    {
        return None;
    }
    Some(state)
}

/// Subtle, theme-tokenized save-state indicator mounted at the trailing edge of the tab strip
/// (Section 8 UX #1). Shows `"Saved"`, `"Saving..."`, `"Not saved"`, or `"Save failed"`; pressing
/// `"Not saved"` or `"Save failed"` triggers an immediate save.
fn save_state_badge(
    editing: Editing,
    home_open: Signal<bool>,
    tab_style: impl Fn() -> TabStyle + Copy + 'static,
    strip_width: Signal<f32>,
) -> impl IntoElement {
    dynamic(move || {
        let Some(state) = visible_save_state(
            editing.active_save_state(),
            home_open.get(),
            strip_width.get(),
        ) else {
            return view().into_element();
        };
        let label = move || match state {
            SaveState::Clean => t!("save.status.saved"),
            SaveState::Saving => t!("save.status.saving"),
            SaveState::Unsaved => t!("save.status.unsaved"),
            SaveState::Error => t!("save.status.failed"),
        };
        let dot_color = move || match state {
            SaveState::Clean => tab_style()
                .floating_palette()
                .map_or_else(|| theme().muted_foreground, |p| p.inactive_fg),
            SaveState::Saving | SaveState::Unsaved => theme().primary,
            SaveState::Error => theme().destructive,
        };
        let text_color = move || match state {
            SaveState::Clean => tab_style()
                .floating_palette()
                .map_or_else(|| theme().muted_foreground, |p| p.inactive_fg),
            SaveState::Saving | SaveState::Unsaved => tab_style()
                .floating_palette()
                .map_or_else(|| theme().foreground, |p| p.active_fg),
            SaveState::Error => theme().destructive,
        };
        let pill_bg = move || match state {
            SaveState::Clean => Hsla::transparent_black().into(),
            SaveState::Saving | SaveState::Unsaved | SaveState::Error => tab_style()
                .floating_palette()
                .map_or_else(|| theme().secondary, |p| p.hover_bg),
        };
        let pill_border = move || match state {
            SaveState::Error => theme().destructive,
            SaveState::Unsaved => tab_style()
                .floating_palette()
                .map_or_else(|| theme().border, |p| p.active_border),
            SaveState::Clean | SaveState::Saving => Hsla::transparent_black().into(),
        };
        let dot = view()
            .w(px(6.0))
            .h(px(6.0))
            .rounded_full()
            .flex_shrink(0.0)
            .bg(dot_color);
        let caption = text(label)
            .number_of_lines(1u32)
            .text_size(px(11.0))
            .font_weight(if matches!(state, SaveState::Error | SaveState::Unsaved) {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(text_color);

        match state {
            SaveState::Unsaved | SaveState::Error => view()
                .window_drag(false)
                .flex_shrink(0.0)
                .pr(px(4.0))
                .child(
                    button()
                        .test_id("save-state-indicator")
                        .accessibility_label(move || {
                            Some(SharedString::from(format!(
                                "{}: {}",
                                label(),
                                t!("save.status.retry_label")
                            )))
                        })
                        .on_press(move || editing.save_now())
                        .h(px(22.0))
                        .px_2()
                        .rounded_full()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .border_1()
                        .border_color(pill_border)
                        .bg(pill_bg)
                        .hover(|s| s.opacity(0.88))
                        .active(|s| s.opacity(0.72))
                        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                        .child(dot)
                        .child(caption),
                )
                .into_element(),
            SaveState::Clean | SaveState::Saving => view()
                .test_id("save-state-indicator")
                .label(move || SharedString::from(label()))
                .flex_shrink(0.0)
                .mr(px(4.0))
                .h(px(22.0))
                .px_2()
                .rounded_full()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .bg(pill_bg)
                .child(dot)
                .child(caption)
                .into_element(),
        }
    })
}

/// Compact icon-only Home button mounted on the left side of the title bar (between the app menu
/// and workspace switcher) so users can open or return to the Home page at any time.
pub(crate) fn home_button(state: TabState, home_open: Signal<bool>) -> impl IntoElement {
    let active = move || !state.has_tabs() || home_open.get();
    let tab_style = move || state.live.read(|s| TabStyle::parse(s.text(TAB_STYLE)));
    view().window_drag(false).flex_shrink(0.0).child(
        button()
            .accessibility_label(t!("home.tab"))
            .on_press(move || home_open.set(true))
            .w(px(24.0))
            .h(px(26.0))
            .rounded(px(6.0))
            .items_center()
            .justify_center()
            .border_1()
            .border_color(move || {
                if active() {
                    tab_style()
                        .floating_palette()
                        .map_or_else(|| theme().border, |p| p.active_border)
                } else {
                    Hsla::transparent_black().into()
                }
            })
            .bg(move || {
                if active() {
                    tab_style()
                        .floating_palette()
                        .map_or_else(|| theme().background, |p| p.active_bg)
                } else {
                    Hsla::transparent_black().into()
                }
            })
            .hover(|s| {
                s.bg(move || {
                    tab_style()
                        .floating_palette()
                        .map_or_else(|| theme().sidebar_accent, |p| p.hover_bg)
                })
            })
            .active(|s| s.opacity(0.8))
            .focus_visible(|s| s.border_1().border_color(move || theme().ring))
            .child(
                image(home_icon_src())
                    .w(px(18.5))
                    .h(px(18.5))
                    .object_fit(ResizeMode::Contain)
                    .tint_color(move || {
                        if let Some(p) = tab_style().floating_palette() {
                            if active() { p.active_fg } else { p.inactive_fg }
                        } else if active() {
                            theme().foreground
                        } else {
                            theme().sidebar_foreground
                        }
                    }),
            ),
    )
}

/// What the strip shows, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Item {
    /// A group's chip, before its tabs.
    Group(GroupId),
    /// A tab not hidden in a collapsed group.
    Tab(TabId),
}

/// Computes all uncollapsed strip items (used for ordering/testing).
#[cfg(test)]
fn items(tabs: &Tabs) -> Vec<Item> {
    windowed_items(tabs, usize::MAX).0
}

/// Computes at most `max_tabs` uncollapsed tabs (always keeping pinned tabs and a sliding window
/// centered on the active tab) plus their leading group chips, and returns `(items, omitted_tabs)`.
fn windowed_items(tabs: &Tabs, max_tabs: usize) -> (Vec<Item>, usize) {
    let all = tabs.all();
    let visible_indices: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, tab)| !tabs.hidden(tab.id))
        .map(|(i, _)| i)
        .collect();
    let total_visible = visible_indices.len();
    if total_visible <= max_tabs {
        let mut keep = vec![false; all.len()];
        for &idx in &visible_indices {
            keep[idx] = true;
        }
        return (build_items(tabs, all, &keep, true), 0);
    }
    let active_id = tabs.active().map(|tab| tab.id);
    let mut keep = vec![false; all.len()];
    let mut kept = 0usize;
    // Keep active tab first so it is guaranteed visible even under extreme pinning.
    if let Some(pos) = visible_indices
        .iter()
        .copied()
        .find(|&i| Some(all[i].id) == active_id)
    {
        keep[pos] = true;
        kept += 1;
    }
    for &i in &visible_indices {
        if kept >= max_tabs {
            break;
        }
        if !keep[i] && all[i].pinned {
            keep[i] = true;
            kept += 1;
        }
    }
    let center = visible_indices
        .iter()
        .position(|&i| Some(all[i].id) == active_id)
        .unwrap_or(0);
    for step in 0..visible_indices.len() {
        if kept >= max_tabs {
            break;
        }
        let offsets = [
            center.checked_add(step),
            (step > 0).then(|| center.checked_sub(step)).flatten(),
        ];
        for cand in offsets.into_iter().flatten() {
            if kept >= max_tabs {
                break;
            }
            if let Some(&idx) = visible_indices.get(cand)
                && !keep[idx]
            {
                keep[idx] = true;
                kept += 1;
            }
        }
    }
    let omitted = total_visible.saturating_sub(kept);
    (build_items(tabs, all, &keep, false), omitted)
}

fn build_items(tabs: &Tabs, all: &[Tab], keep: &[bool], include_all_collapsed: bool) -> Vec<Item> {
    let mut items = Vec::with_capacity(keep.iter().filter(|&&k| k).count() + 4);
    let mut last_emitted_group = None;
    let first_kept = keep.iter().position(|&k| k).unwrap_or(0);
    let last_kept = keep.iter().rposition(|&k| k).unwrap_or(0);
    for (idx, tab) in all.iter().enumerate() {
        let kept = keep.get(idx).copied().unwrap_or(false);
        if let Some(group_id) = tab.group {
            let collapsed = tabs.group(group_id).is_some_and(|group| group.collapsed);
            let near_window = include_all_collapsed || (idx >= first_kept && idx <= last_kept);
            if Some(group_id) != last_emitted_group && (kept || (collapsed && near_window)) {
                items.push(Item::Group(group_id));
                last_emitted_group = Some(group_id);
            }
        } else {
            last_emitted_group = None;
        }
        if kept {
            items.push(Item::Tab(tab.id));
        }
    }
    items
}

/// The fill of `color`'s chip, and the text on it.
fn swatch(color: GroupColor) -> (Hsla, Hsla) {
    let (fill, ink) = color.swatch();
    let parse = |hex| Hsla::parse_hex(hex).expect("a built-in colour");
    (parse(fill), parse(ink))
}

/// A group's chip: its name on its colour, a dot when it has none; while collapsed, the number of its tabs.
fn group_chip(state: TabState, id: GroupId) -> impl IntoElement {
    let group = computed(move || {
        state.tabs.with(|tabs| {
            tabs.group(id)
                .cloned()
                .map(|group| (group, tabs.members(id).count()))
        })
    });
    let color = move || group.with(|g| g.as_ref().map_or(GroupColor::Grey, |(g, _)| g.color));
    let name = move || group.with(|g| g.as_ref().map(|(g, _)| g.name.clone()).unwrap_or_default());
    let collapsed = move || group.with(|g| g.as_ref().is_some_and(|(g, _)| g.collapsed));
    let count = move || group.with(|g| g.as_ref().map_or(0, |(_, count)| *count));
    let fill = move || swatch(color()).0;
    let ink = move || swatch(color()).1;
    // A screen reader hears the name (or the colour, for a group without one), the tab count and the state: NSH's
    // `Button` sets no expanded state, so the label says it.
    let label = move || {
        let name = name();
        let name = if name.is_empty() {
            color_name(color())
        } else {
            name
        };
        let key = if collapsed() {
            "tab_group.chip_collapsed"
        } else {
            "tab_group.chip_expanded"
        };
        SharedString::from(t!(key, name = name, count = count()))
    };
    let named = move || !name().is_empty();
    let chip_h = move || (state.live.read(tab_height_px) - 6.0).clamp(22.0, 34.0);
    let chip = button()
        .accessibility_label(move || Some(label()))
        .on_press(move || state.toggle_group(id))
        .flex_shrink(0.0)
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .h(move || px(chip_h()))
        .min_w(move || px(chip_h()))
        .px(px(6.0))
        .rounded_full()
        .justify_center()
        .bg(fill)
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(when(
            move || !named() && !collapsed(),
            move || view().w(px(8.0)).h(px(8.0)).rounded_full().bg(ink),
        ))
        .child(when(named, move || {
            text(name)
                .max_w(px(140.0))
                .number_of_lines(1u32)
                .text_overflow(EllipsizeMode::Middle)
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
        }))
        .child(when(collapsed, move || {
            text(move || count().to_string())
                .tabular_nums()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
        }));
    // A right click opens the edit dialog; the chip itself takes only presses.
    view()
        .window_drag(false)
        .on_mouse_up(move |event: &MouseEvent| {
            if event.button == Some(MouseButton::Right) {
                state.edit(id);
            }
        })
        .h_full()
        .items_center()
        .justify_center()
        .px(px(2.0))
        .child(chip)
}

/// Removes the Windows verbatim `\\?\` or `\\?\UNC\` prefix from a path string for compact
/// human-readable display inside tab hover popups.
#[must_use]
fn clean_display_path(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        raw.to_owned()
    }
}

/// Returns the cleaned parent directory path of `path` for the Editorial Pill tab hover popup,
/// or `None` when `path` has no non-empty parent directory.
#[must_use]
fn tab_hover_parent_path(path: &Path) -> Option<String> {
    let parent = path.parent()?;
    let raw = parent.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned = clean_display_path(trimmed);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Returns the immediate parent folder name of `path` for the Precision Ribbon tab hover popup,
/// falling back to the cleaned parent root (for example `C:\`) when a file sits directly at root.
#[must_use]
fn tab_hover_short_folder(path: &Path) -> Option<String> {
    let parent = path.parent()?;
    if let Some(leaf) = parent.file_name().and_then(|n| n.to_str()) {
        let trimmed = leaf.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    tab_hover_parent_path(path)
}

/// Returns the adaptive filetype-tinted status orb color (light-surface ink, dark-surface glow)
/// displayed inside [`TabHoverPopupStyle::LuminousCapsule`].
#[must_use]
fn tab_filetype_glow_color(kind: TabFileIcon) -> AdaptiveColor {
    let pair = |light_hex: u32, dark_hex: u32| AdaptiveColor {
        light: Hsla::from(rgb(light_hex)),
        dark: Hsla::from(rgb(dark_hex)),
    };
    match kind {
        TabFileIcon::Pdf => pair(0xDC_2626, 0xF8_7171),
        TabFileIcon::Epub | TabFileIcon::Mobi | TabFileIcon::Fb2 => pair(0x05_9669, 0x34_D399),
        TabFileIcon::Djvu | TabFileIcon::Xps | TabFileIcon::Notebook => pair(0x7C_3AED, 0xA7_8BFA),
        TabFileIcon::Comic | TabFileIcon::Chm => pair(0xD9_7706, 0xFB_BF24),
        TabFileIcon::Html | TabFileIcon::Svg => pair(0xEA_580C, 0xFB_923C),
        TabFileIcon::Image => pair(0x0D_9488, 0x2D_D4BF),
        TabFileIcon::Markdown | TabFileIcon::PlainText | TabFileIcon::Generic => {
            pair(0x02_84C7, 0x7D_D3FC)
        }
    }
}

/// Builds the full-filename hover popup attached to a tab in the strip, supporting
/// [`TabHoverPopupStyle::LuminousCapsule`] (default), [`TabHoverPopupStyle::PrecisionRibbon`]
/// (curved capsule edges), and [`TabHoverPopupStyle::EditorialPill`], all adapting natively to
/// Light and Dark mode with compact insets.
fn tab_hover_tooltip(
    tab: Memo<Option<Tab>>,
    hover_style: impl Fn() -> TabHoverPopupStyle + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
) -> TooltipElement {
    let mono_font = move || {
        theme()
            .font_mono
            .clone()
            .unwrap_or_else(|| SharedString::from("Consolas"))
    };
    tooltip()
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(3.0))
        .margin(px(8.0))
        .delay(280.0)
        .disabled(move || disabled() || hover_style() == TabHoverPopupStyle::Off)
        .child(dynamic(move || {
            let style = hover_style();
            if style == TabHoverPopupStyle::Off {
                return view().into_element();
            }
            let Some((full_name, kind, parent_path, short_folder, dirty)) = tab.with(|entry| {
                let entry = entry.as_ref()?;
                let full_name = entry.title();
                let kind = TabFileIcon::from_path(&entry.path);
                let parent_path = tab_hover_parent_path(&entry.path);
                let short_folder = tab_hover_short_folder(&entry.path);
                Some((full_name, kind, parent_path, short_folder, entry.dirty))
            }) else {
                return view().into_element();
            };

            match style {
                TabHoverPopupStyle::LuminousCapsule => {
                    let orb = tab_filetype_glow_color(kind);
                    let orb_halo = AdaptiveColor {
                        light: orb.light.alpha(0.22),
                        dark: orb.dark.alpha(0.28),
                    };
                    view()
                        .test_id("tab-hover-popup-capsule")
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .max_w(px(440.0))
                        .py(px(4.0))
                        .pl(px(8.0))
                        .pr(px(11.0))
                        .rounded_full()
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().popover)
                        .shadow_md()
                        .child(
                            view()
                                .w(px(12.0))
                                .h(px(12.0))
                                .rounded_full()
                                .flex_shrink(0.0)
                                .items_center()
                                .justify_center()
                                .bg(orb_halo)
                                .child(view().w(px(5.5)).h(px(5.5)).rounded_full().bg(orb)),
                        )
                        .child(
                            text(full_name)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .number_of_lines(1u32)
                                .text_overflow(EllipsizeMode::Middle)
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().popover_foreground),
                        )
                        .when(dirty, |row| {
                            row.child(
                                view()
                                    .w(px(5.5))
                                    .h(px(5.5))
                                    .rounded_full()
                                    .flex_shrink(0.0)
                                    .bg(Hsla::from(rgb(0xF5_9E0B))),
                            )
                        })
                        .into_element()
                }
                TabHoverPopupStyle::PrecisionRibbon => view()
                    .test_id("tab-hover-popup-ribbon")
                    .flex_row()
                    .items_center()
                    .gap(px(5.5))
                    .max_w(px(480.0))
                    .py(px(3.5))
                    .pl(px(8.0))
                    .pr(px(10.0))
                    .rounded_full()
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().popover)
                    .shadow_md()
                    .child(
                        view()
                            .flex_shrink(0.0)
                            .items_center()
                            .justify_center()
                            .child(tab_file_icon_view(kind, || 13.0)),
                    )
                    .child(
                        text(full_name)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .number_of_lines(1u32)
                            .text_overflow(EllipsizeMode::Middle)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().popover_foreground),
                    )
                    .when_some(short_folder, |row, folder| {
                        row.child(
                            view()
                                .w(px(1.0))
                                .h(px(10.0))
                                .flex_shrink(0.0)
                                .bg(move || theme().muted_foreground.opacity(0.32)),
                        )
                        .child(
                            text(folder)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .number_of_lines(1u32)
                                .text_overflow(EllipsizeMode::Tail)
                                .text_size(px(10.5))
                                .font_family(mono_font)
                                .text_color(move || theme().muted_foreground),
                        )
                    })
                    .when(dirty, |row| {
                        row.child(
                            view()
                                .w(px(5.5))
                                .h(px(5.5))
                                .rounded_full()
                                .flex_shrink(0.0)
                                .bg(Hsla::from(rgb(0xF5_9E0B))),
                        )
                    })
                    .into_element(),
                TabHoverPopupStyle::EditorialPill => {
                    let row1 = view()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_shrink(0.0)
                                .items_center()
                                .justify_center()
                                .child(tab_file_icon_view(kind, || 13.5)),
                        )
                        .child(
                            text(full_name)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .number_of_lines(1u32)
                                .text_overflow(EllipsizeMode::Middle)
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().popover_foreground),
                        )
                        .when(dirty, |row| {
                            row.child(
                                view()
                                    .w(px(5.5))
                                    .h(px(5.5))
                                    .rounded_full()
                                    .flex_shrink(0.0)
                                    .bg(Hsla::from(rgb(0xF5_9E0B))),
                            )
                        });

                    view()
                        .test_id("tab-hover-popup-editorial")
                        .flex_col()
                        .gap(px(1.5))
                        .max_w(px(420.0))
                        .px(px(7.0))
                        .py(px(4.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().popover)
                        .shadow_md()
                        .child(row1)
                        .when_some(parent_path, |col, path| {
                            col.child(
                                text(path)
                                    .pl(px(18.5))
                                    .min_w(px(0.0))
                                    .number_of_lines(1u32)
                                    .text_overflow(EllipsizeMode::Middle)
                                    .text_size(px(10.5))
                                    .font_family(mono_font)
                                    .text_color(move || theme().muted_foreground),
                            )
                        })
                        .into_element()
                }
                TabHoverPopupStyle::Off => view().into_element(),
            }
        }))
}

/// One tab: pill or browser-tab style sized by `tab_min_width_px` and `tab_height_px`, with
/// drag-to-reorder and a full right-click context menu.
fn tab_view(
    cx: TabStripCx,
    id: TabId,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let TabStripCx {
        state,
        panes,
        home_open,
        editing,
        markdown,
        workspaces,
        drag,
        strip_items,
        effective_tab_px,
    } = cx;
    let tab = computed(move || state.tabs.with(|tabs| tabs.get(id).cloned()));
    let tab_style = move || state.live.read(|s| TabStyle::parse(s.text(TAB_STYLE)));
    let border_mode = move || state.live.read(TabBorderMode::from_settings);
    let custom_outline = move || state.live.read(tab_outline_color);
    let show_file_icons = move || state.live.read(show_tab_file_icons);
    let hover_popup_style = move || state.live.read(tab_hover_popup_style);
    let unsaved_icon = move || {
        state
            .live
            .read(|s| UnsavedTabIcon::parse(s.text(TAB_UNSAVED_ICON)))
    };
    let tab_width_px = move || effective_tab_px.get();
    let title_bar_h = move || state.live.read(title_bar_height_px);
    let tab_font_px = move || state.live.read(tab_font_size_px);
    let close_pressed = signal(false);
    let is_dragging = move || drag.with(|active| active.is_some_and(|d| d.tab == id));
    cleanup(move || {
        if untracked(|| drag.try_get())
            .flatten()
            .is_some_and(|active| active.tab == id)
        {
            let _ = drag.try_set(None);
        }
    });
    let shown = move || {
        !home_open.get() && state.tabs.with(|tabs| tabs.active().map(|tab| tab.id)) == Some(id)
    };
    // Memoize only the geometry-affecting keys for the active tab so unrelated mutations (dirty
    // state, multi-select, color/group edits, unrelated settings) never yank horizontal scroll.
    let reveal_key = computed(move || {
        if !shown() {
            return None;
        }
        let (pos, pinned_before) = state.tabs.with(|tabs| {
            let all = tabs.all();
            let pos = all.iter().position(|t| t.id == id);
            let pinned_before = pos.map_or(0, |p| all[..p].iter().filter(|t| t.pinned).count());
            (pos, pinned_before)
        });
        Some((pos, pinned_before, tab_width_px().to_bits(), tab_style()))
    });
    let tab_ref = element_ref();
    effect(move || {
        if reveal_key.get().is_some() && drag.get_untracked().is_none() {
            // Defer until after render/layout commit so newly mounted or reordered tabs have final
            // horizontal bounds before scrolling them into view.
            nsh_core::element::after_render(move || {
                tab_ref.reveal(
                    nsh_core::RevealOptions::default()
                        .vertical(nsh_core::ScrollAlignment::Nearest)
                        .animated(false),
                );
            });
        }
    });
    let show_trailing_divider = move || {
        let mode = border_mode();
        if mode == TabBorderMode::ShowAll || shown() {
            return false;
        }
        let style = tab_style();
        let wants_divider = matches!(
            style,
            TabStyle::Elevated | TabStyle::Fluid | TabStyle::IndigoTrack
        ) || (style == TabStyle::Outlined && mode == TabBorderMode::HideAll);
        if !wants_divider {
            return false;
        }
        let active_id = if home_open.get() {
            None
        } else {
            state.tabs.with(|tabs| tabs.active().map(|tab| tab.id))
        };
        strip_items.with(|(items, _)| {
            let Some(pos) = items.iter().position(|it| *it == Item::Tab(id)) else {
                return false;
            };
            match items.get(pos + 1) {
                Some(Item::Tab(next_id)) => Some(*next_id) != active_id,
                Some(Item::Group(_)) => true,
                None => false,
            }
        })
    };
    let multi_selected = move || state.is_selected(id);
    let pinned = move || tab.with(|tab| tab.as_ref().is_some_and(|tab| tab.pinned));
    let missing = move || tab.with(|tab| tab.as_ref().is_some_and(|tab| tab.missing));
    let dirty = move || tab.with(|tab| tab.as_ref().is_some_and(|tab| tab.dirty));
    let title = move || tab.with(|tab| tab.as_ref().map(Tab::title).unwrap_or_default());
    let has_group = move || tab.with(|tab| tab.as_ref().is_some_and(|tab| tab.group.is_some()));
    let tab_color = move || tab.with(|tab| tab.as_ref().and_then(|tab| tab.color));
    let has_custom_color = move || tab_color().is_some();
    let custom_fill = move || tab_color().map(|color| swatch(color).0);
    let underline = move || {
        state.tabs.with(|tabs| {
            tabs.get(id)
                .and_then(|tab| tab.group)
                .and_then(|group| tabs.group(group))
                .map_or(Hsla::transparent_black(), |group| swatch(group.color).0)
        })
    };
    let adaptive_alpha = |c: AdaptiveColor, a: f32| AdaptiveColor {
        light: c.light.alpha(a),
        dark: c.dark.alpha(a),
    };
    let indigo_active_bg = AdaptiveColor {
        light: Hsla::from(rgb(0xEC_F2FF)),
        dark: Hsla::from(rgb(0x2E_3D6C)),
    };
    let indigo_active_border = AdaptiveColor {
        light: Hsla::from(rgb(0x8C_A6E8)),
        dark: Hsla::from(rgb(0x62_7CCE)),
    };
    let indigo_active_fg = AdaptiveColor {
        light: Hsla::from(rgb(0x18_265C)),
        dark: Hsla::from(rgb(0xE8_F0FF)),
    };
    let edge_border_color = move || {
        let (active_edge, inactive_edge) = resolved_tab_outline_colors(custom_outline());
        if shown() { active_edge } else { inactive_edge }
    };
    let modifier_press = signal(false);
    let tab_view = nsh_base::tab()
        .selected(shown)
        .on_press(move || {
            if modifier_press.get_untracked() {
                modifier_press.set(false);
                return;
            }
            home_open.set(false);
            state.show(id);
        })
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(move || {
            let h = rendered_tab_height_px(title_bar_h());
            px(match tab_style() {
                TabStyle::IndigoTrack => (h - 4.0).max(20.0),
                TabStyle::Capsules
                | TabStyle::Elevated
                | TabStyle::Fluid
                | TabStyle::Outlined
                | TabStyle::FloatingLight
                | TabStyle::FloatingDark => h,
            })
        })
        // D1: Full-Capsule Rounded Pills (default)
        .style_when(
            move || tab_style() == TabStyle::Capsules,
            |s| {
                s.pl(px(12.0))
                    .pr(px(7.0))
                    .rounded_full()
                    .border_1()
                    .border_color(move || {
                        if let Some(fill) = custom_fill() {
                            fill.into()
                        } else {
                            match border_mode() {
                                TabBorderMode::ShowAll => edge_border_color(),
                                TabBorderMode::HideAll => Hsla::transparent_black().into(),
                                TabBorderMode::StyleDefault => {
                                    if let Some(outline) = custom_outline() {
                                        if shown() {
                                            outline.into()
                                        } else {
                                            outline.alpha(0.55).into()
                                        }
                                    } else if shown() {
                                        theme().border
                                    } else {
                                        adaptive_alpha(theme().border, 0.35)
                                    }
                                }
                            }
                        }
                    })
                    .bg(move || {
                        if shown() {
                            theme().background
                        } else {
                            theme().secondary
                        }
                    })
            },
        )
        .style_when(
            move || tab_style() == TabStyle::Capsules && shown(),
            |s| s.shadow_sm(),
        )
        // D2: Elevated Floating Cards
        .style_when(
            move || tab_style() == TabStyle::Elevated,
            |s| {
                s.pl(px(11.0))
                    .pr(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || {
                        if let Some(fill) = custom_fill() {
                            fill.into()
                        } else {
                            match border_mode() {
                                TabBorderMode::ShowAll => edge_border_color(),
                                TabBorderMode::HideAll => Hsla::transparent_black().into(),
                                TabBorderMode::StyleDefault => {
                                    if shown() {
                                        custom_outline()
                                            .map_or_else(|| theme().border, AdaptiveColor::from)
                                    } else {
                                        Hsla::transparent_black().into()
                                    }
                                }
                            }
                        }
                    })
                    .bg(move || {
                        if shown() {
                            theme().background
                        } else {
                            Hsla::transparent_black().into()
                        }
                    })
            },
        )
        .style_when(
            move || tab_style() == TabStyle::Elevated && shown(),
            |s| s.shadow_sm(),
        )
        // D3: Fluid Fillets
        .style_when(
            move || tab_style() == TabStyle::Fluid,
            |s| {
                s.pl(px(12.0))
                    .pr(px(6.0))
                    .rounded_t(px(10.0))
                    .border_b(px(2.0))
                    .border_b_color(move || {
                        if has_group() {
                            underline()
                        } else {
                            Hsla::transparent_black()
                        }
                    })
                    .bg(move || {
                        if shown() {
                            theme().background
                        } else {
                            Hsla::transparent_black().into()
                        }
                    })
            },
        )
        .style_when(
            move || tab_style() == TabStyle::Fluid && border_mode() == TabBorderMode::ShowAll,
            |s| {
                s.border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_t_color(edge_border_color)
                    .border_l_color(edge_border_color)
                    .border_r_color(edge_border_color)
            },
        )
        // Outlined: Classic full-edge top-rounded folder tabs with compact top spacing
        .style_when(
            move || tab_style() == TabStyle::Outlined,
            |s| {
                s.pl(px(11.0))
                    .pr(px(6.0))
                    .rounded_t(px(8.0))
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_t_color(move || {
                        if border_mode() == TabBorderMode::HideAll {
                            Hsla::transparent_black().into()
                        } else {
                            edge_border_color()
                        }
                    })
                    .border_l_color(move || {
                        if border_mode() == TabBorderMode::HideAll {
                            Hsla::transparent_black().into()
                        } else {
                            edge_border_color()
                        }
                    })
                    .border_r_color(move || {
                        if border_mode() == TabBorderMode::HideAll {
                            Hsla::transparent_black().into()
                        } else {
                            edge_border_color()
                        }
                    })
                    .bg(move || {
                        if shown() {
                            theme().background
                        } else {
                            theme().secondary
                        }
                    })
            },
        )
        // D5: Pill Track + Distinct Soft-Indigo Active Capsule
        .style_when(
            move || tab_style() == TabStyle::IndigoTrack,
            |s| {
                s.pl(px(12.0))
                    .pr(px(7.0))
                    .rounded_full()
                    .border_1()
                    .border_color(move || {
                        if let Some(fill) = custom_fill() {
                            fill.into()
                        } else {
                            match border_mode() {
                                TabBorderMode::ShowAll => {
                                    if custom_outline().is_some() {
                                        edge_border_color()
                                    } else if shown() {
                                        indigo_active_border
                                    } else {
                                        edge_border_color()
                                    }
                                }
                                TabBorderMode::HideAll => Hsla::transparent_black().into(),
                                TabBorderMode::StyleDefault => {
                                    if shown() {
                                        custom_outline()
                                            .map_or(indigo_active_border, AdaptiveColor::from)
                                    } else {
                                        Hsla::transparent_black().into()
                                    }
                                }
                            }
                        }
                    })
                    .bg(move || {
                        if shown() {
                            indigo_active_bg
                        } else {
                            Hsla::transparent_black().into()
                        }
                    })
            },
        )
        .style_when(
            move || tab_style() == TabStyle::IndigoTrack && shown(),
            |s| s.shadow_sm(),
        )
        // Floating Light / Floating Dark: crisp detached active tile on a divider-free strip
        .style_when(
            move || tab_style().floating_palette().is_some(),
            |s| {
                s.pl(px(10.0))
                    .pr(px(6.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(move || {
                        if let Some(fill) = custom_fill() {
                            fill.into()
                        } else {
                            match border_mode() {
                                TabBorderMode::ShowAll => {
                                    if custom_outline().is_some() {
                                        edge_border_color()
                                    } else if shown() {
                                        tab_style()
                                            .floating_palette()
                                            .map_or_else(edge_border_color, |p| p.active_border)
                                    } else {
                                        tab_style()
                                            .floating_palette()
                                            .map_or_else(edge_border_color, |p| p.strip_border)
                                    }
                                }
                                TabBorderMode::HideAll => Hsla::transparent_black().into(),
                                TabBorderMode::StyleDefault => {
                                    if shown() {
                                        if let Some(outline) = custom_outline() {
                                            outline.into()
                                        } else {
                                            tab_style()
                                                .floating_palette()
                                                .map_or_else(|| theme().border, |p| p.active_border)
                                        }
                                    } else {
                                        Hsla::transparent_black().into()
                                    }
                                }
                            }
                        }
                    })
                    .bg(move || {
                        if shown() {
                            tab_style()
                                .floating_palette()
                                .map_or_else(|| theme().background, |p| p.active_bg)
                        } else {
                            Hsla::transparent_black().into()
                        }
                    })
            },
        )
        .style_when(
            move || tab_style().floating_palette().is_some() && shown(),
            |s| s.shadow_sm(),
        )
        .style_when(
            move || has_custom_color() && tab_style() != TabStyle::Capsules,
            |s| {
                s.border_t(px(2.5))
                    .border_t_color(move || custom_fill().unwrap_or_else(Hsla::transparent_black))
            },
        )
        .style_when(
            move || has_group() && tab_style() != TabStyle::Fluid,
            |s| s.border_b(px(2.0)).border_b_color(underline),
        )
        .style_when(multi_selected, |s| {
            s.border_1().border_color(move || theme().primary)
        })
        .style_when(is_dragging, |s| {
            s.border_1()
                .border_color(move || theme().primary)
                .shadow_md()
        })
        .hover(|s| {
            s.bg(move || {
                if let Some(p) = tab_style().floating_palette() {
                    if shown() { p.active_bg } else { p.hover_bg }
                } else if shown() {
                    if tab_style() == TabStyle::IndigoTrack {
                        indigo_active_bg
                    } else {
                        theme().background
                    }
                } else {
                    theme().sidebar_accent
                }
            })
        })
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(when(has_custom_color, move || {
            view()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .flex_shrink(0.0)
                .bg(move || custom_fill().unwrap_or_else(Hsla::transparent_black))
        }))
        .child(when(
            move || show_file_icons() && !pinned(),
            move || {
                view()
                    .test_id("tab-filetype-icon")
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .child(dynamic(move || {
                        let kind = tab.with(|t| {
                            t.as_ref()
                                .map_or(TabFileIcon::Generic, |t| TabFileIcon::from_path(&t.path))
                        });
                        tab_file_icon_view(kind, move || (tab_font_px() + 3.0).clamp(14.0, 20.0))
                            .into_element()
                    }))
            },
        ))
        .child(when(pinned, move || {
            pin_mark(move || {
                if let Some(p) = tab_style().floating_palette() {
                    if shown() { p.active_fg } else { p.inactive_fg }
                } else {
                    theme().sidebar_foreground
                }
            })
        }))
        // Full-color unsaved-annotation badge: shown ONLY while the document has
        // unsaved changes and disappears automatically as soon as it is saved (Ctrl+S).
        .child(when(dirty, move || {
            image(move || unsaved_icon_src(unsaved_icon()))
                .label(t!("tabs.unsaved"))
                .w(px(15.0))
                .h(px(15.0))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
        }))
        // A file that has gone: a hollow ring where the unsaved icon would be, and the name greyed (R.9).
        .child(when(missing, || {
            view()
                .label(t!("tabs.missing"))
                .w(px(7.0))
                .h(px(7.0))
                .flex_shrink(0.0)
                .rounded_full()
                .border_1()
                .border_color(move || theme().muted_foreground)
        }))
        .child(
            text(title)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1u32)
                .text_overflow(EllipsizeMode::Middle)
                .text_size(move || px(tab_font_px()))
                .font_weight(FontWeight::MEDIUM)
                .style_when(shown, |s| s.font_weight(FontWeight::SEMIBOLD))
                .text_color(move || {
                    if missing() {
                        theme().muted_foreground
                    } else if let Some(p) = tab_style().floating_palette() {
                        if shown() { p.active_fg } else { p.inactive_fg }
                    } else if shown() && tab_style() == TabStyle::IndigoTrack {
                        indigo_active_fg
                    } else if shown() {
                        theme().foreground
                    } else {
                        theme().sidebar_foreground
                    }
                }),
        )
        .child(when(
            move || !pinned(),
            move || close_button(state, id, title, close_pressed, tab_style),
        ));
    // Horizontal pointer drag claims touches once past `DRAG_START_THRESHOLD_PX`, keeping the
    // gesture out of the enclosing scroll view and cancelling normal click activation.
    let drag_host = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .hover(|s| s.cursor(Cursor::Grab))
        .style_when(is_dragging, |s| s.cursor(Cursor::Grabbing).opacity(0.88))
        .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
            if close_pressed.get_untracked() {
                return;
            }
            let mods = request.event.modifiers;
            if mods.ctrl || mods.cmd || mods.shift {
                return;
            }
            if request.event.gesture.delta.x.0.abs() >= DRAG_START_THRESHOLD_PX {
                request.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |event: &ResponderEvent| {
            let x = event.page.x.0;
            drag.set(Some(TabDrag {
                tab: id,
                pinned: pinned(),
                anchor_x: x,
            }));
            home_open.set(false);
            state.show(id);
        })
        .on_responder_move(move |event: &ResponderEvent| {
            let Some(mut active) = drag.get_untracked() else {
                return;
            };
            if active.tab != id {
                return;
            }
            let x = event.page.x.0;
            let tab_w = untracked(|| effective_tab_px.try_get())
                .unwrap_or_else(|| untracked(|| state.live.read(min_width_px)));
            let stride = tab_slot_stride(active.pinned, tab_w, tab_style());
            let (steps, consumed_dx) = compute_drag_steps(x - active.anchor_x, stride);
            if steps != 0 {
                if state.step_tab_by(active.tab, steps) {
                    active.anchor_x += consumed_dx;
                } else {
                    active.anchor_x = x;
                }
                drag.set(Some(active));
            }
        })
        .on_responder_release(move |_: &ResponderEvent| {
            if drag.get_untracked().is_some_and(|active| active.tab == id) {
                drag.set(None);
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            if drag.get_untracked().is_some_and(|active| active.tab == id) {
                drag.set(None);
            }
        })
        .child(tab_view);
    // The middle button closes, as in browsers; Ctrl/Cmd+Left click and Shift+Left click multi-select
    // tabs for split/tiling and batch workspace moves without switching the active tab first; plain
    // left-click clears any multi-selection.
    let trigger = view()
        .element_ref(&tab_ref)
        .window_drag(false)
        .tooltip(tab_hover_tooltip(tab, hover_popup_style, move || {
            is_dragging() || state.is_menu_open()
        }))
        .on_press_down(move |event: &PressEvent| {
            modifier_press
                .set(event.modifiers.ctrl || event.modifiers.cmd || event.modifiers.shift);
        })
        .on_mouse_leave(move |_: &MouseEvent| modifier_press.set(false))
        .on_mouse_up(move |event: &MouseEvent| {
            modifier_press.set(false);
            if event.button == Some(MouseButton::Middle) && !pinned() {
                crate::markdown_view::flush_markdown_on_close(state, || state.close(id));
            } else if event.button == Some(MouseButton::Left) && drag.get_untracked().is_none() {
                if event.modifiers.shift {
                    state.select_range_to(id);
                } else if event.modifiers.ctrl || event.modifiers.cmd {
                    state.ctrl_toggle_selected(id);
                } else if state.selected_count() > 0 {
                    state.clear_selected();
                }
            }
        })
        .flex_row()
        .items_center()
        .w(move || {
            if pinned() {
                px(PINNED_TAB_WIDTH)
            } else {
                px(tab_width_px())
            }
        })
        .min_w(move || {
            if pinned() {
                px(PINNED_TAB_WIDTH)
            } else {
                px(tab_width_px())
            }
        })
        .flex_shrink(0.0)
        .child(drag_host)
        // Soft rounded-cap vertical micro-divider between inactive tabs in blended styles
        // (automatically hidden beside the active tab).
        .child(when(show_trailing_divider, move || {
            view()
                .w(px(1.5))
                .h(move || {
                    px(if tab_style() == TabStyle::Fluid {
                        12.0
                    } else {
                        10.0
                    })
                })
                .rounded_full()
                .flex_shrink(0.0)
                .bg(move || adaptive_alpha(theme().border, 0.72))
        }));

    context_menu()
        .trigger(trigger)
        .on_open(move || state.set_menu_open(true))
        .on_close(move || state.set_menu_open(false))
        .popup_class(crate::shell::app_menu::MENU_POPUP_CLASS)
        .popup_style(crate::shell::app_menu::menu_popup_style(248.0, 420.0))
        .child(when(dirty, move || {
            view()
                .child(tab_menu_item(t!("tabs.menu.save_existing"), move || {
                    home_open.set(false);
                    state.show(id);
                    if let Some(path) =
                        untracked(|| tab.with(|t| t.as_ref().map(|t| t.path.clone())))
                        && ecclesia_core::markdown_pdf::is_markdown_path(&path)
                    {
                        markdown.save_path(path);
                    } else {
                        editing.save_now();
                    }
                }))
                .child(tab_menu_item(t!("tabs.menu.save_new"), move || {
                    home_open.set(false);
                    state.show(id);
                    if let Some(path) =
                        untracked(|| tab.with(|t| t.as_ref().map(|t| t.path.clone())))
                        && ecclesia_core::markdown_pdf::is_markdown_path(&path)
                    {
                        markdown.save_as_copy_path(path);
                    } else {
                        editing.save_as_copy();
                    }
                }))
                .child(
                    tab_menu_item(t!("tabs.menu.discard_changes"), move || {
                        home_open.set(false);
                        state.show(id);
                        if let Some(path) =
                            untracked(|| tab.with(|t| t.as_ref().map(|t| t.path.clone())))
                            && ecclesia_core::markdown_pdf::is_markdown_path(&path)
                        {
                            markdown.discard_path(path);
                        } else {
                            editing.discard_unsaved();
                        }
                    })
                    .destructive(true),
                )
                .child(tab_menu_separator())
        }))
        .child(tab_menu_item(t!("tabs.menu.properties"), move || {
            state.open_properties(id);
        }))
        .child(
            tab_menu_item(t!("tabs.menu.show_in_folder"), move || {
                state.show_in_folder(id);
            })
            .disabled(missing),
        )
        .child(tab_menu_item(t!("tabs.menu.copy_path"), move || {
            state.copy_file_path(id);
        }))
        .child(open_in_split_submenu(panes, state, home_open, id))
        .child(
            tab_menu_item(t!("tabs.menu.open_new_window"), move || {
                home_open.set(false);
                state.show(id);
                run(CommandId::Pane(PaneAction::PopOut));
            })
            .disabled(missing),
        )
        .child(move_to_workspace_submenu(state, workspaces, id))
        .child(tab_menu_item_reactive(
            move || {
                if pinned() {
                    t!("tabs.menu.unpin")
                } else {
                    t!("tabs.menu.pin")
                }
            },
            move || state.toggle_pin(id),
        ))
        .child(tab_color_submenu(state, id, tab_color))
        .child(tab_menu_separator())
        .child(tab_menu_item(t!("tabs.menu.close"), move || {
            crate::markdown_view::flush_markdown_on_close(state, || state.close(id));
        }))
        .child(
            tab_menu_item(t!("tabs.menu.close_others"), move || {
                crate::markdown_view::flush_markdown_on_close(state, || state.close_others_of(id));
            })
            .disabled(move || !state.can_close_others(id)),
        )
        .child(
            tab_menu_item(t!("tabs.menu.close_right"), move || {
                crate::markdown_view::flush_markdown_on_close(state, || state.close_right_of(id));
            })
            .disabled(move || !state.can_close_right(id)),
        )
        .child(
            tab_menu_item(t!("tabs.menu.close_left"), move || {
                crate::markdown_view::flush_markdown_on_close(state, || state.close_left_of(id));
            })
            .disabled(move || !state.can_close_left(id)),
        )
        .child(tab_menu_item(t!("tabs.menu.close_all"), move || {
            crate::markdown_view::flush_markdown_on_close(state, || state.close_all());
        }))
        .child(tab_menu_separator())
        .child(tab_menu_item(t!("tabs.menu.save_group"), move || {
            state.save_tab_group();
        }))
        .child(
            tab_menu_item(t!("tabs.menu.restore_group"), move || {
                state.restore_tab_group();
            })
            .disabled(move || !state.has_saved_tab_group()),
        )
}

/// A horizontal separator line inside the tab context menu.
fn tab_menu_separator() -> impl IntoElement {
    menu_separator()
        .h(px(1.0))
        .my(px(4.0))
        .bg(move || theme().border)
}

/// A plain item in the tab context menu.
fn tab_menu_item(label: String, select: impl Fn() + 'static) -> MenuItemElement {
    menu_item()
        .on_select(select)
        .accessibility_label(label.clone())
        .flex_row()
        .items_center()
        .gap_3()
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2p5()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .disabled_style(|s| s.opacity(0.45))
        .child(
            text(label)
                .flex_auto()
                .min_w(px(0.0))
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
}

/// A tab context menu item whose label updates reactively (e.g., Pin Tab / Unpin Tab).
fn tab_menu_item_reactive(
    label: impl Fn() -> String + Copy + 'static,
    select: impl Fn() + 'static,
) -> MenuItemElement {
    menu_item()
        .on_select(select)
        .accessibility_label(move || Some(SharedString::from(label())))
        .flex_row()
        .items_center()
        .gap_3()
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2p5()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .disabled_style(|s| s.opacity(0.45))
        .child(
            text(label)
                .flex_auto()
                .min_w(px(0.0))
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
}

/// Direction of the softly rounded submenu triangle indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubmenuArrow {
    Right,
    Left,
}

/// A trigger or back row inside a tab context menu submenu.
fn submenu_row(label: String, arrow: SubmenuArrow) -> impl IntoElement {
    submenu_row_reactive(move || label.clone(), arrow)
}

/// A trigger or back row inside a tab context menu submenu with a reactive label.
fn submenu_row_reactive(
    label: impl Fn() -> String + 'static,
    arrow: SubmenuArrow,
) -> impl IntoElement {
    let icon = match arrow {
        SubmenuArrow::Right => crate::shell::app_menu::submenu_arrow_right().into_element(),
        SubmenuArrow::Left => crate::shell::app_menu::submenu_arrow_left().into_element(),
    };
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2p5()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .child(
            text(label)
                .flex_auto()
                .min_w(px(0.0))
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
        .child(icon)
}

/// The "Open in Split" submenu for opening a single right-clicked tab or multiple selected tabs
/// side-by-side (vertical split) or top-and-bottom (horizontal split).
fn open_in_split_submenu(
    panes: Panes,
    state: TabState,
    home_open: Signal<bool>,
    id: TabId,
) -> SubmenuElement {
    let trigger_label = move || {
        let count = state.selected_count();
        if state.is_selected(id) && count >= 2 {
            t!("tabs.menu.open_selected_in_split", count = count)
        } else {
            t!("tabs.menu.open_in_split")
        }
    };
    submenu()
        .offset(px(2.0))
        .trigger(submenu_row_reactive(trigger_label, SubmenuArrow::Right))
        .back(submenu_row(
            t!("tabs.menu.open_in_split_back"),
            SubmenuArrow::Left,
        ))
        .child(tab_menu_item(t!("tabs.menu.split_vertically"), move || {
            home_open.set(false);
            panes.open_tabs_in_split(id, Side::Right);
        }))
        .child(tab_menu_item(
            t!("tabs.menu.split_horizontally"),
            move || {
                home_open.set(false);
                panes.open_tabs_in_split(id, Side::Down);
            },
        ))
        .child(when(
            move || panes.is_split(),
            move || {
                view().child(tab_menu_separator()).child(tab_menu_item(
                    t!("tabs.menu.untile_panes"),
                    move || {
                        panes.run(PaneAction::Untile);
                    },
                ))
            },
        ))
}

/// The "Move to Workspace" submenu listing every other workspace plus "Move to New Workspace".
/// When `id` is part of a `Ctrl+Click` / `Shift+Click` multi-selection, all selected tabs move
/// together in strip order.
fn move_to_workspace_submenu(state: TabState, workspaces: Workspaces, id: TabId) -> SubmenuElement {
    let has_other_workspaces = move || {
        let shown = workspaces.shown_id();
        workspaces.list().iter().any(|w| w.id != shown)
    };
    let trigger_label = move || {
        let count = state.selected_count();
        if state.is_selected(id) && count >= 2 {
            t!("tabs.menu.move_selected_to_workspace", count = count)
        } else {
            t!("tabs.menu.move_to_workspace")
        }
    };
    let new_workspace_label = move || {
        let count = state.selected_count();
        if state.is_selected(id) && count >= 2 {
            t!("tabs.menu.move_selected_to_new_workspace", count = count)
        } else {
            t!("tabs.menu.move_to_new_workspace")
        }
    };
    submenu()
        .offset(px(2.0))
        .trigger(submenu_row_reactive(trigger_label, SubmenuArrow::Right))
        .back(submenu_row(
            t!("tabs.menu.move_to_workspace_back"),
            SubmenuArrow::Left,
        ))
        .child(each(
            move || {
                let shown = workspaces.shown_id();
                workspaces
                    .list()
                    .into_iter()
                    .filter(move |w| w.id != shown)
                    .collect::<Vec<_>>()
            },
            |w: &Workspace| w.id,
            move |ws, _| {
                let target_id = ws.with_untracked(|w| w.id);
                let label = move || ws.with(crate::workspaces::display_name);
                let icon = move || ws.with(|w| w.icon.clone());
                menu_item()
                    .on_select(move || {
                        let _ = workspaces.move_tab_to(state, id, target_id);
                    })
                    .accessibility_label(move || Some(SharedString::from(label())))
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_h(px(30.0))
                    .py(px(5.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .hover(|s| s.bg(move || theme().accent))
                    .focus(|s| s.bg(move || theme().accent))
                    .child(crate::workspaces::color_dot(move || {
                        ws.with(|w| w.color.clone())
                    }))
                    .child(when(
                        move || icon().is_some(),
                        move || {
                            text(move || icon().unwrap_or_default())
                                .flex_shrink_0()
                                .text_size(px(13.0))
                        },
                    ))
                    .child(
                        text(label)
                            .flex_auto()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(move || theme().popover_foreground),
                    )
            },
        ))
        .child(when(
            move || !has_other_workspaces(),
            move || tab_menu_item(t!("tabs.menu.no_other_workspaces"), || {}).disabled(true),
        ))
        .child(tab_menu_separator())
        .child(tab_menu_item_reactive(new_workspace_label, move || {
            let _ = workspaces.move_tab_to_new_workspace(state, id);
        }))
}

/// The "Change Tab Color" submenu with Default + every [`GroupColor`] swatch.
fn tab_color_submenu(
    state: TabState,
    id: TabId,
    current: impl Fn() -> Option<GroupColor> + Copy + 'static,
) -> SubmenuElement {
    let base = submenu()
        .offset(px(2.0))
        .trigger(submenu_row(
            t!("tabs.menu.change_color"),
            SubmenuArrow::Right,
        ))
        .back(submenu_row(
            t!("tabs.menu.change_color_back"),
            SubmenuArrow::Left,
        ));
    Some(None)
        .into_iter()
        .chain(GroupColor::ALL.into_iter().map(Some))
        .fold(base, |menu, choice| {
            menu.child(tab_color_swatch_item(
                choice,
                move || current() == choice,
                move || state.set_color(id, choice),
            ))
        })
}

/// One colour swatch row inside the "Change Tab Color" submenu.
fn tab_color_swatch_item(
    choice: Option<GroupColor>,
    selected: impl Fn() -> bool + Copy + 'static,
    select: impl Fn() + 'static,
) -> MenuItemElement {
    let label = match choice {
        Some(color) => color_name(color),
        None => t!("tabs.menu.color_default"),
    };
    let dot = view()
        .w(px(12.0))
        .h(px(12.0))
        .flex_shrink_0()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || theme().border);
    let dot = match choice {
        Some(color) => {
            let fill = swatch(color).0;
            dot.bg(move || fill)
        }
        None => dot,
    };
    menu_item()
        .on_select(select)
        .accessibility_label(label.clone())
        .flex_row()
        .items_center()
        .gap_3()
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2p5()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .child(dot)
        .child(
            text(label)
                .flex_auto()
                .min_w(px(0.0))
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
        .child(
            view()
                .w(px(14.0))
                .h(px(14.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(when(selected, move || {
                    crate::shell::app_menu::check_mark(12.0, move || theme().primary)
                })),
        )
}

/// A tab's close button: circular background turns red with a white `×` on hover.
fn close_button(
    state: TabState,
    id: TabId,
    title: impl Fn() -> String + Copy + 'static,
    close_pressed: Signal<bool>,
    tab_style: impl Fn() -> TabStyle + Copy + 'static,
) -> impl IntoElement {
    let hovered = signal(false);
    button()
        .accessibility_label(move || Some(SharedString::from(t!("tabs.close", name = title()))))
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .on_press_down(move || close_pressed.set(true))
        .on_press_up(move || close_pressed.set(false))
        .on_press(move || {
            crate::markdown_view::flush_markdown_on_close(state, || state.close(id));
        })
        .cursor(Cursor::Pointer)
        .w(px(20.0))
        .h(px(20.0))
        .flex_shrink(0.0)
        .rounded_full()
        .items_center()
        .justify_center()
        .hover(|s| s.bg(crate::shell::app_menu::close_hover_red))
        .active(|s| s.opacity(0.82))
        .child(crate::shell::app_menu::shell_icon(
            crate::shell::app_menu::ShellIcon::CloseX,
            11.0,
            move || {
                if hovered.get() {
                    crate::shell::app_menu::close_hover_fg()
                } else {
                    tab_style()
                        .floating_palette()
                        .map_or_else(|| theme().muted_foreground, |p| p.close_fg)
                }
            },
        ))
}

/// Soft pushpin SVG icon (rotated 38 deg) used to mark pinned tabs and items.
const PIN_ICON_SVG: &[u8] = include_bytes!("../../assets/icons/pin.svg");

fn pin_icon_src() -> &'static str {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| {
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(PIN_ICON_SVG)
        )
    })
    .as_str()
}

/// Soft pushpin icon at `size` px, tinted in `color`.
pub(crate) fn pin_mark_sized(
    size: f32,
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    image(pin_icon_src())
        .w(px(size))
        .h(px(size))
        .flex_shrink(0.0)
        .object_fit(ResizeMode::Contain)
        .tint_color(color)
        .accessibility_elements_hidden(true)
}

/// Pinned-item mark (for tabs and recent files): soft pushpin in `color`.
pub(crate) fn pin_mark(color: impl Fn() -> AdaptiveColor + Copy + 'static) -> impl IntoElement {
    pin_mark_sized(14.0, color)
}

/// Compact overflow indicator (`+N`) opening the searchable tab list when more tabs are open than fit in the strip.
fn overflow_pill(
    count: impl Fn() -> usize + Copy + 'static,
    tab_style: impl Fn() -> TabStyle + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    view().window_drag(false).flex_shrink(0.0).child(
        button()
            .accessibility_label(move || {
                Some(SharedString::from(t!("tabs.overflow", count = count())))
            })
            .on_press(move || run(CommandId::TabList))
            .h(px(22.0))
            .px_2()
            .rounded(px(6.0))
            .items_center()
            .justify_center()
            .bg(move || {
                tab_style()
                    .floating_palette()
                    .map_or_else(|| theme().sidebar_accent, |p| p.hover_bg)
            })
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.75))
            .child(
                text(move || format!("+{}", count()))
                    .tabular_nums()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || {
                        tab_style()
                            .floating_palette()
                            .map_or_else(|| theme().sidebar_foreground, |p| p.inactive_fg)
                    }),
            ),
    )
}

/// A small button of the strip that runs `id`, named after the command and its shortcut.
fn strip_button(
    id: CommandId,
    run: impl Fn(CommandId) + Copy + 'static,
    tab_style: impl Fn() -> TabStyle + Copy + 'static,
    glyph: impl IntoElement,
) -> impl IntoElement {
    view().window_drag(false).flex_shrink(0.0).child(
        button()
            .accessibility_label(move || {
                Some(SharedString::from(commands::label_with_shortcut(id)))
            })
            .on_press(move || run(id))
            .w(px(28.0))
            .h(px(26.0))
            .rounded(px(6.0))
            .items_center()
            .justify_center()
            .hover(|s| {
                s.bg(move || {
                    tab_style()
                        .floating_palette()
                        .map_or_else(|| theme().sidebar_accent, |p| p.hover_bg)
                })
            })
            .active(|s| s.opacity(0.7))
            .child(glyph),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_group_shows_its_chip_before_its_tabs_and_hides_them_collapsed() {
        let mut tabs = Tabs::default();
        let ids: Vec<TabId> = ["a", "b", "c", "d"]
            .into_iter()
            .map(|name| tabs.open(PathBuf::from(format!("{name}.pdf")), 0))
            .collect();
        let group = tabs.new_group(ids[1]).expect("group");
        tabs.step_tab(ids[2], false);
        let open = vec![
            Item::Tab(ids[0]),
            Item::Group(group),
            Item::Tab(ids[1]),
            Item::Tab(ids[2]),
            Item::Tab(ids[3]),
        ];
        assert_eq!(items(&tabs), open);
        assert!(tabs.toggle_group(group));
        assert_eq!(
            items(&tabs),
            [Item::Tab(ids[0]), Item::Group(group), Item::Tab(ids[3])]
        );
    }

    #[test]
    fn strip_bounds_visible_tabs_to_constant_window_for_350_open_tabs() {
        let mut tabs = Tabs::default();
        let ids: Vec<TabId> = (0..350)
            .map(|i| tabs.open(PathBuf::from(format!("doc_{i:03}.pdf")), 0))
            .collect();
        let active = ids[180];
        tabs.activate(active);
        let (window, omitted) = windowed_items(&tabs, MAX_STRIP_TABS);
        assert_eq!(window.len(), MAX_STRIP_TABS);
        assert_eq!(omitted, 350 - MAX_STRIP_TABS);
        assert!(window.contains(&Item::Tab(active)));
    }

    #[test]
    fn compute_drag_steps_stays_zero_below_threshold_and_for_invalid_inputs() {
        assert_eq!(compute_drag_steps(0.0, 100.0), (0, 0.0));
        assert_eq!(compute_drag_steps(54.9, 100.0), (0, 0.0));
        assert_eq!(compute_drag_steps(-54.9, 100.0), (0, 0.0));
        assert_eq!(compute_drag_steps(80.0, 0.0), (0, 0.0));
        assert_eq!(compute_drag_steps(80.0, -50.0), (0, 0.0));
        assert_eq!(compute_drag_steps(f32::NAN, 100.0), (0, 0.0));
        assert_eq!(compute_drag_steps(f32::INFINITY, 100.0), (0, 0.0));
        assert_eq!(compute_drag_steps(80.0, f32::NAN), (0, 0.0));
    }

    #[test]
    fn compute_drag_steps_steps_single_and_multiple_slots_both_directions() {
        assert_eq!(compute_drag_steps(55.0, 100.0), (1, 100.0));
        assert_eq!(compute_drag_steps(154.9, 100.0), (1, 100.0));
        assert_eq!(compute_drag_steps(155.0, 100.0), (2, 200.0));
        assert_eq!(compute_drag_steps(-55.0, 100.0), (-1, -100.0));
        assert_eq!(compute_drag_steps(-154.9, 100.0), (-1, -100.0));
        assert_eq!(compute_drag_steps(-260.0, 100.0), (-3, -300.0));
    }

    #[test]
    fn compute_drag_steps_has_hysteresis_without_ping_pong_oscillation() {
        let stride = 254.0;
        let mut anchor = 100.0;
        let trigger_x = anchor + stride * DRAG_STEP_THRESHOLD_RATIO + 0.5;
        let (steps, consumed) = compute_drag_steps(trigger_x - anchor, stride);
        assert_eq!(steps, 1);
        anchor += consumed;

        // Holding steady or wiggling slightly at the same pointer coordinate never oscillates back.
        for jitter in [-20.0_f32, -5.0, 0.0, 5.0, 20.0] {
            let (next_steps, _) = compute_drag_steps((trigger_x + jitter) - anchor, stride);
            assert_eq!(next_steps, 0, "unexpected oscillation at jitter {jitter}");
        }

        // Reversing past the hysteresis threshold cleanly steps back left by 1.
        let back_x = anchor - stride * DRAG_STEP_THRESHOLD_RATIO - 0.5;
        let (back_steps, back_consumed) = compute_drag_steps(back_x - anchor, stride);
        assert_eq!(back_steps, -1);
        assert!((back_consumed + stride).abs() < f32::EPSILON);
    }

    #[test]
    fn tab_slot_stride_matches_pinned_unpinned_and_tab_style() {
        assert!(
            (tab_slot_stride(true, 250.0, TabStyle::Capsules) - (PINNED_TAB_WIDTH + 3.0)).abs()
                < f32::EPSILON
        );
        for blended in [TabStyle::Elevated, TabStyle::Fluid, TabStyle::IndigoTrack] {
            assert!(
                (tab_slot_stride(true, 250.0, blended) - PINNED_TAB_WIDTH).abs() < f32::EPSILON
            );
            assert!((tab_slot_stride(false, 250.0, blended) - 250.0).abs() < f32::EPSILON);
        }
        for floating in [TabStyle::FloatingLight, TabStyle::FloatingDark] {
            assert!(
                (tab_slot_stride(true, 250.0, floating) - (PINNED_TAB_WIDTH + FLOATING_TAB_GAP))
                    .abs()
                    < f32::EPSILON
            );
            assert!(
                (tab_slot_stride(false, 250.0, floating) - (250.0 + FLOATING_TAB_GAP)).abs()
                    < f32::EPSILON
            );
        }
        assert!(
            (tab_slot_stride(true, 250.0, TabStyle::Outlined)
                - (PINNED_TAB_WIDTH + OUTLINED_TAB_GAP))
                .abs()
                < f32::EPSILON
        );
        assert!(
            (tab_slot_stride(false, 250.0, TabStyle::Outlined) - (250.0 + OUTLINED_TAB_GAP)).abs()
                < f32::EPSILON
        );
        assert!((tab_slot_stride(false, 250.0, TabStyle::Capsules) - 253.0).abs() < f32::EPSILON);
        for icon in UnsavedTabIcon::ALL {
            assert!(
                unsaved_icon_src(icon).starts_with("data:image/svg+xml;base64,"),
                "Unsaved icon {icon:?} must embed valid base64 SVG"
            );
        }
    }

    #[test]
    fn responsive_unpinned_tab_width_honors_configured_minimum_even_with_many_tabs() {
        // Every configured minimum tab width (compact through wide) is strictly honored whenever
        // the scroller viewport can fit at least one tab, regardless of how many PDFs are open
        // (horizontal scrolling handles the remaining tabs).
        for configured in [60.0_f32, 90.0, 140.0, 180.0, 250.0, 350.0, 500.0] {
            for viewport in [610.0_f32, 900.0, 1200.0, 1600.0] {
                assert!(
                    (responsive_unpinned_tab_width(configured, viewport) - configured).abs()
                        < f32::EPSILON,
                    "expected configured {configured} px to be honored in {viewport} px scroller"
                );
            }
        }

        // Narrow (~750 px window, ~165 px scroller): clamps to the viewport width so even a
        // single tab's right-hand close button is never clipped off-screen.
        assert!((responsive_unpinned_tab_width(250.0, 165.0) - 165.0).abs() < f32::EPSILON);

        // Ultra-narrow strip clamps below 124 px down to MIN_SAFE_TAB_WIDTH_PX.
        assert!((responsive_unpinned_tab_width(250.0, 96.0) - 96.0).abs() < f32::EPSILON);
        assert!(
            (responsive_unpinned_tab_width(250.0, 40.0) - MIN_SAFE_TAB_WIDTH_PX).abs()
                < f32::EPSILON
        );

        // User-configured compact widths below MIN_SAFE_TAB_WIDTH_PX are never inflated.
        assert!((responsive_unpinned_tab_width(60.0, 40.0) - 60.0).abs() < f32::EPSILON);

        // Invalid inputs fall back cleanly without panicking.
        assert!((responsive_unpinned_tab_width(250.0, 0.0) - 250.0).abs() < f32::EPSILON);
        assert!(
            (responsive_unpinned_tab_width(f32::NAN, 600.0)
                - crate::tabs::DEFAULT_TAB_MIN_WIDTH_PX as f32)
                .abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn tab_hover_popup_paths_and_style_round_trip() {
        assert_eq!(
            TabHoverPopupStyle::default(),
            TabHoverPopupStyle::LuminousCapsule
        );
        assert_eq!(
            TabHoverPopupStyle::parse(None),
            TabHoverPopupStyle::LuminousCapsule
        );
        assert_eq!(
            TabHoverPopupStyle::parse(Some("precision_ribbon")),
            TabHoverPopupStyle::PrecisionRibbon
        );
        assert_eq!(
            TabHoverPopupStyle::parse(Some("editorial_pill")),
            TabHoverPopupStyle::EditorialPill
        );
        assert_eq!(
            TabHoverPopupStyle::parse(Some("off")),
            TabHoverPopupStyle::Off
        );
        for style in TabHoverPopupStyle::ALL {
            assert_eq!(TabHoverPopupStyle::parse(style.setting_value()), style);
        }

        let p = std::path::PathBuf::from("Documents")
            .join("Research")
            .join("chapter_01")
            .join("proposal_final.md");
        let expected_parent = std::path::PathBuf::from("Documents")
            .join("Research")
            .join("chapter_01")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            tab_hover_parent_path(&p).as_deref(),
            Some(expected_parent.as_str())
        );
        assert_eq!(tab_hover_short_folder(&p).as_deref(), Some("chapter_01"));

        assert_eq!(
            clean_display_path(r"\\?\C:\Users\reader\Documents"),
            r"C:\Users\reader\Documents"
        );
        assert_eq!(
            clean_display_path(r"\\?\UNC\server\share\docs"),
            r"\\server\share\docs"
        );

        #[cfg(windows)]
        {
            let verbatim = Path::new(r"\\?\C:\Users\reader\Documents\guide.pdf");
            assert_eq!(
                tab_hover_parent_path(verbatim).as_deref(),
                Some(r"C:\Users\reader\Documents")
            );
            assert_eq!(
                tab_hover_short_folder(verbatim).as_deref(),
                Some("Documents")
            );
        }

        assert_eq!(tab_hover_parent_path(Path::new("standalone.pdf")), None);
        assert_eq!(tab_hover_short_folder(Path::new("standalone.pdf")), None);
    }

    #[test]
    fn visible_save_state_respects_home_and_narrow_strips() {
        assert_eq!(
            visible_save_state(Some(SaveState::Clean), true, 800.0),
            None
        );
        assert_eq!(visible_save_state(None, false, 800.0), None);
        assert_eq!(
            visible_save_state(Some(SaveState::Clean), false, 800.0),
            Some(SaveState::Clean)
        );
        // Narrow strips hide only the quiet Clean state while keeping active save states visible.
        assert_eq!(
            visible_save_state(Some(SaveState::Clean), false, 220.0),
            None
        );
        assert_eq!(
            visible_save_state(Some(SaveState::Saving), false, 220.0),
            Some(SaveState::Saving)
        );
        assert_eq!(
            visible_save_state(Some(SaveState::Unsaved), false, 220.0),
            Some(SaveState::Unsaved)
        );
        assert_eq!(
            visible_save_state(Some(SaveState::Error), false, 220.0),
            Some(SaveState::Error)
        );
    }
}
