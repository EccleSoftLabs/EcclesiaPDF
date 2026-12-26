//! The look of the app's quick dialogs: the command palette (K.16), the theme pickers (K.17), the
//! go-to box (R.6), Sign Document, Forms, and all other non-dropdown popups.
//!
//! On desktop platforms every non-dropdown popup hosted via [`list_dialog`] opens as a movable,
//! resizable standalone OS dialog window (`WindowKind::Dialog`, owned by the parent window,
//! resizable from all 4 edges and corners and maximizable) so the user can drag or expand it
//! anywhere across the app or onto another display. Anchored dropdowns (`dismissible_dialog` with
//! `TopLeft`/`TopRight`) and headless tests keep the in-window overlay path.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nsh_base::{CommandElement, dialog, theme};
use nsh_core::desktop::{WindowAttributes, WindowKind, WindowPosition};
use nsh_core::element::desktop::{OpenChange, current_window};
use nsh_core::prelude::*;

thread_local! {
    static NEXT_DIALOG_WINDOW_ID: Cell<u64> = const { Cell::new(1) };
}

/// Default logical content size for standalone resizable [`list_dialog`] windows.
const DEFAULT_LIST_DIALOG_SIZE: (f32, f32) = (720.0, 560.0);

/// Minimum logical content size enforced when resizing [`list_dialog`] windows.
const MIN_LIST_DIALOG_SIZE: (f32, f32) = (360.0, 260.0);

/// Upper cap applied only to the UI-zoom-scaled initial size of [`list_dialog`] windows on
/// Windows; `max_size` remains unconstrained so the user can still expand to full monitor size
/// or maximize.
#[cfg(target_os = "windows")]
const MAX_INITIAL_LIST_DIALOG_SIZE: (f32, f32) = (1120.0, 820.0);

/// Whether non-dropdown popups should open as standalone movable OS dialog windows.
pub(crate) fn use_native_dialog_window() -> bool {
    os().is_desktop() && idiom() != nsh_core::platform::Idiom::Terminal
}

/// `list` (a `command()` with its items and handlers) styled as the app's list.
pub(crate) fn style(list: CommandElement) -> CommandElement {
    let styled = list
        .search_bar_class("flex-row items-center h-12 px-4 border-b border-border shrink-0")
        .search_class("flex-1 text-base")
        .search_style(|s| {
            s.text_color(move || theme().popover_foreground)
                .placeholder_color(move || theme().muted_foreground)
                .caret_color(move || theme().popover_foreground)
        })
        .group_class("px-4 pt-3 pb-1 text-xs text-muted-foreground")
        .item_class(
            "mx-2 px-3 py-2 rounded-md text-sm text-popover-foreground \
             focus:bg-accent focus:text-accent-foreground checked:font-medium",
        )
        .bg(move || theme().popover);
    if use_native_dialog_window() {
        styled
            .list_class("flex-1 min-h-0 py-2")
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
    } else {
        styled
            .list_class("max-h-96 py-2")
            .w(px(560.0))
            .rounded(CARD_RADIUS)
            .border_1()
            .border_color(move || theme().border)
            .shadow_lg()
    }
}

/// The quick dialogs' corner radius.
const CARD_RADIUS: nsh_core::geometry::Points = px(12.0);

/// Test id on the transparent click-outside backdrop behind every dismissible modal card.
const BACKDROP_TEST_ID: &str = "dialog-backdrop";

/// Where a dismissible modal card sits inside the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum DialogPlacement {
    /// Horizontally centred, `top` points below the window's top edge (standard dialogs).
    Centered {
        /// Distance below the window's top edge.
        top: Points,
    },
    /// Anchored near the top-left corner (workspace dropdown).
    TopLeft {
        /// Distance below the window's top edge.
        top: Points,
        /// Distance from the window's left edge.
        left: Points,
    },
    /// Anchored near the top-right corner (tab-list dropdown).
    TopRight {
        /// Distance below the window's top edge.
        top: Points,
        /// Distance from the window's right edge.
        right: Points,
    },
}

