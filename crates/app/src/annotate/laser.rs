//! Enhanced optical laser pointer settings persistence, canvas prop serialization, and shared
//! interactive controls for the Write-mode Atelier popout, Present-mode floating HUD, and
//! Settings window.

use std::rc::Rc;

use ecclesia_features::annotate::colors::hex;
use ecclesia_features::present::LaserMode;
use nsh_base::{PopoverEvent, SliderValue, button, input, popover, slider, theme, toggle};
use nsh_core::JsonValue;
use nsh_core::prelude::*;

use super::pen_icons::{PenIconLength, PenIconStyle, laser_icon_element};
use super::selection_popup::{picker_icon_glyph, selected_picker_icon};
use crate::bookmarks::caption;
use crate::color_picker_ui::{FullPickerConfig, hsla_from_rgb24, nsh_full_picker, rgb24_from_hsla};
use crate::scroll_bar::popup_scroll;
use crate::settings::{Live, Settings};
use crate::settings_window::{SLIDER_RANGE, SLIDER_THUMB, SLIDER_TRACK};
use crate::shell::app_menu::dropdown_arrow;
use crate::toolbar_icons::with_tooltip;

/// `settings.toml` key storing the optical laser pointer mode (`"solid"` default when omitted,
/// `"hollow"`, or `"dot"`).
pub(crate) const LASER_MODE: &str = "laser_mode";

/// `settings.toml` key storing the optical laser pointer color as `#rrggbb` (`"#f44336"` default
/// when omitted).
pub(crate) const LASER_COLOR: &str = "laser_color";

/// `settings.toml` key storing the optical laser pointer diameter at 96 DPI in pixels (`0.1..=32.0`,
/// default `8.0`).
pub(crate) const LASER_WIDTH_PX: &str = "laser_width_px";

/// `settings.toml` key storing the post-lift disappearance delay in seconds (`0.1..=120.0`,
/// default `2.0`).
pub(crate) const LASER_DISAPPEAR_SECS: &str = "laser_disappear_secs";

/// Default optical laser color (`#f44336`, luminous red).
pub(crate) const DEFAULT_LASER_COLOR_RGB: u32 = 0xf4_4336;

/// Default optical laser beam and cursor diameter in logical pixels at 96 DPI.
pub(crate) const DEFAULT_LASER_WIDTH_PX: f64 = 8.0;

/// Minimum optical laser diameter in logical pixels at 96 DPI.
pub(crate) const MIN_LASER_WIDTH_PX: f64 = 0.1;

/// Maximum optical laser diameter in logical pixels at 96 DPI.
pub(crate) const MAX_LASER_WIDTH_PX: f64 = 32.0;

/// Default post-lift disappearance delay in seconds.
pub(crate) const DEFAULT_LASER_DISAPPEAR_SECS: f64 = 2.0;

/// Minimum post-lift disappearance delay in seconds.
pub(crate) const MIN_LASER_DISAPPEAR_SECS: f64 = 0.1;

/// Maximum post-lift disappearance delay in seconds.
pub(crate) const MAX_LASER_DISAPPEAR_SECS: f64 = 120.0;

/// Tolerance used to omit persisted numeric keys when they match their defaults.
const DEFAULT_EPS: f64 = 1e-4;

/// Width in logical pixels of the anchored optical laser customization popover.
const LASER_POPOVER_WIDTH: f32 = 316.0;

/// Maximum scrollable height in logical pixels of the laser customization popover.
const LASER_POPOVER_MAX_H: f32 = 560.0;

/// Curated 6-color high-contrast optical laser preset palette.
pub(crate) const LASER_PRESET_COLORS: [(u32, &str); 6] = [
    (0xf4_4336, "laser.color.red"),
    (0xff_c107, "laser.color.amber"),
    (0x4c_af50, "laser.color.green"),
    (0x21_96f3, "laser.color.blue"),
    (0x9c_27b0, "laser.color.purple"),
    (0xff_ffff, "laser.color.white"),
];

