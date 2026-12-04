//! Reusable 16 px Notepad++ / Windows 11 Fluent auto-expanding overlay scrollbar for desktop
//! popups, dialogs, settings, panels, and native scroll views.
//!
//! Preserves the default `16 px` interactive strip and `10 px` expanded thumb pill while keeping
//! a calm `4 px` slim thumb always visible along the edge whenever content overflows, smoothly
//! expanding to the full `10 px` pill on hover or drag for effortless scrolling.

use std::time::Duration;

use nsh_base::{
    ScrollbarEntrance, ScrollbarLook, ScrollbarMode, ScrollbarMotion, ScrollbarTheme, scrollbar,
    theme,
};
use nsh_core::element::ElementRef;
use nsh_core::prelude::*;

/// Width of the right-edge overlay scrollbar strip, in points (matches `ecclesia_features::read::minimap::WIDTH`).
pub(crate) const WIDTH: f32 = 16.0;
/// Horizontal inset on each side of the expanded thumb inside the 16 px strip.
pub(crate) const THUMB_INSET_X: f32 = 3.0;
/// Expanded width of the rounded thumb pill on hover or drag (`WIDTH - 2 * THUMB_INSET_X`).
pub(crate) const THUMB_WIDTH: f32 = 10.0;
/// Slim resting width of the thumb pill when inactive so scrollable areas remain clearly visible.
pub(crate) const RESTING_THUMB_WIDTH: f32 = 4.0;
/// Minimum thumb height so long lists stay easy to grab.
pub(crate) const MIN_THUMB_HEIGHT: f32 = 32.0;
/// Top and bottom inset of the thumb travel track inside the viewport.
pub(crate) const TRACK_INSET_Y: f32 = 3.0;
/// Milliseconds to keep the subtle active-scroll tint after the last wheel scroll event.
pub(crate) const HOLD_MS: u64 = 900;

/// Built-in NSH [`ScrollbarTheme`] matching Notepad++ / Windows 11 Fluent auto-expanding behavior:
/// always shows a slim `4 px` thumb whenever content overflows, and expands on hover/drag into the
/// default `16 px` track with a `10 px` rounded thumb pill. Applies globally to `scroll()`,
/// `virtual_list()`, `editor()`, `command()`, and `text_view()` scroll areas.
pub(crate) fn desktop_scrollbar_theme() -> ScrollbarTheme {
    let mut motion = ScrollbarMotion::default();
    motion.idle = HOLD_MS as f64;
    motion.enter = 120.0;
    motion.exit = 180.0;
    motion.entrance = ScrollbarEntrance::Fade;
    motion.thumb_hover_entrance = ScrollbarEntrance::Fade;

    let mut vertical = ScrollbarLook::default();
    vertical.class = Some(SharedString::from(
        "group absolute inset-y-0 right-0 w-4 px-[3px] py-[3px] bg-transparent hover:bg-muted-foreground/10 active:bg-muted-foreground/10 rounded-full transition-colors duration-150",
    ));
    vertical.thumb_class = Some(SharedString::from(
        "self-end w-1 group-hover:w-full active:w-full rounded-full bg-muted-foreground/45 group-hover:bg-muted-foreground/80 active:bg-muted-foreground/95 transition-colors duration-150",
    ));

    let mut horizontal = ScrollbarLook::default();
    horizontal.class = Some(SharedString::from(
        "group absolute inset-x-0 bottom-0 h-4 py-[3px] px-[3px] bg-transparent hover:bg-muted-foreground/10 active:bg-muted-foreground/10 rounded-full transition-colors duration-150",
    ));
    horizontal.thumb_class = Some(SharedString::from(
        "self-end h-1 group-hover:h-full active:h-full rounded-full bg-muted-foreground/45 group-hover:bg-muted-foreground/80 active:bg-muted-foreground/95 transition-colors duration-150",
    ));

    let mut bar = ScrollbarTheme::default();
    bar.mode = ScrollbarMode::Always;
    bar.motion = motion;
    bar.min_thumb_length = px(MIN_THUMB_HEIGHT);
    bar.vertical = Some(vertical);
    bar.horizontal = Some(horizontal);
    bar
}

