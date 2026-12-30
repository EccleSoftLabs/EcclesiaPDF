//! Top-left application menu and crisp vector dropdown arrow.
//!
//! Renders the leftmost title-bar anchor showing the app icon paired with a solid downward triangle.
//! Clicking the anchor opens a cascading menu (`File`, `Edit`, `View`, `Bookmarks`, `Tools`, `Window`, `Help`,
//! `Settings...`, and `Exit`). Also exposes [`dropdown_arrow`] so every dropdown button across the window UI uses
//! the same solid triangle instead of `⌄` or rotated squares.

use std::sync::OnceLock;

use base64::Engine as _;
use nsh_base::{MenuItemElement, menu, menu_item, menu_separator, submenu, theme};
use nsh_core::prelude::*;

use crate::bookmarks::BookmarkAction;
use crate::commands::{self, CommandId};
use crate::find::FindAction;
use crate::panes::{PaneAction, Side};
use crate::tabs::{Action as TabAction, Step};
use crate::workspaces::WorkspaceAction;

const TRIANGLE_DOWN_SVG: &[u8] = include_bytes!("../../assets/icons/triangle-down.svg");
const TRIANGLE_RIGHT_SVG: &[u8] = include_bytes!("../../assets/icons/triangle-right.svg");
const TRIANGLE_LEFT_SVG: &[u8] = include_bytes!("../../assets/icons/triangle-left.svg");
const CHEVRON_DOWN_SVG: &[u8] = include_bytes!("../../assets/icons/chevron-down.svg");
const CHEVRON_DOWN_BOLD_SVG: &[u8] = include_bytes!("../../assets/icons/chevron-down-bold.svg");
const SIDEBAR_LEFT_SVG: &[u8] = include_bytes!("../../assets/icons/sidebar-left.svg");
const SIDEBAR_RIGHT_SVG: &[u8] = include_bytes!("../../assets/icons/sidebar-right.svg");
const SIDEBAR_LEFT_CLASSIC_SVG: &[u8] =
    include_bytes!("../../assets/icons/sidebar-left-classic.svg");
const SIDEBAR_RIGHT_CLASSIC_SVG: &[u8] =
    include_bytes!("../../assets/icons/sidebar-right-classic.svg");
const RAIL_PAGES_SVG: &[u8] = include_bytes!("../../assets/icons/rail-pages.svg");
const RAIL_OUTLINE_SVG: &[u8] = include_bytes!("../../assets/icons/rail-outline.svg");
const RAIL_BOOKMARKS_SVG: &[u8] = include_bytes!("../../assets/icons/rail-bookmarks.svg");
const BOOKMARK_FILLED_SVG: &[u8] = include_bytes!("../../assets/icons/bookmark-filled.svg");
const RAIL_FAVORITES_SVG: &[u8] = include_bytes!("../../assets/icons/rail-favorites.svg");
const RAIL_ANNOTATIONS_SVG: &[u8] = include_bytes!("../../assets/icons/rail-annotations.svg");
const SEARCH_SVG: &[u8] = include_bytes!("../../assets/icons/search.svg");
const BOOK_SVG: &[u8] = include_bytes!("../../assets/icons/book.svg");
const RAIL_UPDATE_SVG: &[u8] = include_bytes!("../../assets/icons/rail-update.svg");
const SETTINGS_SVG: &[u8] = include_bytes!("../../assets/icons/settings.svg");
const CLOSE_X_SVG: &[u8] = include_bytes!("../../assets/icons/close-x.svg");
const TRASH_SVG: &[u8] = include_bytes!("../../assets/icons/trash.svg");
const THEME_SUN_SVG: &[u8] = include_bytes!("../../assets/icons/theme-sun.svg");
const THEME_MOON_SVG: &[u8] = include_bytes!("../../assets/icons/theme-moon.svg");

/// Monochrome white-on-transparent shell icons tinted to the active theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellIcon {
    /// Top-left toolbar toggle for the left vertical sidebar (crisp square split style).
    SidebarLeft,
    /// Top-right toolbar toggle for the right vertical sidebar (crisp square split style).
    SidebarRight,
    /// Top-left toolbar toggle for the left vertical sidebar (classic rounded chevron style).
    SidebarLeftClassic,
    /// Top-right toolbar toggle for the right vertical sidebar (classic rounded chevron style).
    SidebarRightClassic,
    /// Left rail icon for page thumbnails.
    RailPages,
    /// Left rail icon for the document outline / PDF bookmarks list.
    RailOutline,
    /// Left rail icon for PDF bookmarks (classic bookmark ribbon).
    RailBookmarks,
    /// Solid filled bookmark ribbon used when a dictionary word is saved/bookmarked.
    BookmarkFilled,
    /// Left rail icon for personal favorites / saved places (star).
    RailFavorites,
    /// Left rail icon for annotations.
    RailAnnotations,
    /// Left rail icon for search results.
    RailSearch,
    /// Left rail quick icon for the library.
    RailLibrary,
    /// Left rail quick icon for OTA updates and About.
    RailUpdate,
    /// Left rail quick icon for settings.
    RailSettings,
    /// Drawer header close icon.
    CloseX,
    /// Trash-can delete icon for annotation and highlight removal.
    Trash,
    /// Sun icon for the toolbar Day / Night toggle while dark mode is active.
    ThemeSun,
    /// Moon icon for the toolbar Day / Night toggle while light mode is active.
    ThemeMoon,
}

impl ShellIcon {
    /// Returns the left-sidebar toggle icon matching `style`.
    #[must_use]
    pub(crate) const fn sidebar_left(style: SidebarIconStyle) -> Self {
        match style {
            SidebarIconStyle::CrispSplit => Self::SidebarLeft,
            SidebarIconStyle::ClassicChevron => Self::SidebarLeftClassic,
        }
    }

    /// Returns the right-sidebar toggle icon matching `style`.
    #[must_use]
    pub(crate) const fn sidebar_right(style: SidebarIconStyle) -> Self {
        match style {
            SidebarIconStyle::CrispSplit => Self::SidebarRight,
            SidebarIconStyle::ClassicChevron => Self::SidebarRightClassic,
        }
    }

