//! Live theme bridge between Ecclesia PDF's 23 built-in theme families and `nsh-ui` components.
//!
//! Calls [`provide_ecclesia_nsh_ui_theme`] inside the root shell and every standalone desktop
//! window (`SettingsWindow`, `UpdateWindow`, and the What's New window) so `nsh-ui` controls
//! (`button`, `badge`, `spinner`, `progress`, `separator`, etc.) reactively match the active
//! theme family, light or dark appearance, and high-contrast palette without restarting.

use nsh_core::color::Rgba;
use nsh_core::element::AdaptiveColor;
use nsh_ui::{ScopeTokens, ThemeAppearance};

/// Luminance threshold separating dark backgrounds (`< 0.45`) from light backgrounds (`>= 0.45`).
const DARK_LUMINANCE_THRESHOLD: f32 = 0.45;

/// Default foreground color drawn over destructive surfaces when a theme does not set an explicit
/// `destructive-foreground` token.
const DEFAULT_DESTRUCTIVE_FOREGROUND: &str = "#ffffff";

/// Provides a reactive `nsh-ui` theme scope driven by Ecclesia PDF's active `nsh_base::theme()`.
///
/// Any `nsh-ui` component rendered inside the current component or standalone window subtree
/// automatically follows theme family changes, light/dark toggles, and high-contrast updates.
pub(crate) fn provide_ecclesia_nsh_ui_theme() {
    let _ = nsh_ui::provide_theme_scope_with(
        move || scope_tokens_from_theme(&nsh_base::theme()),
        move || Some(current_nsh_ui_appearance(&nsh_base::theme())),
    );
}

/// Resolves `colour` to `[r, g, b]` bytes using the active NSH runtime appearance when available,
/// falling back to the light-appearance value during standalone unit tests without a running host.
fn resolved_rgb(colour: AdaptiveColor) -> [u8; 3] {
    if nsh_core::prelude::try_os().is_some() {
        crate::theme::rgb(colour)
    } else {
        let Rgba { r, g, b, .. } = colour.light.to_rgb();
        [r, g, b].map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8)
    }
}