/// Localization key naming `mode` in full form (`Solid line`, `Hollow line`, `Single dot`).
#[must_use]
pub(crate) const fn laser_mode_label_key(mode: LaserMode) -> &'static str {
    match mode {
        LaserMode::Solid => "laser.mode.solid",
        LaserMode::Hollow => "laser.mode.hollow",
        LaserMode::Dot => "laser.mode.dot",
    }
}

/// Compact localization key naming `mode` inside the floating Present-mode HUD pill.
#[must_use]
pub(crate) const fn laser_mode_short_key(mode: LaserMode) -> &'static str {
    match mode {
        LaserMode::Solid => "laser.mode.solid_short",
        LaserMode::Hollow => "laser.mode.hollow_short",
        LaserMode::Dot => "laser.mode.dot_short",
    }
}

/// Parses a `#rrggbb` color string into `0xRRGGBB`.
#[must_use]
fn parse_hex_color(raw: &str) -> Option<u32> {
    let digits = raw.trim().strip_prefix('#').filter(|s| s.len() == 6)?;
    u32::from_str_radix(digits, 16).ok()
}

/// Rounds a finite number to at most two decimal places, normalizing `-0.0` to `0.0`.
#[must_use]
fn round_2dp(value: f64) -> f64 {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Formats a laser numeric value (`px` or `s`) with up to two decimals and no trailing zeroes.
#[must_use]
pub(crate) fn format_laser_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    let normalized = round_2dp(value);
    let formatted = format!("{normalized:.2}");
    formatted
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

/// Parses a user-entered laser width or disappearance duration string (accepting optional trailing
/// `px`, `s`, `sec`, or `secs` units), clamping finite positive values into `[min, max]`.
#[must_use]
pub(crate) fn parse_laser_number(raw: &str, min: f64, max: f64) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let numeric = lower
        .strip_suffix("secs")
        .or_else(|| lower.strip_suffix("sec"))
        .or_else(|| lower.strip_suffix("px"))
        .or_else(|| lower.strip_suffix('s'))
        .unwrap_or(&lower)
        .trim();
    let parsed: f64 = numeric.parse().ok()?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return None;
    }
    Some(round_2dp(parsed.clamp(min, max)).clamp(min, max))
}

/// Reads the persisted [`LaserMode`] from `settings`, defaulting to [`LaserMode::Solid`].
#[must_use]
pub(crate) fn laser_mode_from_settings(settings: &Settings) -> LaserMode {
    settings
        .text(LASER_MODE)
        .and_then(LaserMode::parse)
        .unwrap_or_default()
}

/// Reads the persisted laser RGB color (`0xRRGGBB`) from `settings`, defaulting to `#f44336`.
#[must_use]
pub(crate) fn laser_color_from_settings(settings: &Settings) -> u32 {
    settings
        .text(LASER_COLOR)
        .and_then(parse_hex_color)
        .unwrap_or(DEFAULT_LASER_COLOR_RGB)
}

/// Reads the clamped optical laser diameter (`0.1..=32.0` px) from `settings`.
#[must_use]
pub(crate) fn laser_width_px_from_settings(settings: &Settings) -> f64 {
    settings
        .number(LASER_WIDTH_PX)
        .filter(|v| v.is_finite())
        .unwrap_or(DEFAULT_LASER_WIDTH_PX)
        .clamp(MIN_LASER_WIDTH_PX, MAX_LASER_WIDTH_PX)
}

/// Reads the clamped post-lift disappearance delay (`0.1..=120.0` s) from `settings`.
#[must_use]
pub(crate) fn laser_disappear_secs_from_settings(settings: &Settings) -> f64 {
    settings
        .number(LASER_DISAPPEAR_SECS)
        .filter(|v| v.is_finite())
        .unwrap_or(DEFAULT_LASER_DISAPPEAR_SECS)
        .clamp(MIN_LASER_DISAPPEAR_SECS, MAX_LASER_DISAPPEAR_SECS)
}

/// Persists `mode` into `settings`, omitting the key when matching the default (`Solid`).
fn apply_laser_mode(settings: &mut Settings, mode: LaserMode) {
    let val = (mode != LaserMode::Solid).then_some(mode.name());
    settings.set_text(LASER_MODE, val);
}