    fn uri(self) -> String {
        static CACHE: [OnceLock<String>; 18] = [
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
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
        ];
        let (slot, bytes): (usize, &[u8]) = match self {
            Self::SidebarLeft => (0, SIDEBAR_LEFT_SVG),
            Self::SidebarRight => (1, SIDEBAR_RIGHT_SVG),
            Self::RailPages => (2, RAIL_PAGES_SVG),
            Self::RailOutline => (3, RAIL_OUTLINE_SVG),
            Self::RailBookmarks => (4, RAIL_BOOKMARKS_SVG),
            Self::RailAnnotations => (5, RAIL_ANNOTATIONS_SVG),
            Self::RailSearch => (6, SEARCH_SVG),
            Self::RailLibrary => (7, BOOK_SVG),
            Self::RailSettings => (8, SETTINGS_SVG),
            Self::CloseX => (9, CLOSE_X_SVG),
            Self::Trash => (10, TRASH_SVG),
            Self::ThemeSun => (11, THEME_SUN_SVG),
            Self::ThemeMoon => (12, THEME_MOON_SVG),
            Self::RailFavorites => (13, RAIL_FAVORITES_SVG),
            Self::BookmarkFilled => (14, BOOKMARK_FILLED_SVG),
            Self::SidebarLeftClassic => (15, SIDEBAR_LEFT_CLASSIC_SVG),
            Self::SidebarRightClassic => (16, SIDEBAR_RIGHT_CLASSIC_SVG),
            Self::RailUpdate => (17, RAIL_UPDATE_SVG),
        };
        CACHE[slot]
            .get_or_init(|| encode_data_uri("data:image/svg+xml;base64,", bytes))
            .clone()
    }
}

/// `settings.toml` key for the left/right sidebar toggle icon style:
/// `"crisp_split"` (default, absent in TOML) or `"classic_chevron"`.
pub(crate) const SIDEBAR_ICON_STYLE: &str = "sidebar_icon_style";

/// Visual style for the top-left and top-right sidebar toggle icons on the mode bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SidebarIconStyle {
    /// Default: square `1:1` frame with crisp `rx=2.3` corners, shaded smaller pane, and upper 3-bar list.
    #[default]
    CrispSplit,
    /// Optional: previous rounded `rx=4.5` silhouette with an inner directional chevron.
    ClassicChevron,
}

impl SidebarIconStyle {
    /// All selectable sidebar icon styles in Settings display order (default first).
    pub(crate) const ALL: [Self; 2] = [Self::CrispSplit, Self::ClassicChevron];

    /// Parses a persisted setting string into a [`SidebarIconStyle`], defaulting to [`Self::CrispSplit`].
    #[must_use]
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("classic_chevron") => Self::ClassicChevron,
            _ => Self::CrispSplit,
        }
    }

    /// Reads the active [`SidebarIconStyle`] from `settings`.
    #[must_use]
    pub(crate) fn from_settings(settings: &crate::settings::Settings) -> Self {
        Self::parse(settings.text(SIDEBAR_ICON_STYLE))
    }

    /// Reads the active [`SidebarIconStyle`] reactively from `live`.
    #[must_use]
    pub(crate) fn from_live(live: crate::settings::Live) -> Self {
        live.read(Self::from_settings)
    }

    /// Persisted setting id (`None` for the default [`Self::CrispSplit`]).
    #[must_use]
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::CrispSplit => None,
            Self::ClassicChevron => Some("classic_chevron"),
        }
    }

    /// Localization key for this style's short Settings label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::CrispSplit => "settings.sidebar_icon_style.crisp_split",
            Self::ClassicChevron => "settings.sidebar_icon_style.classic_chevron",
        }
    }
}

fn encode_data_uri(prefix: &str, bytes: &[u8]) -> String {
    format!(
        "{prefix}{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn dropdown_arrow_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| encode_data_uri("data:image/svg+xml;base64,", TRIANGLE_DOWN_SVG))
        .clone()
}

fn triangle_right_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| encode_data_uri("data:image/svg+xml;base64,", TRIANGLE_RIGHT_SVG))
        .clone()
}

fn triangle_left_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| encode_data_uri("data:image/svg+xml;base64,", TRIANGLE_LEFT_SVG))
        .clone()
}

/// Calligraphic checkmark SVG (Option B: softer rounded ends, theme-tintable) used app-wide.
const CHECK_MARK_SVG: &[u8] = include_bytes!("../../assets/icons/ws-check.svg");

fn check_mark_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| encode_data_uri("data:image/svg+xml;base64,", CHECK_MARK_SVG))
        .clone()
}

/// Renders the app-wide calligraphic checkmark SVG at `size` px, tinted in `color`.
pub(crate) fn check_mark(
    size: f32,
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    image(check_mark_src())
        .w(px(size))
        .h(px(size))
        .flex_shrink(0.0)
        .object_fit(ResizeMode::Contain)
        .tint_color(color)
        .accessibility_elements_hidden(true)
}

/// `settings.toml` key for the top-right tab-list dropdown & boxed caption keycap style:
/// `"miter"` (default, Option A), `"bold_precision"` (Option B), or `"atelier_keycap"` (Option C).
pub(crate) const TITLE_BAR_KEYCAP_STYLE: &str = "title_bar_keycap_style";

/// `settings.toml` key for the Windows hidden-title-bar caption button layout:
/// `"windows_standard"` (default, no boxes), `"compact_boxed"`, or `"wide_boxed"`.
pub(crate) const WINDOW_CAPTION_LAYOUT: &str = "window_caption_layout";

/// `settings.toml` key for Windows hidden-title-bar caption button & tab-dropdown colors:
/// `"close_hover_only"` (default, only Close red on hover), `"hover_colors"`, `"always_colored"`,
/// `"luminous_outlined"`, `"pure_linework"`, or `"frosted_tinted"`.
pub(crate) const WINDOW_CAPTION_COLORS: &str = "window_caption_colors";

/// Visual keycap frame and stroke-weight preset shared by the top-right tab-list dropdown button
/// and boxed Windows caption controls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum TitleBarKeycapStyle {
    /// Option A: Precision Miter (`24 x 21 DIP`, `r = 4.5`, crisp `1 px` border, razor-sharp mitered V).
    #[default]
    PrecisionMiter,
    /// Option B: Bold Precision (`24 x 21 DIP`, `r = 4.5`, heavier stroke weight with softly rounded tips).
    BoldPrecision,
    /// Option C: Atelier Keycap (`24 x 21 DIP`, `r = 5.0`, subtle top rim highlight sheen and soft depth).
    AtelierKeycap,
}

impl TitleBarKeycapStyle {
    /// All selectable keycap presets in Settings display order.
    pub(crate) const ALL: [Self; 3] = [
        Self::PrecisionMiter,
        Self::BoldPrecision,
        Self::AtelierKeycap,
    ];

