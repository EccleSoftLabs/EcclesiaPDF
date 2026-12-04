//! Switchable SVG icon packs (`Default`, `DuoTone`, `Crisp`, `Clean`, `Classic`, `Modern`,
//! `Cupertino`, `Cupertino Filled`), toolbar display style (`Icons only`, `Icons and text`,
//! `Text only`), and styled hover tooltips for the mode bar and toolbar customizer.

#[path = "toolbar_icons_data.rs"]
mod data;

use std::sync::OnceLock;

use base64::Engine as _;
use ecclesia_features::modes::Mode;
use nsh_base::{TooltipElement, theme, tooltip};
use nsh_core::element::AdaptiveColor;
use nsh_core::prelude::*;

use crate::commands::{COMMANDS, CommandId};
use crate::settings::Live;

/// `toolbar_icon_pack` in `settings.toml`: which of the 8 icon packs the toolbar uses (absent: Default).
pub(crate) const TOOLBAR_ICON_PACK: &str = "toolbar_icon_pack";
/// `toolbar_display_style` in `settings.toml`: `icons_only` (default), `icons_and_text`, or `text_only`.
pub(crate) const TOOLBAR_DISPLAY_STYLE: &str = "toolbar_display_style";
/// `toolbar_icon_size` in `settings.toml`: icon glyph size on the mode bar in points (default 24 px).
pub(crate) const TOOLBAR_ICON_SIZE_PX: &str = "toolbar_icon_size";
pub(crate) const DEFAULT_TOOLBAR_ICON_SIZE_PX: f64 = 24.0;
pub(crate) const MIN_TOOLBAR_ICON_SIZE_PX: f64 = 14.0;
pub(crate) const MAX_TOOLBAR_ICON_SIZE_PX: f64 = 36.0;

/// `sidebar_icon_size` in `settings.toml`: icon glyph size on the sidebar rail and sidebar controls in points (default 24 px).
pub(crate) const SIDEBAR_ICON_SIZE_PX: &str = "sidebar_icon_size";
pub(crate) const DEFAULT_SIDEBAR_ICON_SIZE_PX: f64 = 24.0;
pub(crate) const MIN_SIDEBAR_ICON_SIZE_PX: f64 = 14.0;
pub(crate) const MAX_SIDEBAR_ICON_SIZE_PX: f64 = 36.0;

/// The 8 user-switchable toolbar icon packs (Packs A-H, including Cupertino outline & filled).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum IconPack {
    #[default]
    Default,
    DuoTone,
    Crisp,
    Clean,
    Classic,
    Modern,
    Cupertino,
    CupertinoFilled,
}

impl IconPack {
    pub(crate) const ALL: [Self; 8] = [
        Self::Default,
        Self::DuoTone,
        Self::Crisp,
        Self::Clean,
        Self::Classic,
        Self::Modern,
        Self::Cupertino,
        Self::CupertinoFilled,
    ];

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Default => 0,
            Self::DuoTone => 1,
            Self::Crisp => 2,
            Self::Clean => 3,
            Self::Classic => 4,
            Self::Modern => 5,
            Self::Cupertino => 6,
            Self::CupertinoFilled => 7,
        }
    }

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::DuoTone => "duotone",
            Self::Crisp => "crisp",
            Self::Clean => "clean",
            Self::Classic => "classic",
            Self::Modern => "modern",
            Self::Cupertino => "cupertino",
            Self::CupertinoFilled => "cupertino_filled",
        }
    }

    pub(crate) fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "a" => Some(Self::Default),
            "duotone" | "b" => Some(Self::DuoTone),
            "crisp" | "c" => Some(Self::Crisp),
            "clean" | "d" => Some(Self::Clean),
            "classic" | "e" => Some(Self::Classic),
            "modern" | "f" => Some(Self::Modern),
            "cupertino" | "g" => Some(Self::Cupertino),
            "cupertino_filled" | "cupertino-filled" | "h" => Some(Self::CupertinoFilled),
            _ => None,
        }
    }

    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Default => "toolbar.pack.default",
            Self::DuoTone => "toolbar.pack.duotone",
            Self::Crisp => "toolbar.pack.crisp",
            Self::Clean => "toolbar.pack.clean",
            Self::Classic => "toolbar.pack.classic",
            Self::Modern => "toolbar.pack.modern",
            Self::Cupertino => "toolbar.pack.cupertino",
            Self::CupertinoFilled => "toolbar.pack.cupertino_filled",
        }
    }
}

/// How buttons on the mode bar present themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ToolbarDisplayStyle {
    #[default]
    IconsOnly,
    IconsAndText,
    TextOnly,
}