/// Persists `rgb` (`0xRRGGBB`) into `settings`, omitting the key when matching default `#f44336`.
fn apply_laser_color(settings: &mut Settings, rgb: u32) {
    let masked = rgb & 0x00ff_ffff;
    if masked == DEFAULT_LASER_COLOR_RGB {
        settings.set_text(LASER_COLOR, None);
    } else {
        let formatted = format!("#{masked:06x}");
        settings.set_text(LASER_COLOR, Some(&formatted));
    }
}

/// Persists `width_px` clamped to `0.1..=32.0` into `settings`, omitting default `8.0`.
fn apply_laser_width_px(settings: &mut Settings, width_px: f64) {
    let clamped = if width_px.is_finite() {
        round_2dp(width_px.clamp(MIN_LASER_WIDTH_PX, MAX_LASER_WIDTH_PX))
            .clamp(MIN_LASER_WIDTH_PX, MAX_LASER_WIDTH_PX)
    } else {
        DEFAULT_LASER_WIDTH_PX
    };
    let val = ((clamped - DEFAULT_LASER_WIDTH_PX).abs() >= DEFAULT_EPS).then_some(clamped);
    settings.set_number(LASER_WIDTH_PX, val);
}

/// Persists `secs` clamped to `0.1..=120.0` into `settings`, omitting default `2.0`.
fn apply_laser_disappear_secs(settings: &mut Settings, secs: f64) {
    let clamped = if secs.is_finite() {
        round_2dp(secs.clamp(MIN_LASER_DISAPPEAR_SECS, MAX_LASER_DISAPPEAR_SECS))
            .clamp(MIN_LASER_DISAPPEAR_SECS, MAX_LASER_DISAPPEAR_SECS)
    } else {
        DEFAULT_LASER_DISAPPEAR_SECS
    };
    let val = ((clamped - DEFAULT_LASER_DISAPPEAR_SECS).abs() >= DEFAULT_EPS).then_some(clamped);
    settings.set_number(LASER_DISAPPEAR_SECS, val);
}

/// Resets all persisted optical laser keys back to their built-in defaults.
fn apply_reset_laser_defaults(settings: &mut Settings) {
    settings.set_text(LASER_MODE, None);
    settings.set_text(LASER_COLOR, None);
    settings.set_number(LASER_WIDTH_PX, None);
    settings.set_number(LASER_DISAPPEAR_SECS, None);
}

/// Reactively reads the active [`LaserMode`] from `live` settings.
#[must_use]
pub(crate) fn laser_mode(live: Live) -> LaserMode {
    live.read(laser_mode_from_settings)
}

/// Reactively reads the active laser RGB color (`0xRRGGBB`) from `live` settings.
#[must_use]
pub(crate) fn laser_color(live: Live) -> u32 {
    live.read(laser_color_from_settings)
}

/// Reactively reads the clamped optical laser width (`0.1..=32.0` px) from `live` settings.
#[must_use]
pub(crate) fn laser_width_px(live: Live) -> f64 {
    live.read(laser_width_px_from_settings)
}

/// Reactively reads the clamped disappearance delay (`0.1..=120.0` s) from `live` settings.
#[must_use]
pub(crate) fn laser_disappear_secs(live: Live) -> f64 {
    live.read(laser_disappear_secs_from_settings)
}

/// Updates `laser_mode` in `live` settings.
pub(crate) fn set_laser_mode(live: Live, mode: LaserMode) {
    live.change(|settings| apply_laser_mode(settings, mode));
}

/// Updates `laser_color` in `live` settings.
pub(crate) fn set_laser_color(live: Live, rgb: u32) {
    live.change(|settings| apply_laser_color(settings, rgb));
}

/// Updates `laser_width_px` in `live` settings.
pub(crate) fn set_laser_width_px(live: Live, width_px: f64) {
    live.change(|settings| apply_laser_width_px(settings, width_px));
}

/// Updates `laser_disappear_secs` in `live` settings.
pub(crate) fn set_laser_disappear_secs(live: Live, secs: f64) {
    live.change(|settings| apply_laser_disappear_secs(settings, secs));
}