    /// Parses a persisted setting string into a [`TitleBarKeycapStyle`], defaulting to [`Self::PrecisionMiter`].
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("bold_precision") => Self::BoldPrecision,
            Some("atelier_keycap") => Self::AtelierKeycap,
            _ => Self::PrecisionMiter,
        }
    }

    /// Persisted setting id (`None` for the default [`Self::PrecisionMiter`]).
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::PrecisionMiter => None,
            Self::BoldPrecision => Some("bold_precision"),
            Self::AtelierKeycap => Some("atelier_keycap"),
        }
    }

    /// Localization key for this preset's short Settings label.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::PrecisionMiter => "settings.title_bar_keycap_style.miter",
            Self::BoldPrecision => "settings.title_bar_keycap_style.bold",
            Self::AtelierKeycap => "settings.title_bar_keycap_style.atelier",
        }
    }

    /// Corner radius of the `24 x 21 DIP` keycap box, in logical pixels.
    pub(crate) const fn corner_radius(self) -> f32 {
        match self {
            Self::AtelierKeycap => 5.0,
            Self::PrecisionMiter | Self::BoldPrecision => 4.5,
        }
    }

    /// Maps this preset to the Windows platform window-frame keycap enum.
    #[cfg(target_os = "windows")]
    pub(crate) const fn to_windows(self) -> nsh_platform_windows::CaptionKeycapStyle {
        match self {
            Self::PrecisionMiter => nsh_platform_windows::CaptionKeycapStyle::PrecisionMiter,
            Self::BoldPrecision => nsh_platform_windows::CaptionKeycapStyle::BoldPrecision,
            Self::AtelierKeycap => nsh_platform_windows::CaptionKeycapStyle::AtelierKeycap,
        }
    }
}

/// Spacing and boxing layout for Windows hidden-title-bar caption buttons (`-`, `[]`, `x`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WindowCaptionLayout {
    /// Default: Native Windows 11 borderless `46 px` caption buttons (no boxes on Min/Max/Close).
    #[default]
    WindowsStandard,
    /// Optional: Unified `24 x 21 DIP` keycap boxes with `6 px` gaps and a quiet vertical divider.
    CompactBoxed,
    /// Optional: Standard Windows `46 px` horizontal slots with centered `24 x 21 DIP` keycap boxes.
    WideBoxed,
}

impl WindowCaptionLayout {
    /// All selectable caption layouts in Settings display order (default first).
    pub(crate) const ALL: [Self; 3] = [Self::WindowsStandard, Self::CompactBoxed, Self::WideBoxed];

    /// Parses a persisted setting string into a [`WindowCaptionLayout`], defaulting to
    /// [`Self::WindowsStandard`].
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("compact_boxed") => Self::CompactBoxed,
            Some("wide_boxed") => Self::WideBoxed,
            _ => Self::WindowsStandard,
        }
    }

    /// Persisted setting id (`None` for the default [`Self::WindowsStandard`]).
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::WindowsStandard => None,
            Self::CompactBoxed => Some("compact_boxed"),
            Self::WideBoxed => Some("wide_boxed"),
        }
    }

    /// Localization key for this layout's short Settings label.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::WindowsStandard => "settings.window_caption_layout.windows_standard",
            Self::CompactBoxed => "settings.window_caption_layout.compact_boxed",
            Self::WideBoxed => "settings.window_caption_layout.wide_boxed",
        }
    }

    /// Maps this layout to the Windows platform window-frame caption layout enum.
    #[cfg(target_os = "windows")]
    pub(crate) const fn to_windows(self) -> nsh_platform_windows::CaptionLayout {
        match self {
            Self::WindowsStandard => nsh_platform_windows::CaptionLayout::WindowsStandard,
            Self::CompactBoxed => nsh_platform_windows::CaptionLayout::CompactBoxed,
            Self::WideBoxed => nsh_platform_windows::CaptionLayout::WideBoxed,
        }
    }
}

/// Colorization policy for the top-right tab-list dropdown and Windows hidden-title-bar caption
/// buttons (`v`, `-`, `[]`, `x`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WindowCaptionColors {
    /// Default: no colors on Minimize / Maximize; only Close turns red when hovered.
    #[default]
    CloseHoverOnly,
    /// Optional: yellow Minimize, light green Maximize / Restore, and crimson red Close on hover.
    HoverColors,
    /// Optional: keep yellow Minimize, light green Maximize / Restore, and crimson red Close always on.
    AlwaysColored,
    /// Optional: colored keycap outlines and matching colored glyphs (Blue / Amber / Emerald / Coral).
    LuminousOutlined,
    /// Optional: borderless bold colored vector strokes with soft hover halos (no boxes or underline).
    PureLinework,
    /// Optional: subtle translucent tinted glass keycaps with top rim highlight and vivid glyphs.
    FrostedTinted,
}

impl WindowCaptionColors {
    /// All selectable caption color modes in Settings display order (default first).
    pub(crate) const ALL: [Self; 6] = [
        Self::CloseHoverOnly,
        Self::HoverColors,
        Self::AlwaysColored,
        Self::LuminousOutlined,
        Self::PureLinework,
        Self::FrostedTinted,
    ];