impl ToolbarDisplayStyle {
    pub(crate) const ALL: [Self; 3] = [Self::IconsOnly, Self::IconsAndText, Self::TextOnly];

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::IconsOnly => "icons_only",
            Self::IconsAndText => "icons_and_text",
            Self::TextOnly => "text_only",
        }
    }

    pub(crate) fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "icons_only" | "icons" => Some(Self::IconsOnly),
            "icons_and_text" | "both" => Some(Self::IconsAndText),
            "text_only" | "text" => Some(Self::TextOnly),
            _ => None,
        }
    }

    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::IconsOnly => "toolbar.style.icons_only",
            Self::IconsAndText => "toolbar.style.icons_and_text",
            Self::TextOnly => "toolbar.style.text_only",
        }
    }

    pub(crate) const fn shows_icons(self) -> bool {
        !matches!(self, Self::TextOnly)
    }

    pub(crate) const fn shows_text(self) -> bool {
        !matches!(self, Self::IconsOnly)
    }
}

/// Reads the persisted toolbar icon pack (`Default` if unset).
pub(crate) fn active_pack(live: Live) -> IconPack {
    live.read(|s| s.text(TOOLBAR_ICON_PACK).and_then(IconPack::from_id))
        .unwrap_or_default()
}

/// Persists `pack` to `settings.toml` (omits the key when set to `Default`).
pub(crate) fn set_pack(live: Live, pack: IconPack) {
    live.change(|s| {
        s.set_text(
            TOOLBAR_ICON_PACK,
            (pack != IconPack::Default).then_some(pack.id()),
        );
    });
}

/// Reads the persisted toolbar display style (`IconsOnly` if unset).
pub(crate) fn active_display_style(live: Live) -> ToolbarDisplayStyle {
    live.read(|s| {
        s.text(TOOLBAR_DISPLAY_STYLE)
            .and_then(ToolbarDisplayStyle::from_id)
    })
    .unwrap_or_default()
}

/// Persists `style` to `settings.toml` (omits the key when set to `IconsOnly`).
pub(crate) fn set_display_style(live: Live, style: ToolbarDisplayStyle) {
    live.change(|s| {
        s.set_text(
            TOOLBAR_DISPLAY_STYLE,
            (style != ToolbarDisplayStyle::IconsOnly).then_some(style.id()),
        );
    });
}

/// Clamps a persisted icon size setting into `[min, max]`, falling back to `default`.
pub(crate) fn clamp_icon_size(value: Option<f64>, default: f64, min: f64, max: f64) -> f32 {
    value
        .filter(|v| v.is_finite())
        .unwrap_or(default)
        .clamp(min, max) as f32
}

/// Reads the persisted toolbar icon size in points (`14.0..=32.0`, default `18.0`).
pub(crate) fn toolbar_icon_size(live: Live) -> f32 {
    let raw = live.read(|s| s.number(TOOLBAR_ICON_SIZE_PX));
    clamp_icon_size(
        raw,
        DEFAULT_TOOLBAR_ICON_SIZE_PX,
        MIN_TOOLBAR_ICON_SIZE_PX,
        MAX_TOOLBAR_ICON_SIZE_PX,
    )
}

/// Persists the toolbar icon size in `settings.toml` (omits the key when equal to default).
pub(crate) fn set_toolbar_icon_size(live: Live, px: f64) {
    let clamped = px.clamp(MIN_TOOLBAR_ICON_SIZE_PX, MAX_TOOLBAR_ICON_SIZE_PX);
    live.change(|s| {
        let same = (clamped - DEFAULT_TOOLBAR_ICON_SIZE_PX).abs() < 0.01;
        s.set_number(TOOLBAR_ICON_SIZE_PX, (!same).then_some(clamped));
    });
}

/// Reads the persisted sidebar icon size in points (`14.0..=32.0`, default `18.0`).
pub(crate) fn sidebar_icon_size(live: Live) -> f32 {
    let raw = live.read(|s| s.number(SIDEBAR_ICON_SIZE_PX));
    clamp_icon_size(
        raw,
        DEFAULT_SIDEBAR_ICON_SIZE_PX,
        MIN_SIDEBAR_ICON_SIZE_PX,
        MAX_SIDEBAR_ICON_SIZE_PX,
    )
}

/// Canonical icon key for a mode switcher button.
pub(crate) const fn mode_icon_key(mode: Mode) -> &'static str {
    match mode {
        Mode::Read => "mode.read",
        Mode::Annotate => "mode.annotate",
        Mode::Write => "mode.write",
        Mode::Study => "mode.study",
        Mode::Present => "mode.present",
        Mode::Markdown => "mode.markdown",
    }
}

/// Canonical icon key for a command, if it is registered in `COMMANDS`.
pub(crate) fn command_icon_key(id: CommandId) -> Option<&'static str> {
    COMMANDS.iter().find(|cmd| cmd.id == id).map(|cmd| cmd.name)
}

/// Returns the lazily cached `data:image/svg+xml;base64,...` URI for `(pack, item_id)`.
pub(crate) fn svg_data_uri(pack: IconPack, item_id: &str) -> Option<String> {
    static CACHE: OnceLock<Vec<OnceLock<String>>> = OnceLock::new();
    let idx = data::lookup(pack.index(), item_id)?;
    let slots = CACHE.get_or_init(|| (0..data::SVGS.len()).map(|_| OnceLock::new()).collect());
    let uri = slots[idx].get_or_init(|| {
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(data::SVGS[idx].as_bytes())
        )
    });
    Some(uri.clone())
}