/// Resets all optical laser pointer settings to defaults.
pub(crate) fn reset_laser_defaults(live: Live) {
    live.change(apply_reset_laser_defaults);
}

/// Serializes the `laserConfig` canvas prop from `settings`.
#[must_use]
pub(crate) fn laser_config_prop_from_settings(settings: &Settings) -> JsonValue {
    let mode = laser_mode_from_settings(settings);
    let color = laser_color_from_settings(settings);
    let width_px = laser_width_px_from_settings(settings);
    let disappear_secs = laser_disappear_secs_from_settings(settings);
    serde_json::json!({
        "mode": mode.name(),
        "color": format!("#{color:06x}"),
        "widthPx": width_px,
        "disappearAfterSecs": disappear_secs,
    })
}

/// Reactive `laserConfig` canvas prop wired to `PageCanvas` for both Write and Present modes.
#[must_use]
pub(crate) fn laser_config_prop(live: Live) -> JsonValue {
    live.read(laser_config_prop_from_settings)
}

/// Computes an intuitive `-`/`+` step size for laser beam width (`0.1..=32.0` px).
fn width_step_for(current: f64, direction: f64) -> f64 {
    let ascending = direction > 0.0;
    if (ascending && current < 1.0) || (!ascending && current <= 1.0) {
        0.1
    } else if (ascending && current < 4.0) || (!ascending && current <= 4.0) {
        0.5
    } else {
        1.0
    }
}

/// Computes an intuitive `-`/`+` step size for post-lift disappearance delay (`0.1..=120.0` s).
fn disappear_step_for(current: f64, direction: f64) -> f64 {
    let ascending = direction > 0.0;
    if (ascending && current < 1.0) || (!ascending && current <= 1.0) {
        0.1
    } else if (ascending && current < 5.0) || (!ascending && current <= 5.0) {
        0.5
    } else if (ascending && current < 20.0) || (!ascending && current <= 20.0) {
        1.0
    } else {
        5.0
    }
}

/// Configuration for [`laser_numeric_slider_control`]: directly editable numeric text input flanked
/// by `-`/`+` stepper buttons and synced live with a slider.
struct NumericSliderSpec {
    /// Optional row label key shown on the left above the slider (`None` inside Settings rows).
    row_label_key: Option<&'static str>,
    /// Accessibility label key describing the value.
    a11y_label_key: &'static str,
    /// Unit suffix localization key (`settings.unit.px` or `settings.unit.seconds`).
    unit_key: &'static str,
    min: f64,
    max: f64,
    slider_step: f64,
    step_fn: fn(f64, f64) -> f64,
}