    /// Parses a persisted setting string into a [`WindowCaptionColors`], defaulting to
    /// [`Self::CloseHoverOnly`].
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("hover_colors") => Self::HoverColors,
            Some("always_colored") => Self::AlwaysColored,
            Some("luminous_outlined") => Self::LuminousOutlined,
            Some("pure_linework") => Self::PureLinework,
            Some("frosted_tinted") => Self::FrostedTinted,
            _ => Self::CloseHoverOnly,
        }
    }

    /// Persisted setting id (`None` for the default [`Self::CloseHoverOnly`]).
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::CloseHoverOnly => None,
            Self::HoverColors => Some("hover_colors"),
            Self::AlwaysColored => Some("always_colored"),
            Self::LuminousOutlined => Some("luminous_outlined"),
            Self::PureLinework => Some("pure_linework"),
            Self::FrostedTinted => Some("frosted_tinted"),
        }
    }

    /// Localization key for this color mode's short Settings label.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::CloseHoverOnly => "settings.window_caption_colors.close_hover_only",
            Self::HoverColors => "settings.window_caption_colors.hover_colors",
            Self::AlwaysColored => "settings.window_caption_colors.always_colored",
            Self::LuminousOutlined => "settings.window_caption_colors.luminous_outlined",
            Self::PureLinework => "settings.window_caption_colors.pure_linework",
            Self::FrostedTinted => "settings.window_caption_colors.frosted_tinted",
        }
    }

    /// Returns `true` when this mode uses colored vector linework styling across all 4 top-right
    /// controls (`LuminousOutlined`, `PureLinework`, or `FrostedTinted`).
    pub(crate) const fn is_colored_linework(self) -> bool {
        matches!(
            self,
            Self::LuminousOutlined | Self::PureLinework | Self::FrostedTinted
        )
    }

    /// Maps this color mode to the Windows platform window-frame caption color enum.
    #[cfg(target_os = "windows")]
    pub(crate) const fn to_windows(self) -> nsh_platform_windows::CaptionColorMode {
        match self {
            Self::CloseHoverOnly => nsh_platform_windows::CaptionColorMode::CloseHoverOnly,
            Self::HoverColors => nsh_platform_windows::CaptionColorMode::HoverColors,
            Self::AlwaysColored => nsh_platform_windows::CaptionColorMode::AlwaysColored,
            Self::LuminousOutlined => nsh_platform_windows::CaptionColorMode::LuminousOutlined,
            Self::PureLinework => nsh_platform_windows::CaptionColorMode::PureLinework,
            Self::FrostedTinted => nsh_platform_windows::CaptionColorMode::FrostedTinted,
        }
    }
}

/// Resolves the corner radius (`4.5` or `5.0 DIP`) for the top-right tab-list keycap trigger.
pub(crate) const fn title_bar_keycap_radius(
    style: TitleBarKeycapStyle,
    color_mode: WindowCaptionColors,
) -> f32 {
    if color_mode.is_colored_linework() {
        5.0
    } else {
        style.corner_radius()
    }
}

/// Resolved adaptive colors for the `24 x 21 DIP` top-right tab-list keycap button.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TitleBarKeycapColors {
    /// Resting keycap fill.
    pub(crate) bg: AdaptiveColor,
    /// Hover keycap fill.
    pub(crate) hover_bg: AdaptiveColor,
    /// Pressed keycap fill.
    pub(crate) active_bg: AdaptiveColor,
    /// Resting `1 px` border color.
    pub(crate) border: AdaptiveColor,
    /// Hover `1 px` border color.
    pub(crate) hover_border: AdaptiveColor,
    /// Crisp pure black / white chevron ink color.
    pub(crate) ink: AdaptiveColor,
    /// Subtle top rim highlight color for [`TitleBarKeycapStyle::AtelierKeycap`].
    pub(crate) top_sheen: AdaptiveColor,
}

/// Computes surface-matched colors for the `24 x 21 DIP` top-right tab-list keycap given `style`,
/// active `tab_style`, and [`WindowCaptionColors`].
pub(crate) fn title_bar_keycap_colors(
    style: TitleBarKeycapStyle,
    tab_style: crate::tabs::TabStyle,
    color_mode: WindowCaptionColors,
) -> TitleBarKeycapColors {
    let pair = |light: Hsla, dark: Hsla| match tab_style {
        crate::tabs::TabStyle::FloatingLight => AdaptiveColor { light, dark: light },
        crate::tabs::TabStyle::FloatingDark => AdaptiveColor { light: dark, dark },
        _ => AdaptiveColor { light, dark },
    };
    let black = Hsla::from(rgb(0x00_0000));
    let white = Hsla::from(rgb(0xFF_FFFF));
    let clear = black.alpha(0.0);

    match color_mode {
        WindowCaptionColors::LuminousOutlined => {
            let blue_l = Hsla::from(rgb(0x2D_6AE0));
            let blue_l_hov = Hsla::from(rgb(0x1D_4ED8));
            let blue_d = Hsla::from(rgb(0x5B_8DEF));
            let blue_d_hov = Hsla::from(rgb(0x7A_A7FF));
            return TitleBarKeycapColors {
                bg: pair(blue_l.alpha(0.05), blue_d.alpha(0.05)),
                hover_bg: pair(blue_l.alpha(0.16), blue_d.alpha(0.22)),
                active_bg: pair(blue_l.alpha(0.24), blue_d.alpha(0.30)),
                border: pair(blue_l, blue_d),
                hover_border: pair(blue_l_hov, blue_d_hov),
                ink: pair(blue_l, blue_d),
                top_sheen: pair(clear, clear),
            };
        }
        WindowCaptionColors::PureLinework => {
            let blue_l = Hsla::from(rgb(0x2D_6AE0));
            let blue_d = Hsla::from(rgb(0x5B_8DEF));
            return TitleBarKeycapColors {
                bg: pair(clear, clear),
                hover_bg: pair(blue_l.alpha(0.13), blue_d.alpha(0.16)),
                active_bg: pair(blue_l.alpha(0.20), blue_d.alpha(0.24)),
                border: pair(clear, clear),
                hover_border: pair(clear, clear),
                ink: pair(blue_l, blue_d),
                top_sheen: pair(clear, clear),
            };
        }
        WindowCaptionColors::FrostedTinted => {
            let violet_l = Hsla::from(rgb(0x7C_3AED));
            let violet_l_ink = Hsla::from(rgb(0x6D_28D9));
            let violet_d = Hsla::from(rgb(0xA4_83DF));
            let violet_d_ink = Hsla::from(rgb(0xB9_9CF0));
            let violet_d_hov = Hsla::from(rgb(0xC7_AEFA));
            return TitleBarKeycapColors {
                bg: pair(violet_l.alpha(0.11), violet_d.alpha(0.14)),
                hover_bg: pair(violet_l.alpha(0.22), violet_d.alpha(0.30)),
                active_bg: pair(violet_l.alpha(0.30), violet_d.alpha(0.38)),
                border: pair(violet_l.alpha(0.38), violet_d.alpha(0.48)),
                hover_border: pair(violet_l_ink, violet_d_hov),
                ink: pair(violet_l_ink, violet_d_ink),
                top_sheen: pair(white.alpha(0.65), white.alpha(0.10)),
            };
        }
        WindowCaptionColors::CloseHoverOnly
        | WindowCaptionColors::HoverColors
        | WindowCaptionColors::AlwaysColored => {}
    }

    let slate = Hsla::from(rgb(0x0F_172A));

    let (bg_l, bg_d, border_l, border_d) = match style {
        TitleBarKeycapStyle::PrecisionMiter => (
            black.alpha(0.105),
            white.alpha(0.11),
            black.alpha(0.34),
            white.alpha(0.32),
        ),
        TitleBarKeycapStyle::BoldPrecision => (
            black.alpha(0.105),
            white.alpha(0.115),
            black.alpha(0.36),
            white.alpha(0.34),
        ),
        TitleBarKeycapStyle::AtelierKeycap => (
            black.alpha(0.095),
            white.alpha(0.115),
            slate.alpha(0.30),
            white.alpha(0.28),
        ),
    };

    TitleBarKeycapColors {
        bg: pair(bg_l, bg_d),
        hover_bg: pair(black.alpha(0.18), white.alpha(0.19)),
        active_bg: pair(black.alpha(0.24), white.alpha(0.25)),
        border: pair(border_l, border_d),
        hover_border: pair(black.alpha(0.52), white.alpha(0.52)),
        ink: pair(black, white),
        top_sheen: pair(white.alpha(0.48), white.alpha(0.20)),
    }
}