/// Surface-polarity-matched auto-expanding vertical overlay scrollbar for views (such as the
/// Markdown reader `virtual_list`) whose paper polarity can differ from the outer app theme.
pub(crate) fn surface_vertical_scrollbar(
    target: ElementRef,
    is_dark_surface: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let mut motion = ScrollbarMotion::default();
    motion.idle = HOLD_MS as f64;
    motion.enter = 120.0;
    motion.exit = 180.0;
    motion.entrance = ScrollbarEntrance::Fade;
    motion.thumb_hover_entrance = ScrollbarEntrance::Fade;

    let bar = scrollbar()
        .scroll(target)
        .mode(ScrollbarMode::Always)
        .motion(motion)
        .min_thumb_length(px(MIN_THUMB_HEIGHT))
        .app_class(move || {
            let hover = if is_dark_surface() {
                "hover:bg-[#d4d4d4]/12 active:bg-[#d4d4d4]/15"
            } else {
                "hover:bg-[#3f3f46]/10 active:bg-[#3f3f46]/14"
            };
            Some(SharedString::from(format!(
                "group absolute inset-y-0 right-0 w-4 px-[3px] py-[3px] bg-transparent {hover} rounded-full transition-colors duration-150"
            )))
        })
        .thumb_class(move || {
            let thumb = if is_dark_surface() {
                "bg-[#d4d4d4]/42 group-hover:bg-[#d4d4d4]/75 active:bg-[#d4d4d4]/92"
            } else {
                "bg-[#3f3f46]/42 group-hover:bg-[#3f3f46]/72 active:bg-[#3f3f46]/90"
            };
            Some(SharedString::from(format!(
                "self-end w-1 group-hover:w-full active:w-full rounded-full {thumb} transition-colors duration-150"
            )))
        });

    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(bar)
}

/// Surface-polarity-matched auto-expanding horizontal overlay scrollbar for views (such as the
/// Markdown reader horizontal scroll wrapper) whose paper polarity can differ from the outer app
/// theme. Stops 16 px short of the right edge to stay clear of the vertical scrollbar.
pub(crate) fn surface_horizontal_scrollbar(
    target: ElementRef,
    is_dark_surface: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let mut motion = ScrollbarMotion::default();
    motion.idle = HOLD_MS as f64;
    motion.enter = 120.0;
    motion.exit = 180.0;
    motion.entrance = ScrollbarEntrance::Fade;
    motion.thumb_hover_entrance = ScrollbarEntrance::Fade;

    let bar = scrollbar()
        .scroll(target)
        .axis(nsh_core::geometry::Axis::Horizontal)
        .mode(ScrollbarMode::Always)
        .motion(motion)
        .min_thumb_length(px(MIN_THUMB_HEIGHT))
        .app_class(move || {
            let hover = if is_dark_surface() {
                "hover:bg-[#d4d4d4]/12 active:bg-[#d4d4d4]/15"
            } else {
                "hover:bg-[#3f3f46]/10 active:bg-[#3f3f46]/14"
            };
            Some(SharedString::from(format!(
                "group absolute left-0 right-4 bottom-0 h-4 py-[3px] px-[3px] bg-transparent {hover} rounded-full transition-colors duration-150"
            )))
        })
        .thumb_class(move || {
            let thumb = if is_dark_surface() {
                "bg-[#d4d4d4]/42 group-hover:bg-[#d4d4d4]/75 active:bg-[#d4d4d4]/92"
            } else {
                "bg-[#3f3f46]/42 group-hover:bg-[#3f3f46]/72 active:bg-[#3f3f46]/90"
            };
            Some(SharedString::from(format!(
                "self-end h-1 group-hover:h-full active:h-full rounded-full {thumb} transition-colors duration-150"
            )))
        });

    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(bar)
}

