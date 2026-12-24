//! Page labels and go to page (plan R.6), the view: the reader's page in the title bar ("iv (4 of 210)"), which opens
//! the go-to box, and the box itself. The model (`ecclesia_features::read::goto`) finds the page; the page canvas
//! reports the pages and the page shown, and jumps.

use ecclesia_features::read::goto::Pages;
use nsh_base::{button, input, theme};
use nsh_core::JsonValue;
use nsh_core::element::SharedString;
use nsh_core::element::desktop::current_window;
use nsh_core::prelude::*;

use crate::list_dialog::{
    DialogPlacement, card, list_dialog, resizable_anchored_dialog, use_native_dialog_window,
};

/// Default width of the Go to Page dialog (30 % narrower than the previous 400 px box).
const GOTO_DIALOG_WIDTH: f32 = 280.0;
/// Default height of the Go to Page dialog.
const GOTO_DIALOG_HEIGHT: f32 = 116.0;
/// Minimum resizable width of the Go to Page dialog.
const GOTO_DIALOG_MIN_WIDTH: f32 = 210.0;
/// Minimum resizable height of the Go to Page dialog.
const GOTO_DIALOG_MIN_HEIGHT: f32 = 96.0;

/// Computes the screen-coordinate anchor point for the Go to Page dialog near the top-right
/// `"1 of n"` page indicator button (with safe clamping inside the parent window).
fn goto_anchor_position() -> Option<Point<Points>> {
    let bounds = current_window().state()?.content_bounds;
    let right_inset = 152.0_f32;
    let x = (bounds.origin.x.0 + bounds.size.width.0 - GOTO_DIALOG_WIDTH - right_inset)
        .max(bounds.origin.x.0 + 16.0);
    let y = bounds.origin.y.0 + 44.0;
    Some(point(px(x), px(y)))
}

/// Compact storage for per-page dimensions reported by the page canvas: stays O(1) (16 bytes)
/// for uniform or 100k-1M page documents instead of allocating millions of `(f32, f32)` entries.
#[derive(Debug, Clone, PartialEq, Default)]
enum PageSizes {
    #[default]
    Empty,
    Uniform((f32, f32), usize),
    PerPage(Vec<(f32, f32)>),
}

impl PageSizes {
    fn get(&self, index: usize) -> (f32, f32) {
        match self {
            Self::Empty => (0.0, 0.0),
            Self::Uniform(size, count) => {
                if index < *count {
                    *size
                } else {
                    (0.0, 0.0)
                }
            }
            Self::PerPage(vec) => vec.get(index).copied().unwrap_or_default(),
        }
    }

    fn heights(&self) -> Vec<f32> {
        match self {
            Self::Empty => Vec::new(),
            Self::Uniform((_, height), count) => vec![*height; *count],
            Self::PerPage(vec) => vec.iter().map(|(_, height)| *height).collect(),
        }
    }
}

/// What the canvas reported: the document's pages, the reader's page, and live zoom percentage.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageState {
    pages: Signal<Pages>,
    current: Signal<usize>,
    /// Each page's size as laid out, in points (for the thumbnails' frames).
    sizes: Signal<PageSizes>,
    /// Live effective zoom percentage (`100.0` = 100 %), updated immediately from canvas `"view"` events.
    zoom_percent: Signal<f32>,
}

impl PageState {
    pub(crate) fn new() -> Self {
        Self {
            pages: signal(Pages::default()),
            current: signal(0),
            sizes: signal(PageSizes::Empty),
            zoom_percent: signal(100.0),
        }
    }

