//! Shared NSH Full Color Picker (Option B): 2D saturation/brightness [`color_area`], rainbow Hue
//! [`color_slider`], optional Alpha/Opacity [`color_slider`], `HEX / RGB / HSL / HSB` mode tabs
//! with live [`color_swatch`] preview and [`color_field`] inputs, plus an optional footer slot for
//! preset swatches.
//!
//! NSH's [`color_picker`] primitives are headless (no built-in track height or thumb dimensions),
//! so centralizing their styling here ensures every color selector in EcclesiaPDF renders a crisp,
//! full-spectrum rainbow hue bar, visible thumbs, and consistent multi-space inputs.

use nsh_base::{
    ColorChannel, ColorFormat, ColorPickerEvent, ColorSpace, button, color_area, color_field,
    color_picker, color_slider, color_swatch, theme,
};
use nsh_core::color::{rgb, white};
use nsh_core::element::AdaptiveColor;
use nsh_core::prelude::*;

/// Input mode tabs shown in the NSH Full Picker (Option B).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpaceTab {
    Hex,
    Rgb,
    Hsl,
    Hsb,
}

impl SpaceTab {
    const ALL: [Self; 4] = [Self::Hex, Self::Rgb, Self::Hsl, Self::Hsb];

    const fn label(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::Hsl => "HSL",
            Self::Hsb => "HSB",
        }
    }
}

/// Visual options for [`nsh_full_picker`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct FullPickerConfig {
    /// Height of the 2D saturation × brightness area in DIPs.
    pub area_height: f32,
    /// Whether to include the Alpha / Opacity slider and percentage readout.
    pub show_alpha: bool,
}

impl Default for FullPickerConfig {
    fn default() -> Self {
        Self {
            area_height: 136.0,
            show_alpha: false,
        }
    }
}

/// Converts a 24-bit `0xRRGGBB` value and alpha (`0.0..=1.0`) to [`Hsla`].
pub(crate) fn hsla_from_rgb24(rgb24: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(rgb24 & 0x00FF_FFFF)).alpha(alpha.clamp(0.0, 1.0))
}

/// Converts an [`Hsla`] value to a packed 24-bit `0xRRGGBB` integer.
pub(crate) fn rgb24_from_hsla(color: Hsla) -> u32 {
    let rgba = Rgba::from(color);
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (ch(rgba.r) << 16) | (ch(rgba.g) << 8) | ch(rgba.b)
}

/// Formats an [`Hsla`] value as lowercase `#rrggbb`.
pub(crate) fn hex_from_hsla(color: Hsla) -> String {
    format!("#{:06x}", rgb24_from_hsla(color))
}