/// Computes `(thumb_top, thumb_height)` in strip-local points for the given vertical scroll state.
///
/// Returns `None` when the content fits inside the viewport (within 1 px tolerance) or when inputs
/// are non-finite / empty.
pub(crate) fn thumb_metrics(scroll_y: f32, content_h: f32, viewport_h: f32) -> Option<(f32, f32)> {
    if !scroll_y.is_finite()
        || !content_h.is_finite()
        || !viewport_h.is_finite()
        || viewport_h <= 0.0
        || content_h <= viewport_h + 1.0
    {
        return None;
    }
    let track_h = (viewport_h - 2.0 * TRACK_INSET_Y).max(0.0);
    if track_h <= 0.0 {
        return None;
    }
    let min_h = MIN_THUMB_HEIGHT.min(track_h);
    let thumb_h = (track_h * (viewport_h / content_h)).clamp(min_h, track_h);
    let max_scroll = (content_h - viewport_h).max(1.0);
    let progress = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let travel = (track_h - thumb_h).max(0.0);
    let thumb_top = TRACK_INSET_Y + progress * travel;
    Some((thumb_top, thumb_h))
}

/// Computes the vertical scroll offset corresponding to a pointer at `pointer_y` inside the strip,
/// holding the thumb `grab_offset` points below the thumb's top edge (`thumb_h * 0.5` for a track
/// click that centers the thumb on the pointer).
pub(crate) fn scroll_offset_for_pointer(
    pointer_y: f32,
    grab_offset: f32,
    thumb_h: f32,
    content_h: f32,
    viewport_h: f32,
) -> f32 {
    if !pointer_y.is_finite()
        || !grab_offset.is_finite()
        || !thumb_h.is_finite()
        || !content_h.is_finite()
        || !viewport_h.is_finite()
        || content_h <= viewport_h + 1.0
    {
        return 0.0;
    }
    let max_scroll = (content_h - viewport_h).max(0.0);
    let track_h = (viewport_h - 2.0 * TRACK_INSET_Y).max(0.0);
    let travel = (track_h - thumb_h).max(0.0);
    if travel <= 0.0 {
        return 0.0;
    }
    let thumb_top = pointer_y - grab_offset;
    let progress = ((thumb_top - TRACK_INSET_Y) / travel).clamp(0.0, 1.0);
    progress * max_scroll
}

/// Drop-in vertical scroll container with a 16 px hover-revealing overlay scrollbar.
pub(crate) struct PopupScroll {
    content: AnyElement,
    max_height: Option<Points>,
    height: Option<Points>,
    min_height: Option<Points>,
    flex_1: bool,
    flex_auto: bool,
    w_full: bool,
}

/// Wraps `content` in a vertical scroll view with a 16 px hover-revealing overlay scrollbar.
pub(crate) fn popup_scroll(content: impl IntoElement) -> PopupScroll {
    PopupScroll {
        content: content.into_element(),
        max_height: None,
        height: None,
        min_height: None,
        flex_1: false,
        flex_auto: false,
        w_full: false,
    }
}

#[allow(dead_code)]
impl PopupScroll {
    /// Caps the scroll viewport height.
    pub(crate) fn max_h(mut self, height: Points) -> Self {
        self.max_height = Some(height);
        self
    }

    /// Sets a fixed scroll viewport height.
    pub(crate) fn h(mut self, height: Points) -> Self {
        self.height = Some(height);
        self
    }

    /// Sets a minimum scroll viewport height.
    pub(crate) fn min_h(mut self, height: Points) -> Self {
        self.min_height = Some(height);
        self
    }

    /// Expands to fill available vertical flex space (`flex: 1 1 0%`).
    pub(crate) fn flex_1(mut self) -> Self {
        self.flex_1 = true;
        self
    }

    /// Grows and shrinks from its natural content height (`flex: 1 1 auto`).
    pub(crate) fn flex_auto(mut self) -> Self {
        self.flex_auto = true;
        self
    }

    /// Stretches to the full width of its parent.
    pub(crate) fn w_full(mut self) -> Self {
        self.w_full = true;
        self
    }
}