/// Builds a directly editable numeric input flanked by `-` / `+` steppers and synced bidirectionally
/// with a live slider. Typing commits on Enter or focus blur, `-`/`+` step cleanly, and dragging
/// the slider updates live settings immediately.
fn laser_numeric_slider_control(
    spec: NumericSliderSpec,
    read_val: impl Fn() -> f64 + Copy + 'static,
    write_val: impl Fn(f64) + Copy + 'static,
) -> View {
    let min = spec.min;
    let max = spec.max;
    let step_fn = spec.step_fn;
    let draft = signal(format_laser_number(untracked(read_val)));
    let focused = signal(false);
    let dragging: Signal<Option<f64>> = signal(None);
    let input_ref = element_ref();

    let displayed = move || dragging.get().unwrap_or_else(read_val);

    effect(move || {
        let current = displayed();
        if !focused.get() {
            let formatted = format_laser_number(current);
            if untracked(|| draft.get()) != formatted {
                draft.set(formatted);
            }
        }
    });

    let apply = move |val: f64| {
        let clamped = round_2dp(val.clamp(min, max)).clamp(min, max);
        write_val(clamped);
        draft.set(format_laser_number(clamped));
    };

    let commit = move || {
        let raw = untracked(|| draft.get());
        if let Some(parsed) = parse_laser_number(&raw, min, max) {
            apply(parsed);
        } else {
            draft.set(format_laser_number(untracked(read_val)));
        }
    };

    input_ref.on_focus_in(move || focused.set(true));
    input_ref.on_focus_out(move || {
        focused.set(false);
        commit();
    });

    let step_by = move |dir: f64| {
        let base = parse_laser_number(&untracked(|| draft.get()), min, max)
            .unwrap_or_else(|| untracked(read_val));
        let delta = dir * step_fn(base, dir);
        apply(base + delta);
    };

    let a11y_label = spec.a11y_label_key;
    let unit_key = spec.unit_key;

    let stepper_input = view()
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
                .accessibility_label(move || {
                    Some(SharedString::from(t!(
                        "settings.number.decrease",
                        name = t!(a11y_label)
                    )))
                })
                .on_press(move || step_by(-1.0))
                .cursor(Cursor::Pointer)
                .w(px(24.0))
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
                .on_change(move |raw: &str| draft.set(raw.to_owned()))
                .on_submit(move |_: &str| commit())
                .label(t!(a11y_label))
                .text_color(move || theme().foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().foreground))
                .text_size(px(12.5))
                .tabular_nums()
                .w(px(54.0))
                .px(px(6.0)),
        )
        .child(
            text(move || t!(unit_key))
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground)
                .pr(px(5.0)),
        )
        .child(
            button()
                .accessibility_label(move || {
                    Some(SharedString::from(t!(
                        "settings.number.increase",
                        name = t!(a11y_label)
                    )))
                })
                .on_press(move || step_by(1.0))
                .cursor(Cursor::Pointer)
                .w(px(24.0))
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
        );

    let header_row = match spec.row_label_key {
        Some(label_key) => view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                text(move || t!(label_key))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().popover_foreground),
            )
            .child(stepper_input),
        None => view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_end()
            .child(stepper_input),
    };

    let synced_slider = slider()
        .value(move || Some(SliderValue::Single(displayed())))
        .min(min)
        .max(max)
        .step(spec.slider_step)
        .accessibility_label(t!(a11y_label))
        .on_change(move |value: &SliderValue| {
            let next = round_2dp(value.start().clamp(min, max)).clamp(min, max);
            dragging.set(Some(next));
            write_val(next);
        })
        .on_change_end(move |value: &SliderValue| {
            let next = round_2dp(value.start().clamp(min, max)).clamp(min, max);
            dragging.set(None);
            write_val(next);
        })
        .w_full()
        .h(px(20.0))
        .justify_center()
        .track_class(SLIDER_TRACK)
        .range_class(SLIDER_RANGE)
        .thumb_class(SLIDER_THUMB);

    view()
        .w_full()
        .gap(px(5.0))
        .child(header_row)
        .child(synced_slider)
}

/// Whether [`laser_width_control`] or [`laser_disappear_control`] renders its own inline row
/// heading above the slider (`Labeled` in popovers; `Bare` inside Settings rows that supply their
/// own left-column title).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaserControlHeader {
    /// Show the localized label on the left of the editable numeric stepper.
    Labeled,
    /// Omit the duplicate row label because the enclosing Settings card row provides one.
    Bare,
}

/// Editable numeric input + `-`/`+` steppers + synced live slider for laser Width (`0.1..=32.0 px`).
#[must_use]
pub(crate) fn laser_width_control(live: Live, header: LaserControlHeader) -> View {
    laser_numeric_slider_control(
        NumericSliderSpec {
            row_label_key: (header == LaserControlHeader::Labeled).then_some("laser.width"),
            a11y_label_key: "laser.width",
            unit_key: "settings.unit.px",
            min: MIN_LASER_WIDTH_PX,
            max: MAX_LASER_WIDTH_PX,
            slider_step: 0.1,
            step_fn: width_step_for,
        },
        move || laser_width_px(live),
        move |val| set_laser_width_px(live, val),
    )
}

/// Editable numeric input + `-`/`+` steppers + synced live slider for laser Disappear after
/// (`0.1..=120.0 s`).
#[must_use]
pub(crate) fn laser_disappear_control(live: Live, header: LaserControlHeader) -> View {
    laser_numeric_slider_control(
        NumericSliderSpec {
            row_label_key: (header == LaserControlHeader::Labeled)
                .then_some("laser.disappear_after"),
            a11y_label_key: "laser.disappear_after",
            unit_key: "settings.unit.seconds",
            min: MIN_LASER_DISAPPEAR_SECS,
            max: MAX_LASER_DISAPPEAR_SECS,
            slider_step: 0.1,
            step_fn: disappear_step_for,
        },
        move || laser_disappear_secs(live),
        move |val| set_laser_disappear_secs(live, val),
    )
}