/// Renders a crisp, theme-tinted toolbar icon for `(pack, item_id)` at `size` px.
pub(crate) fn toolbar_icon(
    pack: IconPack,
    item_id: &str,
    size: f32,
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> Option<AnyElement> {
    let uri = svg_data_uri(pack, item_id)?;
    Some(
        image(uri)
            .w(px(size))
            .h(px(size))
            .flex_shrink(0.0)
            .object_fit(ResizeMode::Contain)
            .tint_color(color)
            .accessibility_elements_hidden(true)
            .into_element(),
    )
}

/// Renders a styled hover/focus tooltip bubble at `placement` beside an icon button.
pub(crate) fn placed_tooltip(
    label: impl Into<SharedString>,
    placement: Placement,
) -> TooltipElement {
    let label = label.into();
    tooltip()
        .placement(placement)
        .delay(250.0)
        .offset(px(6.0))
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_md()
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        )
}

/// Renders a styled hover/focus tooltip bubble below a toolbar item.
pub(crate) fn bar_tooltip(label: impl Into<SharedString>) -> TooltipElement {
    placed_tooltip(label, Placement::Bottom)
}

/// Wraps a toolbar button or toggle so hovering or focusing it shows a styled tooltip below it.
pub(crate) fn with_tooltip(label: impl Into<SharedString>, trigger: impl IntoElement) -> View {
    view()
        .flex_shrink_0()
        .tooltip(bar_tooltip(label))
        .child(trigger)
}

/// Wraps a left-sidebar rail button so hovering or focusing it shows a styled tooltip to its right.
pub(crate) fn with_right_tooltip(
    label: impl Into<SharedString>,
    trigger: impl IntoElement,
) -> View {
    view()
        .flex_shrink_0()
        .tooltip(placed_tooltip(label, Placement::Right))
        .child(trigger)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_packs_cover_every_toolbar_item_with_valid_static_svgs() {
        assert_eq!(data::ALL_IDS.len(), 186);
        for pack in IconPack::ALL {
            for &id in data::ALL_IDS {
                let idx = data::lookup(pack.index(), id)
                    .unwrap_or_else(|| panic!("pack {pack:?} missing icon for {id}"));
                let svg = data::SVGS[idx];
                assert!(
                    svg.starts_with("<svg ") && svg.ends_with("</svg>"),
                    "malformed SVG wrapper for {pack:?} / {id}"
                );
                assert!(
                    !svg.contains("currentColor"),
                    "unreplaced currentColor in {pack:?} / {id}"
                );
                assert!(
                    !svg.contains("<animate") && !svg.contains("<set"),
                    "unfrozen animation tag in {pack:?} / {id}"
                );
            }
        }
    }

    #[test]
    fn pack_and_style_ids_round_trip() {
        for pack in IconPack::ALL {
            assert_eq!(IconPack::from_id(pack.id()), Some(pack));
        }
        assert_eq!(IconPack::from_id("A"), Some(IconPack::Default));
        assert_eq!(IconPack::from_id("f"), Some(IconPack::Modern));
        assert_eq!(IconPack::from_id("cupertino"), Some(IconPack::Cupertino));
        assert_eq!(
            IconPack::from_id("cupertino_filled"),
            Some(IconPack::CupertinoFilled)
        );

        for style in ToolbarDisplayStyle::ALL {
            assert_eq!(ToolbarDisplayStyle::from_id(style.id()), Some(style));
        }

        assert_eq!(
            clamp_icon_size(
                None,
                DEFAULT_TOOLBAR_ICON_SIZE_PX,
                MIN_TOOLBAR_ICON_SIZE_PX,
                MAX_TOOLBAR_ICON_SIZE_PX
            ),
            24.0
        );
        assert_eq!(
            clamp_icon_size(
                Some(6.0),
                DEFAULT_TOOLBAR_ICON_SIZE_PX,
                MIN_TOOLBAR_ICON_SIZE_PX,
                MAX_TOOLBAR_ICON_SIZE_PX
            ),
            14.0
        );
        assert_eq!(
            clamp_icon_size(
                Some(64.0),
                DEFAULT_SIDEBAR_ICON_SIZE_PX,
                MIN_SIDEBAR_ICON_SIZE_PX,
                MAX_SIDEBAR_ICON_SIZE_PX
            ),
            36.0
        );
        assert_eq!(
            clamp_icon_size(
                Some(28.0),
                DEFAULT_SIDEBAR_ICON_SIZE_PX,
                MIN_SIDEBAR_ICON_SIZE_PX,
                MAX_SIDEBAR_ICON_SIZE_PX
            ),
            28.0
        );
    }

    #[test]
    fn svg_data_uri_encodes_valid_base64() {
        let uri = svg_data_uri(IconPack::Default, "view.zoom_in").expect("zoom_in icon");
        assert!(uri.starts_with("data:image/svg+xml;base64,"));
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&uri["data:image/svg+xml;base64,".len()..])
            .expect("valid base64");
        let text = String::from_utf8(decoded).expect("utf-8");
        assert!(text.starts_with("<svg ") && text.contains("#ffffff"));
    }
}