impl DialogPlacement {
    /// Places `content` inside a full-screen pass-through positioning wrapper (`PointerEvents::BoxNone`)
    /// while keeping `content` itself interactive (`PointerEvents::Auto`), so clicks outside `content`
    /// fall through to the dismiss backdrop underneath.
    pub(crate) fn wrap(self, content: impl IntoElement) -> View {
        let positioned = match self {
            Self::Centered { top } => view().flex_1().items_center().pt(top),
            Self::TopLeft { top, left } => view().flex_1().items_start().pt(top).pl(left),
            Self::TopRight { top, right } => view().flex_1().items_end().pt(top).pr(right),
        };
        positioned
            .pointer_events(PointerEvents::BoxNone)
            .child(view().pointer_events(PointerEvents::Auto).child(content))
    }
}

/// Transparent full-screen backdrop placed behind a modal card so clicking outside calls `cancel`.
pub(crate) fn dialog_backdrop(cancel: impl Fn() + 'static) -> View {
    view()
        .test_id(BACKDROP_TEST_ID)
        .absolute()
        .inset_0()
        .focusable(false)
        .on_press(cancel)
}

/// `content` on the card the lists are drawn on, for a quick dialog that isn't a list.
pub(crate) fn card(content: View) -> View {
    let base = content.bg(move || theme().popover);
    if use_native_dialog_window() {
        base
    } else {
        base.overflow_hidden()
            .rounded(CARD_RADIUS)
            .border_1()
            .border_color(move || theme().border)
            .shadow_lg()
    }
}

/// A modal dialog holding `content` at `placement`, labelled `label` for screen readers. Escape or a
/// press outside `content` calls `cancel`. It draws no scrim: what it changes (a theme) shows around it.
pub(crate) fn dismissible_dialog(
    label: String,
    placement: DialogPlacement,
    cancel: impl Fn() + Copy + 'static,
    content: impl IntoElement,
) -> AnyElement {
    dismissible_dialog_inner(label, placement, Rc::new(cancel), content.into_element())
}

fn dismissible_dialog_inner(
    label: String,
    placement: DialogPlacement,
    cancel: Rc<dyn Fn()>,
    content: AnyElement,
) -> AnyElement {
    // Since NSH 0.7 a focused text field keeps Escape from the dialog's own cancel: bind it in text fields too.
    let in_fields = KeyOptions {
        when: nsh_core::keymap::When::Always,
        ..KeyOptions::default()
    };
    let cancel_key = Rc::clone(&cancel);
    let cancel_dialog = Rc::clone(&cancel);
    on_key_with("escape", in_fields, move |_| cancel_key());
    dialog()
        .label(label)
        .animation(ModalAnimation::Fade)
        .on_cancel(move || cancel_dialog())
        .child(
            view()
                .flex_1()
                .relative()
                .child(dialog_backdrop(move || cancel()))
                .child(placement.wrap(content)),
        )
        .into_element()
}

/// A dialog holding `list` (or another card), labelled `label` for screen readers and window title.
///
/// On desktop platforms it opens as a movable native OS dialog window owned by the current window,
/// so the user can drag it anywhere across the app or onto another display. On headless / non-desktop
/// runtimes it falls back to the centred in-window dismissible overlay.
pub(crate) fn list_dialog(
    label: String,
    cancel: impl Fn() + Copy + 'static,
    list: impl IntoElement,
) -> AnyElement {
    let content_slot = Rc::new(RefCell::new(Some(list.into_element())));
    list_dialog_lazy(label, cancel, move || {
        content_slot
            .borrow_mut()
            .take()
            .unwrap_or_else(|| view().into_element())
    })
}

