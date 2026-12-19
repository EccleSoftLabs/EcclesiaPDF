//! Selectable Main App Icon state, cached UI icon data URIs, and instant live window-icon swapping.
//!
//! Reads and persists `app_icon_style` in `settings.toml` (omitted when set to the default `S1`
//! Golden Scroll & Quill icon) and immediately pushes changes to all open OS windows via
//! [`ecclesia_platform::app_icon::apply_window_icon`] and background `.lnk` shortcut updates via
//! [`ecclesia_platform::app_icon::update_shortcuts`], with zero restart required.

use std::sync::OnceLock;

use base64::Engine as _;
use ecclesia_platform::app_icon::AppIconStyle;

use crate::settings::{self, Live};

/// Settings key in `settings.toml` storing the user's selected Main App Icon (`"s1"` default,
/// `"t1"`, `"t1_inscribed"`, `"g1"`, `"g1_inscribed"`).
pub(crate) const APP_ICON_STYLE: &str = "app_icon_style";

const S1_PNG: &[u8] = include_bytes!("../assets/app-icon-64.png");
const S2_PNG: &[u8] = include_bytes!("../assets/icons/app/app-s2-64.png");
const S3_PNG: &[u8] = include_bytes!("../assets/icons/app/app-s3-64.png");
const S6_PNG: &[u8] = include_bytes!("../assets/icons/app/app-s6-64.png");
const V1_PNG: &[u8] = include_bytes!("../assets/icons/app/app-v1-64.png");
const V2_PNG: &[u8] = include_bytes!("../assets/icons/app/app-v2-64.png");
const V3_PNG: &[u8] = include_bytes!("../assets/icons/app/app-v3-64.png");
const V6_PNG: &[u8] = include_bytes!("../assets/icons/app/app-v6-64.png");
const T1_PNG: &[u8] = include_bytes!("../assets/icons/app/app-t1-64.png");
const T1_INSCRIBED_PNG: &[u8] = include_bytes!("../assets/icons/app/app-t1-inscribed-64.png");
const G1_PNG: &[u8] = include_bytes!("../assets/icons/app/app-g1-64.png");
const G1_INSCRIBED_PNG: &[u8] = include_bytes!("../assets/icons/app/app-g1-inscribed-64.png");

/// Reads the persisted [`AppIconStyle`] directly from the shared settings snapshot (non-reactive,
/// used during startup before the first window paints).
pub(crate) fn saved() -> AppIconStyle {
    settings::shared()
        .text(APP_ICON_STYLE)
        .and_then(AppIconStyle::from_id)
        .unwrap_or_default()
}

/// Synchronizes the platform layer's active app icon resource id with `settings.toml` at startup
/// so the Windows window bridge stamps the user's chosen icon on the very first visible frame.
pub(crate) fn sync_saved() {
    ecclesia_platform::app_icon::set_active_style(saved());
}

/// Reactively reads the currently selected [`AppIconStyle`] from `live` settings.
pub(crate) fn current(live: Live) -> AppIconStyle {
    live.read(|s| s.text(APP_ICON_STYLE).and_then(AppIconStyle::from_id))
        .unwrap_or_default()
}

/// Persists `style` to `settings.toml` (removing the key for default [`AppIconStyle::ScrollS1`]),
/// immediately live-swaps the OS taskbar and title-bar icon on every open window without restart,
/// and refreshes matching Windows shortcuts on a background thread.
pub(crate) fn set(live: Live, style: AppIconStyle) {
    live.change(|s| {
        s.set_text(
            APP_ICON_STYLE,
            (style != AppIconStyle::default()).then_some(style.id()),
        );
    });
    ecclesia_platform::app_icon::apply_window_icon(style);
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("app-icon-shortcuts".to_owned())
            .spawn(move || {
                let updated = ecclesia_platform::app_icon::update_shortcuts(style);
                if updated > 0 {
                    log::debug!(
                        "app_icon: updated {updated} Windows shortcut(s) to {}",
                        style.id()
                    );
                }
            });
    }
}