    /// Takes the canvas's `pages`, `page`, and `view` events.
    pub(crate) fn on_canvas_event(self, event: &NativeEvent) {
        match &*event.name {
            "pages" => {
                let count = event.data.get("count").and_then(JsonValue::as_u64);
                let count = count.and_then(|count| usize::try_from(count).ok());
                let page_count = count.unwrap_or(0);
                let labels = event.data.get("labels").and_then(JsonValue::as_array);
                let labels = labels.map(|labels| {
                    let label = |value: &JsonValue| value.as_str().unwrap_or_default().to_owned();
                    labels.iter().map(label).collect()
                });
                let sizes = if let Some(arr) = event.data.get("sizes").and_then(JsonValue::as_array)
                {
                    if arr.is_empty() {
                        PageSizes::Empty
                    } else {
                        PageSizes::PerPage(arr.iter().map(size_of).collect())
                    }
                } else if page_count > 0
                    && let Some(def) = event.data.get("defaultSize")
                    && !def.is_null()
                {
                    PageSizes::Uniform(size_of(def), page_count)
                } else {
                    PageSizes::Empty
                };
                self.sizes.set(sizes);
                self.pages.set(Pages::new(page_count, labels));
                self.current.set(0);
                if page_count == 0 {
                    self.zoom_percent.set(100.0);
                }
            }
            "page" => {
                let index = event.data.get("index").and_then(JsonValue::as_u64);
                if let Some(index) = index.and_then(|index| usize::try_from(index).ok()) {
                    self.current.set(index);
                }
            }
            "view" => {
                let pct = event
                    .data
                    .get("effectiveZoom")
                    .and_then(JsonValue::as_f64)
                    .or_else(|| {
                        event
                            .data
                            .get("zoom")
                            .and_then(JsonValue::as_f64)
                            .map(|z| z * 100.0)
                    });
                if let Some(pct) = pct.filter(|v| v.is_finite() && *v > 0.0) {
                    let clamped = pct.clamp(8.0, f64::from(MAX_CUSTOM_ZOOM_PCT)) as f32;
                    if (untracked(|| self.zoom_percent.get()) - clamped).abs() > 0.05 {
                        self.zoom_percent.set(clamped);
                    }
                }
            }
            _ => {}
        }
    }

    /// Live effective zoom percentage for the toolbar zoom box (tracked).
    pub(crate) fn zoom_percent(self) -> f32 {
        self.zoom_percent.get()
    }

    /// Updates the displayed zoom percentage immediately when the user enters a custom value.
    pub(crate) fn set_zoom_percent_preview(self, percent: f32) {
        if percent.is_finite() && percent > 0.0 {
            self.zoom_percent
                .set(percent.clamp(MIN_CUSTOM_ZOOM_PCT, MAX_CUSTOM_ZOOM_PCT));
        }
    }

    /// How many pages the document has.
    pub(crate) fn count(self) -> usize {
        self.pages.with(Pages::count)
    }

    /// The reader's page.
    pub(crate) fn current(self) -> usize {
        self.current.get()
    }

    /// Page `index`'s label ("iv", or its number).
    pub(crate) fn label(self, index: usize) -> String {
        self.pages.with(|pages| pages.label(index))
    }

    /// Page `index`'s size in points, or zero while it isn't reported.
    pub(crate) fn size(self, index: usize) -> (f32, f32) {
        self.sizes.with(|sizes| sizes.get(index))
    }

    /// Every page's height as laid out, in points, untracked (V.8: how far through the document a place is).
    pub(crate) fn heights(self) -> Vec<f32> {
        self.sizes.with_untracked(PageSizes::heights)
    }

    /// Whether a document with pages is shown.
    fn has_pages(self) -> bool {
        self.pages.with(|pages| pages.count() > 0)
    }

    /// The reader's page formatted per `format`: e.g. `"iv (4 of 210)"` / `"4 of 210"` or `"iv (4/210)"` / `"4/210"`.
    fn status_formatted(self, format: PageNumberFormat) -> String {
        self.pages
            .with(|pages| describe_with_format(pages, self.current.get(), format))
    }

    /// Page `index` as the reader reads it.
    pub(crate) fn describe(self, index: usize) -> String {
        self.pages
            .with(|pages| describe_with_format(pages, index, PageNumberFormat::Of))
    }
}

/// A `[width, height]` the canvas reported; zero for anything else.
fn size_of(value: &JsonValue) -> (f32, f32) {
    let number = |at: usize| {
        value
            .get(at)
            .and_then(JsonValue::as_f64)
            .filter(|v| v.is_finite())
            .map_or(0.0, |v| v.clamp(0.0, f64::from(f32::MAX)) as f32)
    };
    (number(0), number(1))
}

/// Display format for the top-bar page indicator (`"1 of n"` default, or `"1/n"`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum PageNumberFormat {
    /// Localized `"1 of n"` (or `"45 (57 of 141)"` when the page has a distinct label).
    #[default]
    Of,
    /// Compact slash `"1/n"` (or `"45 (57/141)"` when the page has a distinct label).
    Slash,
}