/// Like [`list_dialog`], but builds the dialog's content lazily inside the dialog window's own
/// render owner.
///
/// Use this when the dialog content registers window-scoped hooks (`on_key`, `on_key_with`,
/// `current_window`) or should survive window remounts without rendering blank.
pub(crate) fn list_dialog_lazy<E: IntoElement + 'static>(
    label: String,
    cancel: impl Fn() + Copy + 'static,
    build: impl Fn() -> E + 'static,
) -> AnyElement {
    list_dialog_inner(
        label,
        Rc::new(cancel),
        Rc::new(move || build().into_element()),
    )
}

/// Like [`list_dialog_lazy`], but opens a **resizable** standalone OS dialog window (all 4 edges
/// and corners) positioned near `anchor_position` (screen coordinates, falling back to
/// `WindowPosition::ParentCenter`) and retaining full OS title-bar drag movement.
///
/// Pass `None::<Size<Points>>` for `max_size` to leave maximum expansion unconstrained and allow
/// maximizing the dialog window.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resizable_anchored_dialog<E: IntoElement + 'static>(
    label: String,
    default_size: Size<Points>,
    min_size: Size<Points>,
    max_size: impl Into<Option<Size<Points>>>,
    anchor_position: Option<Point<Points>>,
    fallback_placement: DialogPlacement,
    cancel: impl Fn() + Copy + 'static,
    build: impl Fn() -> E + 'static,
) -> AnyElement {
    let max_size: Option<Size<Points>> = max_size.into();
    let cancel: Rc<dyn Fn()> = Rc::new(cancel);
    let build: Rc<dyn Fn() -> AnyElement> = Rc::new(move || build().into_element());
    if !use_native_dialog_window() {
        return dismissible_dialog_inner(label, fallback_placement, cancel, build());
    }

    let win_id = NEXT_DIALOG_WINDOW_ID.with(|next| {
        let id = next.get();
        next.set(id.wrapping_add(1).max(1));
        format!("dialog-{id}")
    });
    let parent_id = current_window().id().to_owned();
    let live = use_context::<crate::shell::CanvasTools>().map(|t| t.live);
    let dismissed = Rc::new(Cell::new(false));
    let dismiss_close = {
        let dismissed = Rc::clone(&dismissed);
        let cancel = Rc::clone(&cancel);
        move || {
            if !dismissed.replace(true) {
                cancel();
            }
        }
    };
    let dismiss_escape = {
        let dismissed = Rc::clone(&dismissed);
        move || {
            if !dismissed.replace(true) {
                cancel();
            }
        }
    };

    let mut attrs = WindowAttributes::default();
    attrs.size_to_content = None;
    attrs.resizable = Some(true);
    attrs.maximizable = Some(max_size.is_none());
    attrs.min_size = Some(Some(min_size));
    attrs.max_size = Some(max_size);

    #[cfg(target_os = "windows")]
    let default_size = {
        let zoom = nsh_platform_windows::ui_zoom().clamp(0.5, 3.0);
        let max_w = max_size.map_or(f32::INFINITY, |m| m.width.0.max(min_size.width.0));
        let max_h = max_size.map_or(f32::INFINITY, |m| m.height.0.max(min_size.height.0));
        size(
            px((default_size.width.0 * zoom).clamp(min_size.width.0, max_w)),
            px((default_size.height.0 * zoom).clamp(min_size.height.0, max_h)),
        )
    };

    let position = anchor_position.map_or(WindowPosition::ParentCenter, WindowPosition::At);

    nsh_core::element::desktop::window()
        .id(win_id)
        .kind(WindowKind::Dialog)
        .parent(parent_id)
        .modal(false)
        .title(label)
        .default_size(default_size)
        .default_position(position)
        .attributes(attrs)
        .on_open_change(move |event: &OpenChange| {
            if !event.open {
                dismiss_close();
            }
        })
        .content(move || {
            let in_fields = KeyOptions {
                when: nsh_core::keymap::When::Always,
                ..KeyOptions::default()
            };
            let dismiss_key = dismiss_escape.clone();
            on_key_with("escape", in_fields, move |_| dismiss_key());
            let mut root = view()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .bg(move || theme().popover)
                .overflow_hidden();
            if let Some(live) = live {
                root = root.direction(move || live.read(crate::l10n::direction));
            }
            root.child(build())
        })
        .into_element()
}