/// 3-way segmented mode selector (`Solid line`, `Hollow line`, `Single dot`).
#[must_use]
pub(crate) fn laser_mode_selector(live: Live) -> View {
    let active_mode = move || laser_mode(live);
    LaserMode::ALL.into_iter().fold(
        view()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .p(px(3.0))
            .rounded(px(8.0))
            .bg(move || theme().muted)
            .border_1()
            .border_color(move || theme().border),
        |row, mode| {
            let label_key = laser_mode_label_key(mode);
            let selected = computed(move || active_mode() == mode);
            row.child(
                toggle()
                    .pressed(move || selected.get())
                    .accessibility_label(move || Some(SharedString::from(t!(label_key))))
                    .on_change(move |_: &bool| set_laser_mode(live, mode))
                    .cursor(Cursor::Pointer)
                    .flex_1()
                    .h(px(28.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .items_center()
                    .justify_center()
                    .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                    .hover(|s| s.bg(move || theme().accent))
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(
                        text(move || t!(label_key))
                            .number_of_lines(1u32)
                            .text_size(px(11.5))
                            .style_when(
                                move || selected.get(),
                                |s| s.font_weight(FontWeight::SEMIBOLD),
                            )
                            .text_color(move || {
                                if selected.get() {
                                    theme().foreground
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                    ),
            )
        },
    )
}

/// Row of 6 curated optical laser preset color swatches (`#f44336`, `#ffc107`, `#4caf50`,
/// `#2196f3`, `#9c27b0`, `#ffffff`) with active selection ring and localized tooltips.
#[must_use]
pub(crate) fn laser_preset_swatch_row(live: Live, swatch_px: f32, gap_px: f32) -> View {
    LASER_PRESET_COLORS.into_iter().fold(
        view().flex_row().items_center().gap(px(gap_px)),
        |row, (swatch_rgb, name_key)| {
            let selected = computed(move || laser_color(live) == swatch_rgb);
            let tip = format!("{} ({})", t!(name_key), hex(swatch_rgb));
            let btn = toggle()
                .pressed(move || selected.get())
                .accessibility_label(tip.clone())
                .on_change(move |_: &bool| set_laser_color(live, swatch_rgb))
                .cursor(Cursor::Pointer)
                .w(px(swatch_px))
                .h(px(swatch_px))
                .rounded_full()
                .bg(Hsla::from(rgb(swatch_rgb)))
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
}

/// Settings-row color control combining the 6 preset swatches with an anchored custom HSV picker.
#[must_use]
pub(crate) fn laser_color_settings_control(live: Live) -> View {
    let custom_open = signal(false);
    let current_rgb = move || laser_color(live);

    let custom_trigger = button()
        .selected(move || custom_open.get())
        .accessibility_label(t!("favorites.custom_color_picker"))
        .cursor(Cursor::Pointer)
        .h(px(30.0))
        .px_2()
        .rounded(px(7.0))
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .border_1()
        .border_color(move || {
            if custom_open.get() {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if custom_open.get() {
                theme().accent
            } else {
                theme().background
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            view()
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || AdaptiveColor::from(Hsla::from(rgb(current_rgb())))),
        )
        .child(
            text(move || hex(current_rgb()))
                .text_size(px(11.5))
                .tabular_nums()
                .text_color(move || theme().foreground),
        )
        .child(dropdown_arrow());

    let picker_pop = popover()
        .open(move || Some(custom_open.get()))
        .on_open_change(move |ev: &PopoverEvent| {
            if let &PopoverEvent::OpenChange(next, _) = ev {
                custom_open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(custom_trigger)
        .child(
            view()
                .w(px(276.0))
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(move || theme().popover)
                .border_1()
                .border_color(move || theme().border)
                .shadow_lg()
                .child(nsh_full_picker(
                    FullPickerConfig {
                        area_height: 124.0,
                        show_alpha: false,
                    },
                    move || hsla_from_rgb24(current_rgb(), 1.0),
                    move |chosen| set_laser_color(live, rgb24_from_hsla(chosen)),
                    || view().into_element(),
                )),
        );

    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(laser_preset_swatch_row(live, 24.0, 6.0))
        .child(picker_pop)
}

/// Anchored optical laser customization popover card shared by the Write-mode Atelier laser slot
/// and the Present-mode floating HUD options trigger.
#[must_use]
pub(crate) fn laser_popover_card(live: Live, on_turn_off: Option<Rc<dyn Fn()>>) -> View {
    let custom_picker_open = signal(false);
    let current_rgb = move || laser_color(live);

    let preview_key = computed(move || (laser_color(live), PenIconStyle::from_live(live)));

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
            let (rgb_val, style) = preview_key.get();
            laser_icon_element(style, rgb_val, PenIconLength::Full, 24.0, 38.0)
        }));

    let header = view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(live_preview)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text(move || t!("laser.popover_title"))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().popover_foreground),
                )
                .child(
                    text(move || {
                        let mode_str = t!(laser_mode_label_key(laser_mode(live)));
                        let w_str = format_laser_number(laser_width_px(live));
                        let s_str = format_laser_number(laser_disappear_secs(live));
                        format!(
                            "{mode_str} | {w_str} {} | {s_str} {}",
                            t!("settings.unit.px"),
                            t!("settings.unit.seconds")
                        )
                    })
                    .text_size(px(11.0))
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                ),
        );

    let swatches_row = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .child(laser_preset_swatch_row(live, 28.0, 10.0));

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
                .bg(move || AdaptiveColor::from(Hsla::from(rgb(current_rgb())))),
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
            text(move || hex(current_rgb()))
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
                    move || hsla_from_rgb24(current_rgb(), 1.0),
                    move |chosen| set_laser_color(live, rgb24_from_hsla(chosen)),
                    || view().into_element(),
                ))
        },
    );

    let reset_btn = button()
        .accessibility_label(t!("laser.reset_defaults"))
        .on_press(move || reset_laser_defaults(live))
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
            text(move || t!("toolbar.reset"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        );

    let mut footer = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(reset_btn);

    if let Some(turn_off) = on_turn_off {
        footer = footer.child(
            button()
                .accessibility_label(t!("laser.turn_off"))
                .on_press(move || turn_off())
                .cursor(Cursor::Pointer)
                .h(px(28.0))
                .px_2()
                .rounded(px(6.0))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(move || theme().muted))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(
                    text(move || t!("laser.turn_off"))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().destructive),
                ),
        );
    }

    let body = view()
        .w_full()
        .p(px(12.0))
        .gap(px(10.0))
        .child(header)
        .child(
            view()
                .gap(px(5.0))
                .child(caption("laser.mode"))
                .child(laser_mode_selector(live)),
        )
        .child(laser_width_control(live, LaserControlHeader::Labeled))
        .child(
            view()
                .gap(px(6.0))
                .child(caption("laser.color"))
                .child(swatches_row)
                .child(custom_color_row)
                .child(custom_picker_panel),
        )
        .child(
            view()
                .gap(px(4.0))
                .child(laser_disappear_control(live, LaserControlHeader::Labeled))
                .child(
                    text(move || t!("laser.disappear_note"))
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(view().h(px(1.0)).w_full().bg(move || theme().border))
        .child(footer);

    view()
        .w(px(LASER_POPOVER_WIDTH))
        .rounded(px(12.0))
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_lg()
        .overflow_hidden()
        .child(popup_scroll(body).max_h(px(LASER_POPOVER_MAX_H)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laser_settings_defaults_clamping_and_toml_omission() {
        let mut cfg = Settings::default();
        assert_eq!(laser_mode_from_settings(&cfg), LaserMode::Solid);
        assert_eq!(laser_color_from_settings(&cfg), DEFAULT_LASER_COLOR_RGB);
        assert!((laser_width_px_from_settings(&cfg) - DEFAULT_LASER_WIDTH_PX).abs() < f64::EPSILON);
        assert!(
            (laser_disappear_secs_from_settings(&cfg) - DEFAULT_LASER_DISAPPEAR_SECS).abs()
                < f64::EPSILON
        );
        assert_eq!(
            laser_config_prop_from_settings(&cfg),
            serde_json::json!({
                "mode": "solid",
                "color": "#f44336",
                "widthPx": 8.0,
                "disappearAfterSecs": 2.0,
            })
        );

        apply_laser_mode(&mut cfg, LaserMode::Hollow);
        apply_laser_color(&mut cfg, 0x21_96f3);
        apply_laser_width_px(&mut cfg, 0.01);
        apply_laser_disappear_secs(&mut cfg, 999.0);
        assert_eq!(cfg.text(LASER_MODE), Some("hollow"));
        assert_eq!(cfg.text(LASER_COLOR), Some("#2196f3"));
        assert_eq!(laser_width_px_from_settings(&cfg), MIN_LASER_WIDTH_PX);
        assert_eq!(
            laser_disappear_secs_from_settings(&cfg),
            MAX_LASER_DISAPPEAR_SECS
        );
        assert_eq!(
            laser_config_prop_from_settings(&cfg),
            serde_json::json!({
                "mode": "hollow",
                "color": "#2196f3",
                "widthPx": 0.1,
                "disappearAfterSecs": 120.0,
            })
        );

        apply_laser_mode(&mut cfg, LaserMode::Dot);
        apply_laser_width_px(&mut cfg, 99.0);
        apply_laser_disappear_secs(&mut cfg, 0.01);
        assert_eq!(laser_mode_from_settings(&cfg), LaserMode::Dot);
        assert_eq!(laser_width_px_from_settings(&cfg), MAX_LASER_WIDTH_PX);
        assert_eq!(
            laser_disappear_secs_from_settings(&cfg),
            MIN_LASER_DISAPPEAR_SECS
        );

        // Non-finite numbers fall back to defaults and omit the TOML key.
        apply_laser_width_px(&mut cfg, f64::NAN);
        apply_laser_disappear_secs(&mut cfg, f64::INFINITY);
        assert_eq!(cfg.number(LASER_WIDTH_PX), None);
        assert_eq!(cfg.number(LASER_DISAPPEAR_SECS), None);

        // Reset removes all four TOML keys cleanly.
        apply_reset_laser_defaults(&mut cfg);
        assert_eq!(cfg.text(LASER_MODE), None);
        assert_eq!(cfg.text(LASER_COLOR), None);
        assert_eq!(cfg.number(LASER_WIDTH_PX), None);
        assert_eq!(cfg.number(LASER_DISAPPEAR_SECS), None);
    }

    #[test]
    fn parse_laser_number_accepts_decimals_units_and_clamps_ranges() {
        assert_eq!(parse_laser_number("12.5", 0.1, 32.0), Some(12.5));
        assert_eq!(parse_laser_number("4", 0.1, 32.0), Some(4.0));
        assert_eq!(parse_laser_number(" 18.25 px ", 0.1, 32.0), Some(18.25));
        assert_eq!(parse_laser_number("0.01", 0.1, 32.0), Some(0.1));
        assert_eq!(parse_laser_number("50", 0.1, 32.0), Some(32.0));

        assert_eq!(parse_laser_number("3.5s", 0.1, 120.0), Some(3.5));
        assert_eq!(parse_laser_number("45 sec", 0.1, 120.0), Some(45.0));
        assert_eq!(parse_laser_number("300", 0.1, 120.0), Some(120.0));

        for invalid in ["", "   ", "abc", "0", "-4.5", "NaN", "inf", "px", "s"] {
            assert_eq!(
                parse_laser_number(invalid, 0.1, 120.0),
                None,
                "expected invalid input {invalid:?} to return None"
            );
        }

        assert_eq!(format_laser_number(8.0), "8");
        assert_eq!(format_laser_number(12.5), "12.5");
        assert_eq!(format_laser_number(0.1), "0.1");
        assert_eq!(format_laser_number(2.25), "2.25");
        assert_eq!(format_laser_number(-0.0), "0");
    }
}