impl PageNumberFormat {
    /// All selectable formats in Settings display order.
    pub(crate) const ALL: [Self; 2] = [Self::Of, Self::Slash];

    /// Parses a persisted setting string into a [`PageNumberFormat`], defaulting to [`Self::Of`].
    pub(crate) fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("slash") || v.eq_ignore_ascii_case("1/n") => {
                Self::Slash
            }
            _ => Self::Of,
        }
    }

    /// Reads the configured format from `settings`.
    pub(crate) fn from_settings(settings: &crate::settings::Settings) -> Self {
        Self::parse(settings.text(PAGE_NUMBER_FORMAT))
    }

    /// Persisted setting id (`None` for the default [`Self::Of`]).
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::Of => None,
            Self::Slash => Some("slash"),
        }
    }

    /// Localization key for this format option in Settings.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Of => "settings.page_number_format.of",
            Self::Slash => "settings.page_number_format.slash",
        }
    }
}

/// Page `index` of `pages`, formatted with `format`.
fn describe_with_format(pages: &Pages, index: usize, format: PageNumberFormat) -> String {
    let (number, count) = (index.saturating_add(1), pages.count());
    match (pages.label_is_number(index), format) {
        (true, PageNumberFormat::Of) => t!("page.status", number = number, count = count),
        (true, PageNumberFormat::Slash) => t!("page.status_slash", number = number, count = count),
        (false, PageNumberFormat::Of) => {
            let label = pages.label(index);
            t!(
                "page.status_labelled",
                label = label,
                number = number,
                count = count
            )
        }
        (false, PageNumberFormat::Slash) => {
            let label = pages.label(index);
            t!(
                "page.status_labelled_slash",
                label = label,
                number = number,
                count = count
            )
        }
    }
}

/// Page `index` of `pages`, as the reader reads it.
fn describe(pages: &Pages, index: usize) -> String {
    describe_with_format(pages, index, PageNumberFormat::Of)
}

/// `page_number_format` in `settings.toml`: `"of"` (absent/default, `"1 of n"`) or `"slash"` (`"1/n"`).
pub(crate) const PAGE_NUMBER_FORMAT: &str = "page_number_format";
/// `page_number_font_size` in `settings.toml`: font size (px) of the title-bar page indicator (`10.0..=20.0`, default `14.0`).
pub(crate) const PAGE_NUMBER_FONT_SIZE: &str = "page_number_font_size";
/// Default font size (px) for the title-bar page number box.
pub(crate) const DEFAULT_PAGE_NUMBER_FONT_SIZE: f32 = 14.0;
/// Minimum allowed font size (px) for the title-bar page number box.
pub(crate) const MIN_PAGE_NUMBER_FONT_SIZE: f32 = 10.0;
/// Maximum allowed font size (px) for the title-bar page number box.
pub(crate) const MAX_PAGE_NUMBER_FONT_SIZE: f32 = 20.0;

fn clamp_page_number_font_size(raw: Option<f64>) -> f32 {
    match raw {
        Some(value) if value.is_finite() => value.clamp(
            f64::from(MIN_PAGE_NUMBER_FONT_SIZE),
            f64::from(MAX_PAGE_NUMBER_FONT_SIZE),
        ) as f32,
        _ => DEFAULT_PAGE_NUMBER_FONT_SIZE,
    }
}

fn page_number_font_size_in(settings: &crate::settings::Settings) -> f32 {
    clamp_page_number_font_size(settings.number(PAGE_NUMBER_FONT_SIZE))
}

/// Reads the live font size (px) for the title-bar page number box (`10.0..=20.0`, default `14.0`).
fn page_number_font_size(live: crate::settings::Live) -> f32 {
    live.read(page_number_font_size_in)
}

/// Reads the live top-bar page numbering format (`1 of n` or `1/n`).
fn page_number_format(live: crate::settings::Live) -> PageNumberFormat {
    live.read(PageNumberFormat::from_settings)
}