/// Synchronizes Windows hidden-title-bar caption button layout, keycap style, color policy, and
/// surface theme from `settings` into `nsh-platform-windows`.
#[cfg(target_os = "windows")]
pub(crate) fn sync_windows_caption_frame(settings: &crate::settings::Settings) {
    let layout = WindowCaptionLayout::parse(settings.text(WINDOW_CAPTION_LAYOUT)).to_windows();
    let keycap = TitleBarKeycapStyle::parse(settings.text(TITLE_BAR_KEYCAP_STYLE)).to_windows();
    let color_mode = WindowCaptionColors::parse(settings.text(WINDOW_CAPTION_COLORS)).to_windows();
    let appearance = match crate::tabs::TabStyle::parse(settings.text(crate::tabs::TAB_STYLE)) {
        crate::tabs::TabStyle::FloatingLight => nsh_platform_windows::CaptionAppearance::Light,
        crate::tabs::TabStyle::FloatingDark => nsh_platform_windows::CaptionAppearance::Dark,
        _ => nsh_platform_windows::CaptionAppearance::Auto,
    };
    nsh_platform_windows::set_caption_button_config(nsh_platform_windows::CaptionButtonConfig {
        layout,
        keycap,
        appearance,
        color_mode,
    });
}

/// No-op on non-Windows platforms where OS-native traffic lights or CSD window buttons are used.
#[cfg(not(target_os = "windows"))]
pub(crate) fn sync_windows_caption_frame(_settings: &crate::settings::Settings) {}

fn tab_list_chevron_src(style: TitleBarKeycapStyle) -> String {
    static SHARP: OnceLock<String> = OnceLock::new();
    static BOLD: OnceLock<String> = OnceLock::new();
    match style {
        TitleBarKeycapStyle::BoldPrecision => BOLD
            .get_or_init(|| encode_data_uri("data:image/svg+xml;base64,", CHEVRON_DOWN_BOLD_SVG))
            .clone(),
        TitleBarKeycapStyle::PrecisionMiter | TitleBarKeycapStyle::AtelierKeycap => SHARP
            .get_or_init(|| encode_data_uri("data:image/svg+xml;base64,", CHEVRON_DOWN_SVG))
            .clone(),
    }
}

/// Renders a live `24 x 21 DIP` keycap preview tile for Settings segmented selectors.
pub(crate) fn title_bar_keycap_preview(style: TitleBarKeycapStyle) -> impl IntoElement {
    let colors = title_bar_keycap_colors(
        style,
        crate::tabs::TabStyle::Capsules,
        WindowCaptionColors::CloseHoverOnly,
    );
    let mut tile = view()
        .relative()
        .w(px(24.0))
        .h(px(21.0))
        .flex_shrink(0.0)
        .rounded(px(style.corner_radius()))
        .border_1()
        .border_color(colors.border)
        .bg(colors.bg)
        .items_center()
        .justify_center()
        .accessibility_elements_hidden(true);
    if style == TitleBarKeycapStyle::AtelierKeycap {
        tile = tile.child(
            view()
                .absolute()
                .top(px(1.0))
                .left(px(3.5))
                .right(px(3.5))
                .h(px(1.0))
                .bg(colors.top_sheen),
        );
    }
    tile.child(tab_list_chevron_for(move || style, move || colors.ink))
}

/// Renders the softly rounded downward triangle used on the app-menu dropdown trigger.
pub(crate) fn dropdown_arrow() -> impl IntoElement {
    image(dropdown_arrow_src())
        .w(px(10.0))
        .h(px(7.5))
        .object_fit(ResizeMode::Contain)
        .tint_color(move || theme().muted_foreground)
}

/// Renders the softly rounded downward triangle used on the workspace switcher button in the title bar.
pub(crate) fn workspace_dropdown_arrow() -> impl IntoElement {
    image(dropdown_arrow_src())
        .w(px(14.0))
        .h(px(10.5))
        .object_fit(ResizeMode::Contain)
        .tint_color(move || theme().sidebar_foreground)
}

/// Renders the softly rounded right-pointing triangle matching the top workspace dropdown triangle size.
pub(crate) fn submenu_arrow_right() -> impl IntoElement {
    image(triangle_right_src())
        .w(px(10.5))
        .h(px(14.0))
        .flex_shrink_0()
        .object_fit(ResizeMode::Contain)
        .tint_color(move || theme().popover_foreground)
}

/// Renders the softly rounded left-pointing triangle matching the top workspace dropdown triangle size.
pub(crate) fn submenu_arrow_left() -> impl IntoElement {
    image(triangle_left_src())
        .w(px(10.5))
        .h(px(14.0))
        .flex_shrink_0()
        .object_fit(ResizeMode::Contain)
        .tint_color(move || theme().popover_foreground)
}

/// Renders the crisp `14 x 10 DIP` downward chevron for the top-right tab-list keycap button,
/// optically shifted `+0.7 px` down and switching between razor-sharp mitered V (`PrecisionMiter` /
/// `AtelierKeycap`) and heavier rounded-tip V (`BoldPrecision`).
pub(crate) fn tab_list_chevron_for(
    style: impl Fn() -> TitleBarKeycapStyle + Copy + 'static,
    ink: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    view()
        .pt(px(0.8))
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .accessibility_elements_hidden(true)
        .child(
            image(move || tab_list_chevron_src(style()))
                .w(px(14.0))
                .h(px(10.0))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
                .tint_color(ink)
                .accessibility_elements_hidden(true),
        )
}

