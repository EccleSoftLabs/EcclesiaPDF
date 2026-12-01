//! The find bar over a pane's pages, and the sidebar's Results tab (F.1). The page canvas is a window over the app,
//! so the bar is a row of the document panel above it, not a box drawn over the pages.

use std::sync::OnceLock;

use base64::Engine as _;
use nsh_base::{button, input, theme, toggle};
use nsh_core::prelude::*;

use super::{FindAction, FindState, Hit, Toggle, status};
use crate::commands::{self, CommandId};
use crate::goto::PageState;
use crate::panes::Place;
use crate::settings::Live;
use crate::shell::app_menu::{close_hover_fg, close_hover_red};
use crate::toolbar_icons::{toolbar_icon_size, with_tooltip};

/// The result list shows this many rows at most; the bar's count and F3 still reach every hit.
///
/// shortcut: a capped list instead of a virtualized one; upgrade when NSH's list virtualizes rows.
const LIST_CAP: usize = 500;

/// Bold monochrome SVG icons (`24×24`, `stroke-width="2.6"`) matching the visual weight and size of
/// the mode toolbar icons right above the find bar.
const ARROW_UP_BOLD_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5"/><path d="M6 11l6-6 6 6"/></svg>"##;
const ARROW_DOWN_BOLD_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14"/><path d="M6 13l6 6 6-6"/></svg>"##;
const CLOSE_X_BOLD_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 6.5l11 11"/><path d="M17.5 6.5l-11 11"/></svg>"##;

#[derive(Clone, Copy)]
enum FindIcon {
    Previous,
    Next,
    Close,
}

impl FindIcon {
    fn uri(self) -> String {
        static CACHE: [OnceLock<String>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
        let (slot, bytes) = match self {
            Self::Previous => (0, ARROW_UP_BOLD_SVG),
            Self::Next => (1, ARROW_DOWN_BOLD_SVG),
            Self::Close => (2, CLOSE_X_BOLD_SVG),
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
}

/// Square button box size around a toolbar-sized find icon.
fn find_action_box_size(icon_px: f32) -> f32 {
    (icon_px + 10.0).max(28.0)
}

/// Action label with keyboard shortcut, used for accessibility labels and hover tooltips.
fn action_spoken_label(name_key: &'static str, command: CommandId) -> String {
    let keys = commands::shortcut_label(command);
    if keys.is_empty() {
        t!(name_key)
    } else {
        t!("find.with_keys", name = t!(name_key), keys = keys)
    }
}

/// The bar: the query, its three options, previous, next and close right alongside them, and the match status.
pub(crate) fn find_bar(state: FindState, live: Live) -> impl IntoElement {
    let focused = signal(false);
    let holder = element_ref();
    holder.on_focus_in(move || focused.set(true));
    holder.on_focus_out(move || focused.set(false));
    cleanup(move || focused.set(false));
    // Its own keys, only while it has the keyboard: the pages keep theirs (Escape leaves their modes).
    effect(move || {
        if !focused.get() {
            return;
        }
        on_key("escape", move |_: &str| state.run(FindAction::Close));
        on_key("shift+enter", move |_: &str| {
            state.run(FindAction::Previous)
        });
    });
    let field = input()
        .element_ref(&state.input())
        .value(move || state.query())
        .on_change(move |text: &str| state.set_query(text))
        .on_submit(move |_: &str| state.run(FindAction::Next))
        .placeholder(t!("find.placeholder"))
        .label(t!("find.placeholder"))
        .flex_1()
        .max_w(px(320.0))
        .h(px(30.0))
        .px_3()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || theme().input)
        .focus(|s| s.border_color(move || theme().ring))
        .bg(move || theme().background)
        .text_size(px(13.0))
        .text_color(move || theme().foreground)
        .placeholder_color(move || color(theme().muted_foreground))
        .caret_color(move || color(theme().foreground));
    let toggles = Toggle::ALL.into_iter().fold(
        view().flex_row().items_center().gap(px(2.0)),
        |row, choice| row.child(option_toggle(state, choice)),
    );
    let actions = dynamic(move || {
        let icon_px = toolbar_icon_size(live);
        let box_px = find_action_box_size(icon_px);
        untracked(move || {
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .flex_shrink_0()
                .child(bar_icon_button(
                    "find.previous",
                    FindIcon::Previous,
                    CommandId::Find(FindAction::Previous),
                    box_px,
                    icon_px,
                    move || state.run(FindAction::Previous),
                ))
                .child(bar_icon_button(
                    "find.next",
                    FindIcon::Next,
                    CommandId::Find(FindAction::Next),
                    box_px,
                    icon_px,
                    move || state.run(FindAction::Next),
                ))
                .child(find_close_button(box_px, icon_px, move || {
                    state.run(FindAction::Close)
                }))
                .into_element()
        })
    });
    let found = move || status(&state.query(), state.progress());
    view()
        .element_ref(&holder)
        .label(t!("find.bar"))
        .min_h(px(42.0))
        .py(px(4.0))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2()
        .bg(move || theme().sidebar)
        .border_b_1()
        .border_b_color(move || theme().border)
        .child(field)
        .child(toggles)
        .child(
            view()
                .w(px(1.0))
                .h(px(20.0))
                .flex_shrink_0()
                .bg(move || theme().border),
        )
        .child(actions)
        .child(when(
            move || !found().is_empty(),
            move || {
                text(found)
                    .pl_1()
                    .text_size(px(12.0))
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground)
            },
        ))
}

/// The glyph a toggle shows, the localization key of its short name, and its explanatory hover tooltip key.
fn toggle_face(choice: Toggle) -> (&'static str, &'static str, &'static str) {
    match choice {
        Toggle::Case => ("Aa", "find.match_case", "find.match_case_tooltip"),
        Toggle::Words => ("ab|", "find.whole_word", "find.whole_word_tooltip"),
        Toggle::Marks => ("é", "find.match_accents", "find.match_accents_tooltip"),
    }
}

/// One option: pressed while it is on, with an explanatory hover tooltip.
fn option_toggle(state: FindState, choice: Toggle) -> impl IntoElement {
    let (glyph, name, tooltip_key) = toggle_face(choice);
    let on = move || choice.is_on(state.options());
    let trigger = toggle()
        .pressed(on)
        .accessibility_label(t!(name))
        .on_change(move |pressed: &bool| state.set_toggle(choice, *pressed))
        .cursor(Cursor::Pointer)
        .h(px(30.0))
        .min_w(px(32.0))
        .px(px(7.0))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .border_1()
        .border_color(move || theme().sidebar)
        .hover(|s| s.bg(move || theme().sidebar_accent))
        .pressed_style(|s| {
            s.bg(move || theme().background)
                .border_color(move || theme().primary)
        })
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(
            text(glyph)
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || {
                    if on() {
                        theme().primary
                    } else {
                        theme().foreground
                    }
                }),
        );
    with_tooltip(t!(tooltip_key), trigger)
}