/// The reader's page in the title bar; pressing it opens the go-to box. Shown only while a document has pages.
pub(crate) fn page_button(
    state: PageState,
    live: crate::settings::Live,
    open: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    when(
        move || state.has_pages(),
        move || {
            let status = move || state.status_formatted(page_number_format(live));
            let accessible_status = move || state.status_formatted(PageNumberFormat::Of);
            // Presses on the button must not drag the window.
            view().window_drag(false).child(
                button()
                    .accessibility_label(move || {
                        Some(SharedString::from(t!(
                            "page.button",
                            status = accessible_status()
                        )))
                    })
                    .on_press(open)
                    .min_h(px(26.0))
                    .px(px(10.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || theme().muted_foreground)
                    .bg(move || theme().secondary)
                    .items_center()
                    .justify_center()
                    .hover(|s| {
                        s.bg(move || theme().sidebar_accent)
                            .border_color(move || theme().foreground)
                    })
                    .active(|s| s.opacity(0.7))
                    .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                    .child(
                        text(status)
                            .text_size(move || px(page_number_font_size(live)))
                            .font_weight(FontWeight::MEDIUM)
                            .tabular_nums()
                            .text_color(move || theme().foreground),
                    ),
            )
        },
    )
}

/// The go-to box (Ctrl+G): a page number or label, checked as it is typed; Enter goes, Escape closes. `go` gets the
/// page's index.
pub(crate) fn goto_dialog(
    open: Signal<bool>,
    state: PageState,
    go: impl Fn(usize) + Copy + 'static,
) -> impl IntoElement {
    let typed = signal(String::new());
    let close = move || open.set(false);
    let target = move || typed.with(|input| state.pages.with(|pages| pages.find(input)));
    let feedback = move || {
        typed.with(|input| {
            state.pages.with(|pages| match pages.find(input) {
                _ if input.trim().is_empty() => Feedback::Hint(t!("goto.hint")),
                Some(index) => Feedback::Target(t!("goto.target", page = describe(pages, index))),
                None => Feedback::Missing(t!("goto.missing", input = input.trim())),
            })
        })
    };
    let anchor = goto_anchor_position();
    resizable_anchored_dialog(
        t!("goto.title"),
        size(px(GOTO_DIALOG_WIDTH), px(GOTO_DIALOG_HEIGHT)),
        size(px(GOTO_DIALOG_MIN_WIDTH), px(GOTO_DIALOG_MIN_HEIGHT)),
        size(px(640.0), px(360.0)),
        anchor,
        DialogPlacement::TopRight {
            top: px(44.0),
            right: px(152.0),
        },
        close,
        move || {
            let field = view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_h(px(44.0))
                .px_3()
                .border_b_1()
                .border_b_color(move || theme().border)
                .child(
                    input()
                        .value(move || typed.get())
                        .on_change(move |text: &str| typed.set(text.to_owned()))
                        .on_submit(move |_: &str| {
                            if let Some(index) = target() {
                                close();
                                go(index);
                            }
                        })
                        .placeholder(t!("goto.placeholder"))
                        .label(t!("goto.title"))
                        .auto_focus(true)
                        .flex_1()
                        .min_w(px(64.0))
                        .text_size(px(15.0))
                        .text_color(move || theme().popover_foreground)
                        .placeholder_color(move || color(theme().muted_foreground))
                        .caret_color(move || color(theme().popover_foreground)),
                )
                .child(
                    text(move || t!("goto.of", count = state.pages.with(Pages::count)))
                        .flex_shrink_0()
                        .text_size(px(12.5))
                        .tabular_nums()
                        .text_color(move || theme().muted_foreground),
                );
            let message = text(move || feedback().text())
                .px_3()
                .py_2()
                .text_size(px(12.0))
                .text_color(move || match feedback() {
                    Feedback::Missing(_) => theme().destructive,
                    Feedback::Hint(_) | Feedback::Target(_) => theme().muted_foreground,
                });
            let body = card(
                view()
                    .flex_1()
                    .size_full()
                    .flex_col()
                    .child(field)
                    .child(message),
            );
            if use_native_dialog_window() {
                body.flex_1().size_full()
            } else {
                body.w(px(GOTO_DIALOG_WIDTH))
            }
        },
    )
}

/// The line under the go-to field.
#[derive(Debug, Clone, PartialEq)]
enum Feedback {
    /// Nothing typed: how to use the box.
    Hint(String),
    /// Where Enter goes.
    Target(String),
    /// No page by that name: Enter does nothing.
    Missing(String),
}

impl Feedback {
    fn text(self) -> String {
        match self {
            Self::Hint(text) | Self::Target(text) | Self::Missing(text) => text,
        }
    }
}

/// Minimum allowed custom zoom percentage.
const MIN_CUSTOM_ZOOM_PCT: f32 = 10.0;

/// Maximum allowed custom zoom percentage.
const MAX_CUSTOM_ZOOM_PCT: f32 = 6400.0;

/// Quick preset zoom percentages shown inside [`custom_zoom_dialog`].
const ZOOM_PRESETS: [f32; 7] = [50.0, 75.0, 100.0, 125.0, 150.0, 200.0, 300.0];

/// Parses a custom zoom percentage (e.g. `"125"` or `"125%"`) within `10.0..=6400.0`.
pub(crate) fn parse_zoom_percent(raw: &str) -> Option<f32> {
    let trimmed = raw.trim().trim_end_matches('%').trim();
    if trimmed.is_empty() {
        return None;
    }
    let value: f32 = trimmed.parse().ok()?;
    (value.is_finite() && (MIN_CUSTOM_ZOOM_PCT..=MAX_CUSTOM_ZOOM_PCT).contains(&value))
        .then_some(value)
}

/// Formats a zoom percentage without trailing `.0` for whole numbers.
pub(crate) fn format_zoom_percent(percent: f32) -> String {
    if percent.fract().abs() < 0.01 {
        format!("{percent:.0}")
    } else {
        format!("{percent:.1}")
    }
}

/// Formats a live zoom percentage for the compact toolbar box (e.g. `"100%"`, `"125%"`).
pub(crate) fn format_zoom_badge(percent: f32) -> String {
    let safe = if percent.is_finite() { percent } else { 100.0 };
    let rounded = safe.round().clamp(8.0, MAX_CUSTOM_ZOOM_PCT) as u32;
    format!("{rounded}%")
}

/// The custom zoom dialog (`Ctrl+Y`): enter a zoom percentage (`10–6400%`) or pick a quick preset;
/// Enter applies and closes, Escape closes.
pub(crate) fn custom_zoom_dialog(
    open: Signal<bool>,
    apply: impl Fn(f32) + Copy + 'static,
) -> impl IntoElement {
    let typed = signal(String::new());
    let close = move || open.set(false);
    let parsed = move || typed.with(|raw| parse_zoom_percent(raw));
    let feedback = move || {
        typed.with(|raw| {
            if raw.trim().is_empty() {
                Feedback::Hint(t!("zoom.custom.hint"))
            } else if let Some(pct) = parse_zoom_percent(raw) {
                Feedback::Target(t!("zoom.custom.target", percent = format_zoom_percent(pct)))
            } else {
                Feedback::Missing(t!("zoom.custom.invalid"))
            }
        })
    };
    let field = view()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(48.0))
        .px_4()
        .border_b_1()
        .border_b_color(move || theme().border)
        .child(
            input()
                .value(move || typed.get())
                .on_change(move |text: &str| typed.set(text.to_owned()))
                .on_submit(move |_: &str| {
                    if let Some(pct) = parsed() {
                        close();
                        apply(pct);
                    }
                })
                .placeholder(t!("zoom.custom.placeholder"))
                .label(t!("zoom.custom.title"))
                .auto_focus(true)
                .flex_1()
                .text_size(px(16.0))
                .text_color(move || theme().popover_foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().popover_foreground)),
        )
        .child(
            text("%")
                .text_size(px(14.0))
                .text_color(move || theme().muted_foreground),
        );
    let mut presets = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .px_4()
        .pt_3()
        .pb_1();
    for preset in ZOOM_PRESETS {
        let label = format!("{preset:.0}%");
        presets = presets.child(
            button()
                .accessibility_label(label.clone())
                .on_press(move || {
                    close();
                    apply(preset);
                })
                .h(px(28.0))
                .px_2p5()
                .rounded(px(6.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().secondary)
                .items_center()
                .justify_center()
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                .child(
                    text(label)
                        .text_size(px(12.0))
                        .tabular_nums()
                        .text_color(move || theme().secondary_foreground),
                ),
        );
    }
    let message = text(move || feedback().text())
        .px_4()
        .py_2()
        .text_size(px(12.0))
        .text_color(move || match feedback() {
            Feedback::Missing(_) => theme().destructive,
            Feedback::Hint(_) | Feedback::Target(_) => theme().muted_foreground,
        });
    list_dialog(
        t!("zoom.custom.title"),
        close,
        card(view().child(field).child(presets).child(message)).w(px(420.0)),
    )
}