impl IntoElement for PopupScroll {
    fn into_element(self) -> AnyElement {
        let scroll_ref = element_ref();
        let scroll_y = signal(0.0_f32);
        let content_h = signal(0.0_f32);
        let viewport_h = signal(0.0_f32);
        let hovered = signal(false);
        let dragging = signal(false);
        let recently_scrolled = signal(false);
        let grab_offset = stored(0.0_f32);
        let drag_start_y = stored(0.0_f32);
        let hide_timer: Stored<Option<Spawned<()>>> = stored(None);
        let owner = Owner::current();

        let bump_activity = move || {
            let _ = recently_scrolled.try_set(true);
            if let Some(Some(prev)) = hide_timer.try_with(Option::take) {
                prev.cancel();
            }
            if owner == Owner::detached() || owner.is_live() {
                let task = owner.run(|| {
                    set_timeout(Duration::from_millis(HOLD_MS), move || {
                        let _ = recently_scrolled.try_set(false);
                    })
                });
                let _ = hide_timer.try_with(|slot| *slot = Some(task));
            }
        };

        let apply_scroll_event = move |e: &ScrollEvent| {
            let prev_y = scroll_y.get_untracked();
            if !dragging.get_untracked() {
                scroll_y.set(e.offset.y.0);
            }
            if e.content_size.height.0 > 0.0 {
                content_h.set(e.content_size.height.0);
            }
            if e.size.height.0 > 0.0 {
                viewport_h.set(e.size.height.0);
            }
            if !dragging.get_untracked() && (e.offset.y.0 - prev_y).abs() > 0.5 {
                bump_activity();
            }
        };

        watch_scroll(move || scroll_ref.node(), apply_scroll_event);

        let metrics =
            computed(move || thumb_metrics(scroll_y.get(), content_h.get(), viewport_h.get()));
        let has_overflow = computed(move || metrics.get().is_some());
        let expanded = computed(move || hovered.get() || dragging.get());

        let inner_content = view()
            .w_full()
            .on_layout(move |frame: &Bounds<Points>| {
                content_h.set(frame.size.height.0);
            })
            .child(self.content);

        let mut scroller = scroll()
            .scrollbar(false)
            .element_ref(&scroll_ref)
            .w_full()
            .on_layout(move |frame: &Bounds<Points>| {
                viewport_h.set(frame.size.height.0);
            })
            .on_scroll(apply_scroll_event)
            .child(inner_content);

        let mut wrapper = view().relative().flex_col().overflow_hidden();

        if self.w_full {
            wrapper = wrapper.w_full();
        }
        if self.flex_1 {
            wrapper = wrapper.flex_1();
            scroller = scroller.flex_1();
        }
        if self.flex_auto {
            wrapper = wrapper.flex_auto();
            scroller = scroller.flex_auto();
        }
        if let Some(h) = self.height {
            wrapper = wrapper.h(h);
            scroller = scroller.flex_1().min_h(px(0.0));
        }
        if let Some(max_h) = self.max_height {
            wrapper = wrapper.max_h(max_h);
            scroller = scroller.max_h(max_h);
        }
        if let Some(min_h) = self.min_height {
            wrapper = wrapper.min_h(min_h);
            scroller = scroller.min_h(min_h);
        } else if self.flex_1 {
            wrapper = wrapper.min_h(px(0.0));
            scroller = scroller.min_h(px(0.0));
        }

        // Separate vertical positioning (`thumb_holder`, 0 ms instant during drag) from horizontal
        // hover expansion (`thumb_pill`, smooth 150 ms width & color transition) so dragging never
        // trails behind the pointer.
        let thumb_pill = view()
            .flex_1()
            .w(move || {
                Length::from(px(if expanded.get() {
                    THUMB_WIDTH
                } else {
                    RESTING_THUMB_WIDTH
                }))
            })
            .rounded_full()
            .app_class("transition-all duration-150")
            .bg(move || {
                let alpha = if dragging.get() {
                    0.95
                } else if hovered.get() {
                    0.80
                } else if recently_scrolled.get() {
                    0.60
                } else {
                    0.45
                };
                theme().muted_foreground.opacity(alpha)
            })
            .pointer_events(PointerEvents::None);

        let thumb = view()
            .absolute()
            .right(px(THUMB_INSET_X))
            .w(px(THUMB_WIDTH))
            .flex_col()
            .items_end()
            .top(move || Length::from(px(metrics.get().map_or(TRACK_INSET_Y, |(top, _)| top))))
            .h(move || Length::from(px(metrics.get().map_or(0.0, |(_, h)| h))))
            .pointer_events(PointerEvents::None)
            .child(thumb_pill);

        let release_drag = move |_: &ResponderEvent| {
            if dragging.get_untracked() {
                dragging.set(false);
                bump_activity();
            }
        };

        // Reset hover if overflow disappears while pointer is over the strip (PointerEvents::None
        // suppresses on_mouse_leave).
        effect(move || {
            if !has_overflow.get() && hovered.get_untracked() {
                hovered.set(false);
            }
        });

        let overlay_strip = view()
            .absolute()
            .top(px(0.0))
            .bottom(px(0.0))
            .right(px(0.0))
            .w(px(WIDTH))
            .rounded_full()
            .app_class("transition-colors duration-150")
            .cursor(Cursor::Pointer)
            .opacity(move || if has_overflow.get() { 1.0_f32 } else { 0.0_f32 })
            .bg(move || {
                if !has_overflow.get() || !expanded.get() {
                    AdaptiveColor::TRANSPARENT
                } else {
                    theme().muted_foreground.opacity(0.10)
                }
            })
            .pointer_events(move || {
                if has_overflow.get() {
                    PointerEvents::Auto
                } else {
                    PointerEvents::None
                }
            })
            .on_mouse_enter(move |_: &MouseEvent| {
                hovered.set(true);
            })
            .on_mouse_leave(move |_: &MouseEvent| {
                hovered.set(false);
            })
            .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| {
                request.claim();
            }))
            .keep_touches(true)
            .on_responder_grant(move |e: &ResponderEvent| {
                let cur_y = scroll_y.get_untracked();
                let ch = content_h.get_untracked();
                let vh = viewport_h.get_untracked();
                let Some((thumb_top, thumb_h)) = thumb_metrics(cur_y, ch, vh) else {
                    return;
                };
                let pointer_y = e.location.y.0;
                drag_start_y.replace(pointer_y);
                dragging.set(true);
                if pointer_y >= thumb_top && pointer_y <= thumb_top + thumb_h {
                    // Preserve exact grip point inside the thumb without jumping.
                    grab_offset.replace(pointer_y - thumb_top);
                } else {
                    // Track click: center thumb under the pointer and allow dragging from there.
                    let center_grab = thumb_h * 0.5;
                    grab_offset.replace(center_grab);
                    let target_y =
                        scroll_offset_for_pointer(pointer_y, center_grab, thumb_h, ch, vh);
                    scroll_y.set(target_y);
                    scroll_ref.scroll_to(point(px(0.0), px(target_y)), false);
                }
            })
            .on_responder_move(move |e: &ResponderEvent| {
                if !dragging.get_untracked() {
                    return;
                }
                let ch = content_h.get_untracked();
                let vh = viewport_h.get_untracked();
                let Some((_, thumb_h)) = thumb_metrics(scroll_y.get_untracked(), ch, vh) else {
                    return;
                };
                let pointer_y = drag_start_y.get() + e.gesture.delta.y.0;
                let target_y =
                    scroll_offset_for_pointer(pointer_y, grab_offset.get(), thumb_h, ch, vh);
                scroll_y.set(target_y);
                scroll_ref.scroll_to(point(px(0.0), px(target_y)), false);
            })
            .on_responder_release(release_drag)
            .on_responder_terminate(release_drag)
            .child(thumb);

        wrapper.child(scroller).child(overlay_strip).into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_metrics_returns_none_without_overflow() {
        assert_eq!(thumb_metrics(0.0, 300.0, 400.0), None);
        assert_eq!(thumb_metrics(0.0, 400.0, 400.0), None);
        assert_eq!(thumb_metrics(0.0, 401.0, 400.0), None);
        assert_eq!(thumb_metrics(0.0, 500.0, 0.0), None);
        assert_eq!(thumb_metrics(f32::NAN, 800.0, 400.0), None);
    }

    #[test]
    fn thumb_metrics_tracks_partial_overflow_positions() {
        let viewport = 406.0; // track_h = 400.0
        let content = 812.0; // 2x viewport -> thumb_h = 200.0, travel = 200.0

        let (top_start, h_start) = thumb_metrics(0.0, content, viewport).expect("overflows");
        assert!((h_start - 200.0).abs() < 1e-3);
        assert!((top_start - TRACK_INSET_Y).abs() < 1e-3);

        let (top_mid, h_mid) = thumb_metrics(203.0, content, viewport).expect("overflows");
        assert!((h_mid - 200.0).abs() < 1e-3);
        assert!((top_mid - (TRACK_INSET_Y + 100.0)).abs() < 1e-3);

        let (top_end, h_end) = thumb_metrics(406.0, content, viewport).expect("overflows");
        assert!((h_end - 200.0).abs() < 1e-3);
        assert!((top_end + h_end - (viewport - TRACK_INSET_Y)).abs() < 1e-3);
    }

    #[test]
    fn thumb_metrics_clamps_extreme_long_lists_to_min_thumb_height() {
        let (top, height) = thumb_metrics(0.0, 100_000.0, 400.0).expect("overflows");
        assert!((height - MIN_THUMB_HEIGHT).abs() < 1e-3);
        assert!((top - TRACK_INSET_Y).abs() < 1e-3);

        let (end_top, end_height) = thumb_metrics(99_600.0, 100_000.0, 400.0).expect("overflows");
        assert!((end_height - MIN_THUMB_HEIGHT).abs() < 1e-3);
        assert!((end_top + end_height - (400.0 - TRACK_INSET_Y)).abs() < 1e-3);
    }

    #[test]
    fn scroll_offset_for_pointer_maps_top_middle_bottom_and_clamps() {
        let viewport = 406.0; // track_h = 400.0
        let content = 1218.0; // max_scroll = 812.0
        let (_, thumb_h) = thumb_metrics(0.0, content, viewport).expect("overflows");
        let track_h = viewport - 2.0 * TRACK_INSET_Y;
        let travel = track_h - thumb_h;
        let grab = thumb_h * 0.5;

        let at_top =
            scroll_offset_for_pointer(TRACK_INSET_Y + grab, grab, thumb_h, content, viewport);
        assert!(at_top.abs() < 1e-3);

        let at_mid = scroll_offset_for_pointer(
            TRACK_INSET_Y + travel * 0.5 + grab,
            grab,
            thumb_h,
            content,
            viewport,
        );
        assert!((at_mid - 406.0).abs() < 1e-2);

        let at_bottom = scroll_offset_for_pointer(
            TRACK_INSET_Y + travel + grab,
            grab,
            thumb_h,
            content,
            viewport,
        );
        assert!((at_bottom - 812.0).abs() < 1e-2);

        // Out-of-bounds pointer positions clamp to [0, max_scroll].
        assert_eq!(
            scroll_offset_for_pointer(-250.0, grab, thumb_h, content, viewport),
            0.0
        );
        assert!(
            (scroll_offset_for_pointer(5000.0, grab, thumb_h, content, viewport) - 812.0).abs()
                < 1e-2
        );
        // No overflow returns 0.
        assert_eq!(
            scroll_offset_for_pointer(100.0, 16.0, 32.0, 300.0, 400.0),
            0.0
        );
    }

    #[test]
    fn scrollbar_dimensions_match_main_viewer() {
        assert_eq!(WIDTH, ecclesia_features::read::minimap::WIDTH);
        assert_eq!(WIDTH, 16.0);
        assert_eq!(THUMB_WIDTH, 10.0);
        assert_eq!(RESTING_THUMB_WIDTH, 4.0);
        const { assert!(RESTING_THUMB_WIDTH < THUMB_WIDTH) };
        assert_eq!(THUMB_INSET_X * 2.0 + THUMB_WIDTH, WIDTH);
        assert_eq!(desktop_scrollbar_theme().mode, ScrollbarMode::Always);
    }
}