/// Non-generic core of [`list_dialog_lazy`] so all 90+ dialog callers share one compiled
/// standalone OS window / modal fallback implementation instead of monomorphizing it per caller.
fn list_dialog_inner(
    label: String,
    cancel: Rc<dyn Fn()>,
    build: Rc<dyn Fn() -> AnyElement>,
) -> AnyElement {
    if !use_native_dialog_window() {
        return dismissible_dialog_inner(
            label,
            DialogPlacement::Centered { top: px(72.0) },
            cancel,
            build(),
        );
    }

    let win_id = NEXT_DIALOG_WINDOW_ID.with(|next| {
        let id = next.get();
        next.set(id.wrapping_add(1).max(1));
        format!("dialog-{id}")
    });
    let parent_id = current_window().id().to_owned();
    let live = use_context::<crate::shell::CanvasTools>().map(|t| t.live);
    let dismissed = Rc::new(Cell::new(false));
    let dismiss_close = {
        let dismissed = Rc::clone(&dismissed);
        let cancel = Rc::clone(&cancel);
        move || {
            if !dismissed.replace(true) {
                cancel();
            }
        }
    };
    let dismiss_escape = {
        let dismissed = Rc::clone(&dismissed);
        move || {
            if !dismissed.replace(true) {
                cancel();
            }
        }
    };

    let min_size = size(px(MIN_LIST_DIALOG_SIZE.0), px(MIN_LIST_DIALOG_SIZE.1));
    let default_size = size(
        px(DEFAULT_LIST_DIALOG_SIZE.0),
        px(DEFAULT_LIST_DIALOG_SIZE.1),
    );
    #[cfg(target_os = "windows")]
    let default_size = {
        let zoom = nsh_platform_windows::ui_zoom().clamp(0.5, 3.0);
        size(
            px((default_size.width.0 * zoom)
                .clamp(min_size.width.0, MAX_INITIAL_LIST_DIALOG_SIZE.0)),
            px((default_size.height.0 * zoom)
                .clamp(min_size.height.0, MAX_INITIAL_LIST_DIALOG_SIZE.1)),
        )
    };

    let mut attrs = WindowAttributes::default();
    attrs.size_to_content = None;
    attrs.resizable = Some(true);
    attrs.maximizable = Some(true);
    attrs.min_size = Some(Some(min_size));
    attrs.max_size = Some(None);

    nsh_core::element::desktop::window()
        .id(win_id)
        .kind(WindowKind::Dialog)
        .parent(parent_id)
        .modal(false)
        .title(label)
        .default_size(default_size)
        .default_position(WindowPosition::ParentCenter)
        .attributes(attrs)
        .on_open_change(move |event: &OpenChange| {
            if !event.open {
                dismiss_close();
            }
        })
        .content(move || {
            let in_fields = KeyOptions {
                when: nsh_core::keymap::When::Always,
                ..KeyOptions::default()
            };
            let dismiss_key = dismiss_escape.clone();
            on_key_with("escape", in_fields, move |_| dismiss_key());
            let mut root = view()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .bg(move || theme().popover)
                .overflow_hidden();
            if let Some(live) = live {
                root = root.direction(move || live.read(crate::l10n::direction));
            }
            root.child(
                scroll()
                    .flex_1()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(
                        view()
                            .flex_grow(1.0)
                            .flex_shrink_0()
                            .min_w(relative(1.0))
                            .min_h(relative(1.0))
                            .bg(move || theme().popover)
                            .child(build()),
                    ),
            )
        })
        .into_element()
}