/// Previous or next result: bold vector icon sized to match the toolbar icons, with hover tooltip.
fn bar_icon_button(
    name: &'static str,
    icon: FindIcon,
    command: CommandId,
    box_px: f32,
    icon_px: f32,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    let spoken = action_spoken_label(name, command);
    let trigger = button()
        .accessibility_label(spoken.clone())
        .on_press(press)
        .cursor(Cursor::Pointer)
        .w(px(box_px))
        .h(px(box_px))
        .flex_shrink_0()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().sidebar_accent))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            image(icon.uri())
                .w(px(icon_px))
                .h(px(icon_px))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
                .tint_color(move || theme().foreground)
                .accessibility_elements_hidden(true),
        );
    with_tooltip(spoken, trigger)
}

/// Close find bar button: bold vector `×` sized to match the toolbar icons, turning red on hover.
fn find_close_button(box_px: f32, icon_px: f32, press: impl Fn() + 'static) -> impl IntoElement {
    let hovered = signal(false);
    let spoken = action_spoken_label("find.close", CommandId::Find(FindAction::Close));
    let trigger = button()
        .accessibility_label(spoken.clone())
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .on_press(press)
        .cursor(Cursor::Pointer)
        .w(px(box_px))
        .h(px(box_px))
        .flex_shrink_0()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(close_hover_red))
        .active(|s| s.opacity(0.82))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            image(FindIcon::Close.uri())
                .w(px(icon_px))
                .h(px(icon_px))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
                .tint_color(move || {
                    if hovered.get() {
                        close_hover_fg()
                    } else {
                        theme().foreground
                    }
                })
                .accessibility_elements_hidden(true),
        );
    with_tooltip(spoken, trigger)
}