/// The rename file dialog (`F2`): pre-filled with the active document's file name; Enter renames
/// the file on disk and updates the tab, Escape closes.
pub(crate) fn rename_dialog(open: Signal<bool>, tabs: crate::tabs::TabState) -> impl IntoElement {
    let initial = untracked(|| tabs.shown_name()).unwrap_or_default();
    let typed = signal(initial);
    let error = signal(None::<String>);
    let close = move || open.set(false);
    let field = view()
        .flex_row()
        .items_center()
        .gap_3()
        .h(px(48.0))
        .px_4()
        .border_b_1()
        .border_b_color(move || theme().border)
        .child(
            input()
                .value(move || typed.get())
                .on_change(move |text: &str| {
                    typed.set(text.to_owned());
                    if untracked(|| error.with(Option::is_some)) {
                        error.set(None);
                    }
                })
                .on_submit(move |_: &str| {
                    let candidate = untracked(|| typed.get());
                    let trimmed = candidate.trim();
                    if trimmed.is_empty() {
                        error.set(Some(t!("rename.empty")));
                        return;
                    }
                    match tabs.rename_shown_file(trimmed) {
                        Ok(_) => close(),
                        Err(message) => error.set(Some(message)),
                    }
                })
                .placeholder(t!("rename.placeholder"))
                .label(t!("rename.title"))
                .auto_focus(true)
                .flex_1()
                .text_size(px(15.0))
                .text_color(move || theme().popover_foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().popover_foreground)),
        );
    let message = text(move || error.get().unwrap_or_else(|| t!("rename.hint")))
        .px_4()
        .py_2()
        .text_size(px(12.0))
        .text_color(move || {
            if error.with(Option::is_some) {
                theme().destructive
            } else {
                theme().muted_foreground
            }
        });
    list_dialog(
        t!("rename.title"),
        close,
        card(view().child(field).child(message)).w(px(440.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_zoom_parser_validates_range_and_percent_suffix() {
        assert_eq!(parse_zoom_percent("125"), Some(125.0));
        assert_eq!(parse_zoom_percent(" 125% "), Some(125.0));
        assert_eq!(parse_zoom_percent("10"), Some(10.0));
        assert_eq!(parse_zoom_percent("6400%"), Some(6400.0));
        assert_eq!(parse_zoom_percent("9.9"), None);
        assert_eq!(parse_zoom_percent("6401"), None);
        assert_eq!(parse_zoom_percent(""), None);
        assert_eq!(parse_zoom_percent("abc"), None);
        assert_eq!(parse_zoom_percent("NaN"), None);
    }

    #[test]
    fn page_number_font_size_defaults_to_14_and_clamps_to_range() {
        let mut settings = crate::settings::Settings::default();
        assert_eq!(page_number_font_size_in(&settings), 14.0);
        assert_eq!(DEFAULT_PAGE_NUMBER_FONT_SIZE, 14.0);

        settings.set_number(PAGE_NUMBER_FONT_SIZE, Some(6.0));
        assert_eq!(
            page_number_font_size_in(&settings),
            MIN_PAGE_NUMBER_FONT_SIZE
        );

        settings.set_number(PAGE_NUMBER_FONT_SIZE, Some(10.0));
        assert_eq!(page_number_font_size_in(&settings), 10.0);

        settings.set_number(PAGE_NUMBER_FONT_SIZE, Some(16.5));
        assert_eq!(page_number_font_size_in(&settings), 16.5);

        settings.set_number(PAGE_NUMBER_FONT_SIZE, Some(20.0));
        assert_eq!(page_number_font_size_in(&settings), 20.0);

        settings.set_number(PAGE_NUMBER_FONT_SIZE, Some(36.0));
        assert_eq!(
            page_number_font_size_in(&settings),
            MAX_PAGE_NUMBER_FONT_SIZE
        );

        assert_eq!(
            clamp_page_number_font_size(Some(f64::NAN)),
            DEFAULT_PAGE_NUMBER_FONT_SIZE
        );
        assert_eq!(
            clamp_page_number_font_size(Some(f64::INFINITY)),
            DEFAULT_PAGE_NUMBER_FONT_SIZE
        );
        assert_eq!(
            clamp_page_number_font_size(Some(1e300)),
            MAX_PAGE_NUMBER_FONT_SIZE
        );
        assert_eq!(
            clamp_page_number_font_size(Some(-1e300)),
            MIN_PAGE_NUMBER_FONT_SIZE
        );
    }

    #[test]
    fn page_number_format_parses_and_round_trips_settings() {
        let mut settings = crate::settings::Settings::default();
        assert_eq!(
            PageNumberFormat::from_settings(&settings),
            PageNumberFormat::Of
        );
        assert_eq!(PageNumberFormat::Of.setting_value(), None);
        assert_eq!(PageNumberFormat::Slash.setting_value(), Some("slash"));
        assert_eq!(
            PageNumberFormat::parse(Some("slash")),
            PageNumberFormat::Slash
        );
        assert_eq!(
            PageNumberFormat::parse(Some("Slash")),
            PageNumberFormat::Slash
        );
        assert_eq!(
            PageNumberFormat::parse(Some("  SLASH  ")),
            PageNumberFormat::Slash
        );
        assert_eq!(
            PageNumberFormat::parse(Some("1/n")),
            PageNumberFormat::Slash
        );
        assert_eq!(
            PageNumberFormat::parse(Some("1/N")),
            PageNumberFormat::Slash
        );
        assert_eq!(PageNumberFormat::parse(Some("of")), PageNumberFormat::Of);
        assert_eq!(PageNumberFormat::parse(None), PageNumberFormat::Of);
        assert_eq!(
            crate::l10n::english_text(PageNumberFormat::Of.label_key()),
            "1 of n"
        );
        assert_eq!(
            crate::l10n::english_text(PageNumberFormat::Slash.label_key()),
            "1/n"
        );
        assert_eq!(
            crate::l10n::english_text("page.status_slash"),
            "%{number}/%{count}"
        );
        assert_eq!(
            crate::l10n::english_text("page.status_labelled_slash"),
            "%{label} (%{number}/%{count})"
        );

        settings.set_text(PAGE_NUMBER_FORMAT, PageNumberFormat::Slash.setting_value());
        assert_eq!(
            PageNumberFormat::from_settings(&settings),
            PageNumberFormat::Slash
        );
        settings.set_text(PAGE_NUMBER_FORMAT, PageNumberFormat::Of.setting_value());
        assert_eq!(
            PageNumberFormat::from_settings(&settings),
            PageNumberFormat::Of
        );
    }

    #[test]
    fn describe_with_format_handles_numeric_and_custom_page_labels() {
        #[nsh_core::prelude::component]
        fn Probe() -> impl IntoElement {
            nsh_core::i18n::set_locale(nsh_core::platform::Locale::parse("en"));

            let plain = Pages::new(141, None);
            assert_eq!(
                describe_with_format(&plain, 56, PageNumberFormat::Of),
                "57 of 141"
            );
            assert_eq!(
                describe_with_format(&plain, 56, PageNumberFormat::Slash),
                "57/141"
            );

            let mut labels: Vec<String> = (1..=141).map(|n| n.to_string()).collect();
            labels[56] = "45".to_owned();
            let labelled = Pages::new(141, Some(labels));
            assert_eq!(
                describe_with_format(&labelled, 56, PageNumberFormat::Of),
                "45 (57 of 141)"
            );
            assert_eq!(
                describe_with_format(&labelled, 56, PageNumberFormat::Slash),
                "45 (57/141)"
            );
            assert_eq!(
                describe_with_format(&labelled, 0, PageNumberFormat::Of),
                "1 of 141"
            );
            assert_eq!(
                describe_with_format(&labelled, 0, PageNumberFormat::Slash),
                "1/141"
            );
            nsh_core::element::view()
        }

        let root = nsh_core::element::Root::of::<Probe>().translations(crate::l10n::translations());
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport =
            nsh_core::geometry::size(nsh_core::geometry::px(200.0), nsh_core::geometry::px(100.0));
        let _app = nsh_testing::Headless::start(config).expect("headless runtime starts");
    }
}