/// Renders the shared NSH Full Color Picker (Option B):
/// - Styled 2D `ColorArea` (saturation × brightness) with a live circular thumb
/// - Styled rainbow Hue `ColorSlider` with a live circular thumb
/// - Optional Alpha/Opacity `ColorSlider` with checkerboard backdrop
/// - `HEX / RGB / HSL / HSB` mode tabs + live preview `ColorSwatch` + `ColorField` inputs
/// - Optional `extra` footer placed inside the `ColorPicker` context (so `color_swatch()` presets
///   automatically update the picker on click).
pub(crate) fn nsh_full_picker<F>(
    config: FullPickerConfig,
    value: impl Fn() -> Hsla + Copy + 'static,
    on_change: impl Fn(Hsla) + Copy + 'static,
    extra: F,
) -> impl IntoElement
where
    F: FnOnce() -> AnyElement,
{
    let active_tab = signal(SpaceTab::Hex);
    let show_alpha = config.show_alpha;

    let tabs = SpaceTab::ALL.into_iter().fold(
        view()
            .flex_row()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(8.0))
            .bg(move || theme().muted)
            .border_1()
            .border_color(move || theme().border),
        |row, tab| {
            let selected = move || active_tab.get() == tab;
            row.child(
                button()
                    .accessibility_label(tab.label())
                    .on_press(move || active_tab.set(tab))
                    .flex_1()
                    .h(px(24.0))
                    .px_2()
                    .rounded(px(6.0))
                    .items_center()
                    .justify_center()
                    .style_when(selected, |s| s.bg(move || theme().background))
                    .hover(|s| s.bg(move || theme().accent))
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(
                        text(tab.label())
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                if selected() {
                                    theme().foreground
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                    ),
            )
        },
    );

    let fields = dynamic(move || {
        let preview = color_swatch()
            .accessibility_label(t!("annotation_colors.hex"))
            .size(px(30.0))
            .flex_shrink_0()
            .rounded(px(7.0))
            .border_1()
            .border_color(move || theme().border)
            .checkerboard_color(Some(Hsla::from(rgb(0x888888)).alpha(0.35)))
            .checkerboard_size(px(4.0));

        let mut row = view().flex_row().items_end().gap(px(6.0)).child(preview);

        match active_tab.get() {
            SpaceTab::Hex => {
                row = row.child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(field_caption("HEX"))
                        .child(
                            color_field()
                                .format(ColorFormat::Hex)
                                .accessibility_label(t!("annotation_colors.hex"))
                                .w_full()
                                .h(px(30.0))
                                .px_2()
                                .rounded(px(7.0))
                                .border_1()
                                .border_color(move || theme().input)
                                .bg(move || theme().background)
                                .text_size(px(12.5))
                                .text_color(move || theme().foreground),
                        ),
                );
                if show_alpha {
                    row = row.child(
                        view()
                            .h(px(30.0))
                            .px(px(4.0))
                            .items_center()
                            .justify_center()
                            .child(
                                text(move || {
                                    let pct = (value().a.clamp(0.0, 1.0) * 100.0).round();
                                    t!("annotation_colors.percent", value = pct.to_string())
                                })
                                .text_size(px(12.0))
                                .tabular_nums()
                                .text_color(move || theme().muted_foreground),
                            ),
                    );
                }
            }
            SpaceTab::Rgb => {
                row = row
                    .child(channel_input("R", ColorSpace::Rgb, ColorChannel::Red))
                    .child(channel_input("G", ColorSpace::Rgb, ColorChannel::Green))
                    .child(channel_input("B", ColorSpace::Rgb, ColorChannel::Blue));
                if show_alpha {
                    row = row.child(channel_input("A%", ColorSpace::Rgb, ColorChannel::Alpha));
                }
            }
            SpaceTab::Hsl => {
                row = row
                    .child(channel_input("H", ColorSpace::Hsl, ColorChannel::Hue))
                    .child(channel_input(
                        "S",
                        ColorSpace::Hsl,
                        ColorChannel::Saturation,
                    ))
                    .child(channel_input("L", ColorSpace::Hsl, ColorChannel::Lightness));
                if show_alpha {
                    row = row.child(channel_input("A%", ColorSpace::Hsl, ColorChannel::Alpha));
                }
            }
            SpaceTab::Hsb => {
                row = row
                    .child(channel_input("H", ColorSpace::Hsb, ColorChannel::Hue))
                    .child(channel_input(
                        "S",
                        ColorSpace::Hsb,
                        ColorChannel::Saturation,
                    ))
                    .child(channel_input(
                        "B",
                        ColorSpace::Hsb,
                        ColorChannel::Brightness,
                    ));
                if show_alpha {
                    row = row.child(channel_input("A%", ColorSpace::Hsb, ColorChannel::Alpha));
                }
            }
        }
        row
    });

    let mut content = view()
        .w_full()
        .gap_2p5()
        .child(
            color_area()
                .accessibility_label(t!("annotation_colors.area"))
                .w_full()
                .h(px(config.area_height))
                .panel_style(|s| {
                    s.rounded(px(8.0))
                        .border_1()
                        .border_color(AdaptiveColor::from(Hsla::from(rgb(0x888888)).alpha(0.3)))
                })
                .thumb_style(|s| {
                    s.size(px(16.0))
                        .rounded_full()
                        .border_2()
                        .border_color(AdaptiveColor::from(white()))
                        .shadow_sm()
                })
                .fill_thumb(true),
        )
        .child(styled_slider(
            ColorChannel::Hue,
            "annotation_colors.hue",
            false,
        ));

    if show_alpha {
        content = content.child(styled_slider(
            ColorChannel::Alpha,
            "annotation_colors.opacity",
            true,
        ));
    }

    content = content.child(tabs).child(fields).child(extra());

    color_picker()
        .value(move || Some(value()))
        .on_change(move |event: &ColorPickerEvent| {
            if let ColorPickerEvent::Change(next, _) = event {
                on_change(*next);
            }
        })
        .child(content)
}

/// Styled NSH [`color_slider`] with a visible 12 DIP rounded track and 18 DIP white-ringed thumb.
fn styled_slider(
    channel: ColorChannel,
    label_key: &'static str,
    checkerboard: bool,
) -> impl IntoElement {
    let slider = color_slider()
        .color_space(ColorSpace::Hsb)
        .channel(channel)
        .accessibility_label(t!(label_key))
        .w_full()
        .h(px(22.0))
        .px(px(9.0))
        .justify_center()
        .track_style(|s| {
            s.w_full()
                .h(px(12.0))
                .rounded_full()
                .border_1()
                .border_color(AdaptiveColor::from(Hsla::from(rgb(0x888888)).alpha(0.3)))
        })
        .thumb_style(|s| {
            s.size(px(18.0))
                .rounded_full()
                .border_2()
                .border_color(AdaptiveColor::from(white()))
                .shadow_sm()
        })
        .fill_thumb(true);
    if checkerboard {
        slider
            .checkerboard_color(Some(Hsla::from(rgb(0x888888)).alpha(0.35)))
            .checkerboard_size(px(4.0))
    } else {
        slider
    }
}

fn field_caption(label: &'static str) -> impl IntoElement {
    text(label)
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().muted_foreground)
}

fn channel_input(
    label: &'static str,
    space: ColorSpace,
    channel: ColorChannel,
) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(2.0))
        .child(field_caption(label))
        .child(
            color_field()
                .color_space(space)
                .channel(Some(channel))
                .accessibility_label(label)
                .w_full()
                .h(px(30.0))
                .px(px(6.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(move || theme().input)
                .bg(move || theme().background)
                .text_size(px(12.0))
                .text_color(move || theme().foreground),
        )
}