/// The Results tab: every hit with the words round it, in document order. A press goes to it.
/// The find results (F.1); `elsewhere` shows a hit's page in the other pane (V.9).
pub(crate) fn results_panel(
    state: FindState,
    pages: PageState,
    elsewhere: impl Fn(Place) + Copy + 'static,
) -> impl IntoElement {
    let searching = move || state.is_open() && !state.query().trim().is_empty();
    when(searching, move || {
        let header = move || status(&state.query(), state.progress());
        let shown = move || {
            let mut hits = state.hits();
            hits.truncate(LIST_CAP);
            hits
        };
        let more = move || state.hits().len().saturating_sub(LIST_CAP);
        view()
            .flex_1()
            .child(
                text(header)
                    .px_3()
                    .py_2()
                    .text_size(px(12.0))
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                scroll()
                    .flex_1()
                    .child(view().p_2().pt(px(0.0)).gap(px(2.0)).child(each(
                        shown,
                        |hit: &Hit| (hit.page, hit.nth),
                        move |hit, _| result_row(state, pages, hit, elsewhere),
                    )))
                    .child(when(
                        move || more() > 0,
                        move || {
                            text(move || t!("find.more", n = more()))
                                .px_3()
                                .pb_3()
                                .text_size(px(12.0))
                                .text_color(move || theme().muted_foreground)
                        },
                    )),
            )
    })
    .otherwise(move || {
        crate::shell::empty_message(
            || t!("panel.results"),
            || {
                t!(
                    "find.empty",
                    keys = commands::shortcut_label(CommandId::Find(FindAction::Open))
                )
            },
        )
    })
}

/// One hit: its page's label, and the hit in bold between the words round it.
fn result_row(
    state: FindState,
    pages: PageState,
    hit: ReadSignal<Hit>,
    elsewhere: impl Fn(Place) + Copy + 'static,
) -> impl IntoElement {
    let hit = hit.get_untracked();
    let key = (hit.page, hit.nth);
    let current = move || state.current_key() == Some(key);
    let page = move || pages.label(key.0);
    let spoken = format!("{}{}{}", hit.before, hit.hit, hit.after);
    let target = hit.clone();
    let row = button()
        .accessibility_label(move || {
            Some(SharedString::from(t!(
                "find.row",
                text = spoken.clone(),
                page = page()
            )))
        })
        .on_press(move || state.show(&target))
        .flex_row()
        .items_start()
        .gap_2()
        .px_2()
        .py(px(6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().sidebar_accent))
        .style_when(current, |s| s.bg(move || theme().sidebar_accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(hit.before)
                .flex_1()
                .number_of_lines(2u32)
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground)
                .child(
                    text(hit.hit)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().sidebar_foreground),
                )
                .child(text(hit.after)),
        )
        .child(
            text(page)
                .text_size(px(12.0))
                .tabular_nums()
                .text_color(move || theme().muted_foreground),
        );
    // V.9: the middle button shows the hit's page in the other pane. The button takes only presses, which carry
    // no modifier keys, so the row around it listens.
    view()
        .on_mouse_up(move |event: &MouseEvent| {
            if event.button == Some(MouseButton::Middle) {
                elsewhere(Place {
                    page: key.0,
                    spot: None,
                });
            }
        })
        .child(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_option_toggles_have_distinct_explanatory_tooltip_keys() {
        for choice in Toggle::ALL {
            let (glyph, name_key, tooltip_key) = toggle_face(choice);
            assert!(!glyph.is_empty());
            assert_ne!(name_key, tooltip_key);
            assert!(tooltip_key.starts_with("find."));
            assert!(tooltip_key.ends_with("_tooltip"));
        }
    }

    #[test]
    fn bold_find_icons_encode_valid_svg_data_uris_and_match_toolbar_sizing() {
        for icon in [FindIcon::Previous, FindIcon::Next, FindIcon::Close] {
            let uri = icon.uri();
            assert!(uri.starts_with("data:image/svg+xml;base64,"));
        }
        assert_eq!(find_action_box_size(24.0), 34.0);
        assert_eq!(find_action_box_size(14.0), 28.0);
        assert_eq!(find_action_box_size(32.0), 42.0);
    }
}