/// Applies the currently selected [`AppIconStyle`] from `live` to every open window in this process.
///
/// Safe to invoke inside a reactive `effect(move || crate::app_icon::apply_current_window_icon(live))`
/// or when a new top-level window opens.
pub(crate) fn apply_current_window_icon(live: Live) {
    ecclesia_platform::app_icon::apply_window_icon(current(live));
}

/// Returns the cached `data:image/png;base64,...` URI for `style` (64×64 PNG).
pub(crate) fn data_uri(style: AppIconStyle) -> String {
    static CACHE: [OnceLock<String>; 12] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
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
    let (slot, bytes): (usize, &'static [u8]) = match style {
        AppIconStyle::ScrollS1 => (0, S1_PNG),
        AppIconStyle::ScrollS2 => (1, S2_PNG),
        AppIconStyle::ScrollS3 => (2, S3_PNG),
        AppIconStyle::ScrollS6 => (3, S6_PNG),
        AppIconStyle::ScrollV1 => (4, V1_PNG),
        AppIconStyle::ScrollV2 => (5, V2_PNG),
        AppIconStyle::ScrollV3 => (6, V3_PNG),
        AppIconStyle::ScrollV6 => (7, V6_PNG),
        AppIconStyle::ClassicT1 => (8, T1_PNG),
        AppIconStyle::ClassicT1Inscribed => (9, T1_INSCRIBED_PNG),
        AppIconStyle::TileG1 => (10, G1_PNG),
        AppIconStyle::TileG1Inscribed => (11, G1_INSCRIBED_PNG),
    };
    CACHE[slot]
        .get_or_init(|| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        })
        .clone()
}

/// Reactively returns the `data:image/png;base64,...` URI for the active Main App Icon.
///
/// Use inside `image(move || crate::app_icon::current_data_uri(live))` on the Home page,
/// top-left title-bar app menu, About surfaces, etc., for instant live hot-swapping.
pub(crate) fn current_data_uri(live: Live) -> String {
    data_uri(current(live))
}

/// Returns the localization key for `style`'s label in Settings → Appearance.
pub(crate) const fn label_key(style: AppIconStyle) -> &'static str {
    match style {
        AppIconStyle::ScrollS1 => "settings.app_icon.s1",
        AppIconStyle::ScrollS2 => "settings.app_icon.s2",
        AppIconStyle::ScrollS3 => "settings.app_icon.s3",
        AppIconStyle::ScrollS6 => "settings.app_icon.s6",
        AppIconStyle::ScrollV1 => "settings.app_icon.v1",
        AppIconStyle::ScrollV2 => "settings.app_icon.v2",
        AppIconStyle::ScrollV3 => "settings.app_icon.v3",
        AppIconStyle::ScrollV6 => "settings.app_icon.v6",
        AppIconStyle::ClassicT1 => "settings.app_icon.t1",
        AppIconStyle::ClassicT1Inscribed => "settings.app_icon.t1_inscribed",
        AppIconStyle::TileG1 => "settings.app_icon.g1",
        AppIconStyle::TileG1Inscribed => "settings.app_icon.g1_inscribed",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use base64::Engine as _;
    use ecclesia_platform::app_icon::AppIconStyle;

    use super::{data_uri, label_key};

    #[test]
    fn all_twelve_app_icon_data_uris_are_distinct_valid_pngs() {
        let mut seen = HashSet::new();
        for style in AppIconStyle::ALL {
            let uri = data_uri(style);
            let encoded = uri
                .strip_prefix("data:image/png;base64,")
                .expect("PNG data URI prefix");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .expect("valid base64 PNG");
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "invalid PNG signature for {style:?}"
            );
            assert!(seen.insert(uri), "duplicate PNG data URI for {style:?}");
            assert!(label_key(style).starts_with("settings.app_icon."));
        }
        assert_eq!(seen.len(), 12);
    }
}