/// Formats `colour` as `#rrggbb` in the active appearance (or light appearance outside a runtime).
fn resolved_hex(colour: AdaptiveColor) -> String {
    if nsh_core::prelude::try_os().is_some() {
        crate::theme::hex(colour)
    } else {
        let [r, g, b] = resolved_rgb(colour);
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

/// Classifies `t`'s active `background` color as [`ThemeAppearance::Dark`] or
/// [`ThemeAppearance::Light`] using perceived relative luminance (`0.2126*R + 0.7152*G + 0.0722*B`).
#[must_use]
pub(crate) fn current_nsh_ui_appearance(t: &nsh_base::Theme) -> ThemeAppearance {
    let [r, g, b] = resolved_rgb(t.background);
    let luma = 0.2126 * (f32::from(r) / 255.0)
        + 0.7152 * (f32::from(g) / 255.0)
        + 0.0722 * (f32::from(b) / 255.0);
    if luma < DARK_LUMINANCE_THRESHOLD {
        ThemeAppearance::Dark
    } else {
        ThemeAppearance::Light
    }
}

/// Maps all semantic colors, radii, control sizing, and motion seeds from `t` into
/// [`nsh_ui::ScopeTokens`].
#[must_use]
pub(crate) fn scope_tokens_from_theme(t: &nsh_base::Theme) -> ScopeTokens {
    let destructive_foreground = t
        .color("destructive-foreground")
        .map(resolved_hex)
        .unwrap_or_else(|| DEFAULT_DESTRUCTIVE_FOREGROUND.to_owned());

    let mut tokens = ScopeTokens::new()
        .set("background", resolved_hex(t.background))
        .set("foreground", resolved_hex(t.foreground))
        .set("card", resolved_hex(t.card))
        .set("card-foreground", resolved_hex(t.card_foreground))
        .set("popover", resolved_hex(t.popover))
        .set("popover-foreground", resolved_hex(t.popover_foreground))
        .set("primary", resolved_hex(t.primary))
        .set("primary-foreground", resolved_hex(t.primary_foreground))
        .set("secondary", resolved_hex(t.secondary))
        .set("secondary-foreground", resolved_hex(t.secondary_foreground))
        .set("muted", resolved_hex(t.muted))
        .set("muted-foreground", resolved_hex(t.muted_foreground))
        .set("accent", resolved_hex(t.accent))
        .set("accent-foreground", resolved_hex(t.accent_foreground))
        .set("destructive", resolved_hex(t.destructive))
        .set("destructive-foreground", destructive_foreground)
        .set("border", resolved_hex(t.border))
        .set("input", resolved_hex(t.input))
        .set("ring", resolved_hex(t.ring))
        .set("sidebar", resolved_hex(t.sidebar))
        .set("sidebar-foreground", resolved_hex(t.sidebar_foreground))
        .set("sidebar-primary", resolved_hex(t.sidebar_primary))
        .set(
            "sidebar-primary-foreground",
            resolved_hex(t.sidebar_primary_foreground),
        )
        .set("sidebar-accent", resolved_hex(t.sidebar_accent))
        .set(
            "sidebar-accent-foreground",
            resolved_hex(t.sidebar_accent_foreground),
        )
        .set("sidebar-border", resolved_hex(t.sidebar_border))
        .set("sidebar-ring", resolved_hex(t.sidebar_ring))
        .set("radius", "10px")
        .set("spacing", "4px")
        .set("control-height", "34px")
        .set("text-control", "13.5px")
        .set("duration", 150);

    for optional_token in [
        "success",
        "success-foreground",
        "warning",
        "warning-foreground",
    ] {
        if let Some(color) = t.color(optional_token) {
            tokens = tokens.set(optional_token, resolved_hex(color));
        }
    }

    tokens
}

#[cfg(test)]
mod tests {
    use nsh_base::Theme;
    use nsh_core::prelude::rgb;

    use super::*;
    use crate::theme::{Contrast, FAMILIES, theme_of};

    fn theme_with_background(hex_rgb: u32) -> Theme {
        let mut t = Theme::default();
        t.set_color("background", AdaptiveColor::from(rgb(hex_rgb)));
        t
    }

    #[test]
    fn current_nsh_ui_appearance_classifies_light_and_dark_backgrounds() {
        assert_eq!(
            current_nsh_ui_appearance(&theme_with_background(0xFAFAFA)),
            ThemeAppearance::Light
        );
        assert_eq!(
            current_nsh_ui_appearance(&theme_with_background(0xFFFFFF)),
            ThemeAppearance::Light
        );
        assert_eq!(
            current_nsh_ui_appearance(&theme_with_background(0x18181B)),
            ThemeAppearance::Dark
        );
        assert_eq!(
            current_nsh_ui_appearance(&theme_with_background(0x000000)),
            ThemeAppearance::Dark
        );
        assert_eq!(
            current_nsh_ui_appearance(&theme_with_background(0x666666)),
            ThemeAppearance::Dark
        );
        assert_eq!(
            current_nsh_ui_appearance(&theme_with_background(0x888888)),
            ThemeAppearance::Light
        );
    }

    #[test]
    fn scope_tokens_from_theme_are_non_empty_and_differ_across_palettes() {
        let light = theme_with_background(0xFCFCFA);
        let dark = theme_with_background(0x171916);

        let light_tokens = scope_tokens_from_theme(&light);
        let dark_tokens = scope_tokens_from_theme(&dark);

        assert_ne!(light_tokens, ScopeTokens::new());
        assert_ne!(dark_tokens, ScopeTokens::new());
        assert_ne!(light_tokens, dark_tokens);
    }

    #[test]
    fn every_builtin_family_and_contrast_maps_to_valid_scope_tokens() {
        for family in &FAMILIES {
            for contrast in [Contrast::Standard, Contrast::High] {
                let theme = theme_of(family, contrast);
                let tokens = scope_tokens_from_theme(&theme);
                assert_ne!(
                    tokens,
                    ScopeTokens::new(),
                    "{} ({contrast:?}) must produce populated ScopeTokens",
                    family.id
                );
            }
        }
    }
}