/// Renders a shell icon tinted with `tint` at `size` points square, using Kubai vector icons
/// when a Kubai icon pack is active and falling back to the classic monochrome SVG otherwise.
pub(crate) fn shell_icon(
    icon: ShellIcon,
    size: f32,
    tint: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    if let Some(style) = crate::toolbar_icons::active_icon_pack().kubai_style() {
        return crate::kubai_icons::kubai_shell_icon(style, icon, size, tint);
    }
    image(icon.uri())
        .w(px(size))
        .h(px(size))
        .object_fit(ResizeMode::Contain)
        .tint_color(tint)
        .into_element()
}

/// Windows-style red hover background (`#E81123`) used by every close (`×`) button across
/// windows, tabs, panes, drawers, bars, and popups.
pub(crate) fn close_hover_red() -> Hsla {
    Hsla::parse_hex("#e81123").expect("valid hex color")
}

/// Crisp white icon colour used over [`close_hover_red`] while hovering a close (`×`) button.
pub(crate) fn close_hover_fg() -> AdaptiveColor {
    Hsla::parse_hex("#ffffff").expect("valid hex color").into()
}

/// Renders a crisp SVG close (`×`) button whose background turns red (`#E81123`) with a white
/// glyph on hover so users can immediately recognize close/cancel targets across any theme.
pub(crate) fn close_x_button(
    label: impl Into<SharedString>,
    box_size: f32,
    icon_size: f32,
    radius: f32,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let hovered = signal(false);
    nsh_base::button()
        .accessibility_label(label.into())
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .on_press(on_press)
        .cursor(Cursor::Pointer)
        .w(px(box_size))
        .h(px(box_size))
        .flex_shrink(0.0)
        .rounded(px(radius))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(close_hover_red))
        .active(|s| s.opacity(0.82))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(shell_icon(ShellIcon::CloseX, icon_size, move || {
            if hovered.get() {
                close_hover_fg()
            } else {
                theme().muted_foreground
            }
        }))
}

/// Shared popup surface classes for cascading menus and context menus. Width is auto-sized and
/// bounded via [`menu_popup_style`] so labels and shortcuts fit cleanly without clipping.
pub(crate) const MENU_POPUP_CLASS: &str =
    "p-1 rounded-lg border border-border bg-popover shadow-lg";

/// Rounded-xl variant of [`MENU_POPUP_CLASS`] used by workspace and tab-list overflow menus.
pub(crate) const MENU_POPUP_CLASS_XL: &str =
    "p-1 rounded-xl border border-border bg-popover shadow-lg";

/// Builds a reactive popup style modifier with font-scaled `min_w` and `max_w` bounds so menus
/// and cascading submenus fit long labels and shortcuts on a single line across UI font sizes
/// while still wrapping safely inside the viewport.
pub(crate) fn menu_popup_style(
    base_min_w: f32,
    base_max_w: f32,
) -> impl FnOnce(nsh_core::element::StyleRefinement) -> nsh_core::element::StyleRefinement {
    let bounds = move || {
        let scale = font_scale().clamp(1.0, 2.0);
        let win_w = window().width.0;
        let max_avail = if win_w > 64.0 {
            (win_w - 32.0).max(base_min_w)
        } else {
            f32::INFINITY
        };
        let min_w = (base_min_w * scale).min(max_avail);
        let max_w = (base_max_w * scale).min(max_avail).max(min_w);
        (min_w, max_w)
    };
    move |s: nsh_core::element::StyleRefinement| {
        s.min_w(move || px(bounds().0))
            .max_w(move || px(bounds().1))
    }
}

fn command_item(
    id: CommandId,
    run: impl Fn(CommandId) + Copy + 'static,
    has_document: impl Fn() -> bool + Copy + 'static,
) -> MenuItemElement {
    let shortcut = commands::shortcut_label(id);
    let mut item = menu_item()
        .on_select(move || run(id))
        .disabled(move || !id.is_available(has_document()))
        .accessibility_label(commands::label_with_shortcut(id))
        .flex_row()
        .items_center()
        .gap(px(18.0))
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2p5()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .disabled_style(|s| s.opacity(0.45))
        .child(
            text(commands::label(id))
                .flex_auto()
                .min_w(px(0.0))
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        );
    if !shortcut.is_empty() {
        item = item.child(
            text(shortcut)
                .flex_shrink_0()
                .whitespace_nowrap()
                .number_of_lines(1u32)
                .text_size(px(12.0))
                .tabular_nums()
                .text_color(move || theme().muted_foreground),
        );
    }
    item
}

fn action_item(label: String, select: impl Fn() + 'static) -> MenuItemElement {
    menu_item()
        .on_select(select)
        .accessibility_label(label.clone())
        .flex_row()
        .items_center()
        .gap(px(18.0))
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
}

/// Direction of the softly rounded submenu arrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubmenuArrow {
    Right,
    Left,
}

fn menu_row(label: String, arrow: SubmenuArrow) -> impl IntoElement {
    let icon = match arrow {
        SubmenuArrow::Right => submenu_arrow_right().into_element(),
        SubmenuArrow::Left => submenu_arrow_left().into_element(),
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

fn divider() -> impl IntoElement {
    menu_separator()
        .h(px(1.0))
        .my_1()
        .mx_1()
        .bg(move || theme().border)
}

fn build_submenu(
    label: String,
    items: Vec<Option<CommandId>>,
    run: impl Fn(CommandId) + Copy + 'static,
    has_document: impl Fn() -> bool + Copy + 'static,
) -> nsh_base::SubmenuElement {
    let mut sub = submenu()
        .offset(px(2.0))
        .trigger(menu_row(label.clone(), SubmenuArrow::Right))
        .back(menu_row(label, SubmenuArrow::Left));
    for entry in items {
        sub = match entry {
            Some(id) => sub.child(command_item(id, run, has_document)),
            None => sub.child(divider()),
        };
    }
    sub
}

/// Top-left app icon and cascading dropdown menu anchored before workspaces and tabs.
pub(crate) fn app_menu_button(
    open: Signal<bool>,
    live: crate::settings::Live,
    run: impl Fn(CommandId) + Copy + 'static,
    has_document: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let file_items = vec![
        Some(CommandId::OpenFile),
        Some(CommandId::OpenUrl),
        Some(CommandId::Pane(PaneAction::OpenInSplit)),
        Some(CommandId::NewNotebook),
        None,
        Some(CommandId::Save),
        Some(CommandId::ExportAndConvert),
        Some(CommandId::Print),
        None,
        Some(CommandId::Tab(TabAction::Close)),
        Some(CommandId::Tab(TabAction::ReopenClosed)),
    ];
    let edit_items = vec![
        Some(CommandId::Undo),
        Some(CommandId::Redo),
        None,
        Some(CommandId::Find(FindAction::Open)),
        Some(CommandId::Find(FindAction::Next)),
        Some(CommandId::Find(FindAction::Previous)),
        None,
        Some(CommandId::CutAnnotations),
        Some(CommandId::PasteAnnotations),
        Some(CommandId::DeleteAnnotations),
    ];
    let view_items = vec![
        Some(CommandId::ToggleSidebar),
        Some(CommandId::ToggleInspector),
        Some(CommandId::ToggleFullScreen),
        None,
        Some(CommandId::GoToPage),
        Some(CommandId::ReflowMode),
        Some(CommandId::BionicReading),
        None,
        Some(CommandId::ChooseTheme),
        Some(CommandId::ChooseAppearance),
        Some(CommandId::ChooseReadingTheme),
    ];
    let bookmark_items = vec![
        Some(CommandId::Bookmark(BookmarkAction::Add)),
        Some(CommandId::Bookmark(BookmarkAction::Edit)),
        Some(CommandId::Bookmark(BookmarkAction::Delete)),
        Some(CommandId::Bookmark(BookmarkAction::ToOutline)),
    ];
    let tool_items = vec![
        Some(CommandId::AllTools),
        None,
        Some(CommandId::OpenPalette),
        Some(CommandId::OpenLibrary),
        Some(CommandId::HighlightSummary),
        Some(CommandId::PageOrganizer),
        Some(CommandId::OcrDocument),
        Some(CommandId::ComparePdfs),
        Some(CommandId::AiPanel),
    ];
    let window_items = vec![
        Some(CommandId::Pane(PaneAction::Split(Side::Right))),
        Some(CommandId::Pane(PaneAction::Split(Side::Down))),
        Some(CommandId::Pane(PaneAction::Close)),
        None,
        Some(CommandId::TabList),
        Some(CommandId::Tab(TabAction::Cycle(Step::Next))),
        Some(CommandId::Tab(TabAction::Cycle(Step::Previous))),
        None,
        Some(CommandId::Workspace(WorkspaceAction::Switcher)),
        Some(CommandId::Workspace(WorkspaceAction::OpenWindow)),
    ];
    let help_items = vec![
        Some(CommandId::InteractiveWalkthrough),
        Some(CommandId::ReplayGuide),
        Some(CommandId::CliMcpDocs),
        Some(CommandId::SetDefaultViewer),
        None,
        Some(CommandId::CheckForUpdates),
        Some(CommandId::OpenAbout),
    ];

    menu()
        .open(move || Some(open.get()))
        .align(Align::Start)
        .offset(px(4.0))
        .on_open_change(move |ev: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = *ev {
                open.set(next);
            }
        })
        .on_open(move || open.set(true))
        .on_close(move || open.set(false))
        .popup_class(MENU_POPUP_CLASS)
        .popup_style(menu_popup_style(220.0, 420.0))
        .trigger(
            view()
                .label(t!("app_menu.label"))
                .h(px(26.0))
                .px(px(4.0))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .rounded(px(6.0))
                .style_when(move || open.get(), |s| s.bg(move || theme().sidebar_accent))
                .hover(|s| s.bg(move || theme().sidebar_accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                .child(
                    image(move || crate::app_icon::current_data_uri(live))
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .object_fit(ResizeMode::Contain),
                )
                .child(dropdown_arrow()),
        )
        .child(build_submenu(
            t!("app_menu.file"),
            file_items,
            run,
            has_document,
        ))
        .child(build_submenu(
            t!("app_menu.edit"),
            edit_items,
            run,
            has_document,
        ))
        .child(build_submenu(
            t!("app_menu.view"),
            view_items,
            run,
            has_document,
        ))
        .child(build_submenu(
            t!("app_menu.bookmarks"),
            bookmark_items,
            run,
            has_document,
        ))
        .child(build_submenu(
            t!("app_menu.tools"),
            tool_items,
            run,
            has_document,
        ))
        .child(build_submenu(
            t!("app_menu.window"),
            window_items,
            run,
            has_document,
        ))
        .child(build_submenu(
            t!("app_menu.help"),
            help_items,
            run,
            has_document,
        ))
        .child(divider())
        .child(command_item(CommandId::OpenSettings, run, has_document))
        .child(divider())
        .child(action_item(t!("app_menu.exit"), || {
            nsh_core::element::desktop::quit();
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_shell_icons_use_valid_svg_data_uris() {
        let uris = [
            ShellIcon::SidebarLeft.uri(),
            ShellIcon::SidebarRight.uri(),
            ShellIcon::SidebarLeftClassic.uri(),
            ShellIcon::SidebarRightClassic.uri(),
            ShellIcon::RailPages.uri(),
            ShellIcon::RailOutline.uri(),
            ShellIcon::RailBookmarks.uri(),
            ShellIcon::RailFavorites.uri(),
            ShellIcon::RailAnnotations.uri(),
            ShellIcon::RailSearch.uri(),
            ShellIcon::RailLibrary.uri(),
            ShellIcon::RailUpdate.uri(),
            ShellIcon::RailSettings.uri(),
            ShellIcon::CloseX.uri(),
            ShellIcon::Trash.uri(),
            ShellIcon::ThemeSun.uri(),
            ShellIcon::ThemeMoon.uri(),
            dropdown_arrow_src(),
            triangle_right_src(),
            triangle_left_src(),
            tab_list_chevron_src(TitleBarKeycapStyle::PrecisionMiter),
            tab_list_chevron_src(TitleBarKeycapStyle::BoldPrecision),
            tab_list_chevron_src(TitleBarKeycapStyle::AtelierKeycap),
        ];
        for uri in uris {
            let encoded = uri
                .strip_prefix("data:image/svg+xml;base64,")
                .expect("shell icon must be an SVG data URI");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .expect("valid base64");
            let xml = std::str::from_utf8(&decoded).expect("UTF-8 SVG");
            assert!(
                xml.contains("<svg") && xml.contains("</svg>"),
                "valid SVG: {xml}"
            );
            assert!(
                !xml.contains("currentColor"),
                "standalone SVG must not use currentColor"
            );
            let raster = nsh_core::svg::rasterize(&decoded, 48)
                .expect("NSH svg feature must be enabled and rasterize every shell icon");
            assert!(raster.width > 0 && raster.height > 0);
            assert!(
                raster.pixels.iter().skip(3).step_by(4).any(|&a| a > 128),
                "rasterized shell SVG must have visible opaque pixels"
            );
        }

        // Also rasterize every SVG file in assets/icons/ so no icon can ever ship blank.
        let icons_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        let mut count = 0usize;
        for entry in std::fs::read_dir(&icons_dir).expect("read assets/icons") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("svg") {
                continue;
            }
            let bytes = std::fs::read(&path).expect("read svg");
            let raster = nsh_core::svg::rasterize(&bytes, 48)
                .unwrap_or_else(|err| panic!("failed to rasterize {}: {err}", path.display()));
            assert!(
                raster.width > 0
                    && raster.height > 0
                    && raster.pixels.iter().skip(3).step_by(4).any(|&a| a > 128),
                "SVG {} produced blank output",
                path.display()
            );
            count += 1;
        }
        assert!(
            count >= 46,
            "all embedded SVG UI, workspace, minimal row-action, and tab-list icons must rasterize cleanly (found {count})"
        );
    }

    #[test]
    fn clicking_app_menu_trigger_opens_dropdown_with_settings() {
        use std::time::Duration;

        #[component]
        fn Probe() -> impl IntoElement {
            let open = signal(false);
            let live = crate::settings::Live::new();
            let chosen = signal(String::from("none"));
            view()
                .w(px(600.0))
                .h(px(480.0))
                .p_4()
                .child(app_menu_button(
                    open,
                    live,
                    move |cmd| chosen.set(format!("{cmd:?}")),
                    || false,
                ))
                .child(text(move || {
                    format!("open={} chosen={}", open.get(), chosen.get())
                }))
        }

        let root = nsh_core::element::Root::of::<Probe>().translations(crate::l10n::translations());
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport =
            nsh_core::geometry::size(nsh_core::geometry::px(640.0), nsh_core::geometry::px(520.0));
        let mut app = nsh_testing::Headless::start(config).expect("headless runtime starts");
        app.wait_for_within("text:open=false chosen=none", Duration::from_secs(3))
            .expect("app menu starts closed");
        app.press("label:Menu").expect("press app menu trigger");
        app.wait_for_within("text:open=true chosen=none", Duration::from_secs(3))
            .expect("clicking app menu trigger must open the controlled dropdown");
        app.wait_for_within("text:Settings", Duration::from_secs(3))
            .expect("open app menu must render Settings item");
        app.press("text:Settings")
            .expect("press Settings item in open app menu");
        app.wait_for_within(
            "text:open=false chosen=OpenSettings",
            Duration::from_secs(3),
        )
        .expect("clicking Settings must run OpenSettings and close the dropdown");
    }

    #[test]
    fn title_bar_keycap_style_and_caption_layout_round_trip() {
        for style in TitleBarKeycapStyle::ALL {
            assert_eq!(TitleBarKeycapStyle::parse(style.setting_value()), style);
        }
        assert_eq!(
            TitleBarKeycapStyle::parse(None),
            TitleBarKeycapStyle::PrecisionMiter
        );
        assert_eq!(
            TitleBarKeycapStyle::parse(Some("unknown")),
            TitleBarKeycapStyle::PrecisionMiter
        );

        for layout in WindowCaptionLayout::ALL {
            assert_eq!(WindowCaptionLayout::parse(layout.setting_value()), layout);
        }
        assert_eq!(
            WindowCaptionLayout::parse(None),
            WindowCaptionLayout::WindowsStandard
        );
        assert_eq!(
            WindowCaptionLayout::parse(Some("unknown")),
            WindowCaptionLayout::WindowsStandard
        );

        for colors in WindowCaptionColors::ALL {
            assert_eq!(WindowCaptionColors::parse(colors.setting_value()), colors);
        }
        assert_eq!(
            WindowCaptionColors::parse(None),
            WindowCaptionColors::CloseHoverOnly
        );
        assert_eq!(
            WindowCaptionColors::parse(Some("unknown")),
            WindowCaptionColors::CloseHoverOnly
        );

        let pure = title_bar_keycap_colors(
            TitleBarKeycapStyle::PrecisionMiter,
            crate::tabs::TabStyle::Capsules,
            WindowCaptionColors::PureLinework,
        );
        assert_eq!(pure.bg.dark.a, 0.0);
        assert_eq!(pure.border.dark.a, 0.0);
        assert!(pure.hover_bg.dark.a > 0.10);
        assert!(pure.ink.dark.s > 0.40);

        let lum = title_bar_keycap_colors(
            TitleBarKeycapStyle::PrecisionMiter,
            crate::tabs::TabStyle::Capsules,
            WindowCaptionColors::LuminousOutlined,
        );
        assert_eq!(lum.border.dark.a, 1.0);
        assert!(lum.bg.dark.a > 0.0 && lum.bg.dark.a < 0.10);

        for style in SidebarIconStyle::ALL {
            assert_eq!(SidebarIconStyle::parse(style.setting_value()), style);
        }
        assert_eq!(SidebarIconStyle::parse(None), SidebarIconStyle::CrispSplit);
        assert_eq!(
            SidebarIconStyle::parse(Some("unknown")),
            SidebarIconStyle::CrispSplit
        );
        assert_eq!(
            ShellIcon::sidebar_left(SidebarIconStyle::CrispSplit),
            ShellIcon::SidebarLeft
        );
        assert_eq!(
            ShellIcon::sidebar_right(SidebarIconStyle::CrispSplit),
            ShellIcon::SidebarRight
        );
        assert_eq!(
            ShellIcon::sidebar_left(SidebarIconStyle::ClassicChevron),
            ShellIcon::SidebarLeftClassic
        );
        assert_eq!(
            ShellIcon::sidebar_right(SidebarIconStyle::ClassicChevron),
            ShellIcon::SidebarRightClassic
        );

        let frost = title_bar_keycap_colors(
            TitleBarKeycapStyle::PrecisionMiter,
            crate::tabs::TabStyle::Capsules,
            WindowCaptionColors::FrostedTinted,
        );
        assert!(frost.bg.dark.a >= 0.12);
        assert!(frost.top_sheen.dark.a > 0.0);
    }
}
