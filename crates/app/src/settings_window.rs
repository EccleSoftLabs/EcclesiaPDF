//! The settings window (K.16 step 3, plan §9.2) in EcclesiaBible's nsh.dev documentation style:
//! a left navigation sidebar with a 3 px primary accent bar on the active section and a live search
//! field over every setting, paired with a scrollable right content pane showing a section heading,
//! summary, and grouped cards of hairline-divided rows (label and description on the left, control
//! on the right).
//!
//! On desktop platforms Settings opens in its own movable native OS window (`WindowKind::Normal`,
//! with system Minimize, Maximize, and Close controls) so the document stays visible beside it;
//! where multi-window hosting is unavailable (such as headless tests) it falls back to a centred
//! in-window modal dialog. Every change takes effect and persists immediately, so there is no Save
//! or Cancel button; Escape or the window's close button closes Settings.

use ecclesia_core::darkmode::{Palette, ReadingTheme, Rgb};
use ecclesia_core::formats::{DEFAULT_FONT_SIZE, FONT_SIZES};
use ecclesia_core::print::Scaling;
use ecclesia_features::read::autoscroll::{DEFAULT_SPEED, SPEEDS};
use ecclesia_features::read::links::DEFAULT_PROTOCOLS;
use ecclesia_features::read::ruler::{self, MAX_HEIGHT, MIN_HEIGHT};
use ecclesia_features::split::Follow;
use nsh_base::{SliderValue, button, color_swatch, input, popover, slider, switch, theme, toggle};
use nsh_core::desktop::WindowKind;
use nsh_core::element::desktop::{OpenChange, WindowRef, current_window, open_window};
use nsh_core::keymap::When;
use nsh_core::platform::Appearance;
use nsh_core::prelude::*;
use nsh_ui::{
    BadgeVariant, ButtonVariant, IconName, PressEvent as UiPressEvent, Size as UiSize,
    badge as ui_badge, button as ui_button, separator as ui_separator, spinner as ui_spinner,
};

use crate::annotate::selection_popup::{
    ColorPickerIcon, PopupItem, picker_icon_glyph, selected_picker_icon,
    selection_popup_settings_rows,
};
use crate::autoreload::{AUTO_RELOAD_MODE, AutoReloadMode};
use crate::color_picker_ui::{FullPickerConfig, hex_from_hsla, nsh_full_picker};
use crate::commands::{COMMANDS, CommandId};
use crate::goto::{
    DEFAULT_PAGE_NUMBER_FONT_SIZE, MAX_PAGE_NUMBER_FONT_SIZE, MIN_PAGE_NUMBER_FONT_SIZE,
    PAGE_NUMBER_FONT_SIZE, PAGE_NUMBER_FORMAT, PageNumberFormat,
};
use crate::home::{
    DEFAULT_HOME_MAX_RECENT, DEFAULT_HOME_THUMB_SIZE, HOME_DESIGN_STYLE, HOME_FIXED_HEADER,
    HOME_FULL_PAGE_THUMBNAILS, HOME_MAX_RECENT, HOME_SHOW_PROGRESS, HOME_SORT_BY_FREQUENCY,
    HOME_THUMBNAIL_PADDING, HOME_THUMBNAIL_SIZE, HOME_VIEW_MODE, HomeDesignStyle, HomeViewMode,
    MAX_HOME_MAX_RECENT, MAX_HOME_THUMB_SIZE, MIN_HOME_MAX_RECENT, MIN_HOME_THUMB_SIZE,
};
use crate::keymap::{self, Scope};
use crate::links::PROTOCOLS_KEY;
use crate::list_dialog::{card, list_dialog};
use crate::markdown_code::{
    MARKDOWN_CODE_STYLE, MARKDOWN_PYGMENTS_PATH, PygmentsStyle, discover_pygments,
};
use crate::modes::{FINGER_DRAWS, PEN_TO_WRITE};
use crate::onboarding::SHOW_TIPS;
use crate::packs::{self, PACKS_INDEX_URL, PacksState, format_size};
use crate::panes::{CLOSE_PANE_TABS, ClosingTabs, SYNC_SCROLL, SYNC_ZOOM};
use crate::print::{PRINT_ANNOTATIONS, PRINT_SCALING};
use crate::pro_tool_icons::{PRO_TOOLS_ICON_PACK, ProToolIconPack};
use crate::reading::{
    AUTO_SCROLL_SPEED, DEFAULT_PREVIEW_DELAY, DEFAULT_PREVIEW_MAX_WIDTH, DocumentColors,
    EBOOK_PAGE_NUMBER_FORMAT, EBOOK_PAGE_NUMBER_POSITION, EbookPageNumberFormat,
    EbookPageNumberPosition, FOCUS_SCOPE, MARKDOWN_EDITOR_FONT_FAMILY, MARKDOWN_EDITOR_FONT_SIZE,
    MARKDOWN_FONT_SIZE, MARKDOWN_HYPHENATE, MARKDOWN_JUSTIFY_DOCUMENT, MARKDOWN_JUSTIFY_PARAGRAPHS,
    MARKDOWN_JUSTIFY_TABLES, MARKDOWN_LANDSCAPE_WIDE_TABLES, MARKDOWN_MARGIN_BOTTOM,
    MARKDOWN_MARGIN_LEFT, MARKDOWN_MARGIN_RIGHT, MARKDOWN_MARGIN_TOP, MARKDOWN_MARGIN_UNIT,
    MARKDOWN_MATH_FONT_FAMILY, MARKDOWN_MATH_FONT_SIZE, MARKDOWN_PREVIEW_FONT_FAMILY,
    MAX_MATH_FONT_SIZE_PT, MAX_PREVIEW_DELAY, MAX_PREVIEW_MAX_WIDTH, MIN_MATH_FONT_SIZE_PT,
    MIN_PREVIEW_MAX_WIDTH, PAPER_TEXTURE, READING_INK, READING_PAPER, REF_PREVIEW,
    REF_PREVIEW_DELAY, REF_PREVIEW_MAX_WIDTH, REFLOW_FONT_FAMILY, REFLOW_FONT_SIZE,
    REFLOW_MARGIN_BOTTOM, REFLOW_MARGIN_LEFT, REFLOW_MARGIN_RIGHT, REFLOW_MARGIN_TOP,
    REFLOW_MARGIN_UNIT, REFLOW_MONO_FONT_FAMILY, REFLOW_MONO_FONT_SIZE, REFLOW_PAGE_HEIGHT,
    REFLOW_PAGE_LANDSCAPE, REFLOW_PAGE_PRESET, REFLOW_PAGE_UNIT, REFLOW_PAGE_WIDTH,
    REFLOW_USE_DOCUMENT_CSS, REFLOW_USER_CSS_PATH, REMEMBER_READING_POSITION, RULER_COLOR,
    RULER_HEIGHT, RULER_INVERT, RULER_OPACITY, Reading, hex, parse_hex, remember_reading_position,
    resolve_markdown_font_size_pt, resolve_mono_font_size_pt, resolve_reflow_font_size_pt,
};
use crate::reading_theme_bar;
use crate::settings::{self, Live};
use crate::shell::app_menu::{ShellIcon, check_mark, dropdown_arrow, shell_icon};
use crate::shell::{
    FavoritesLabelStyle, LEFT_DRAWER_DEFAULT_MAX_PCT, LEFT_DRAWER_MAX_MAX_PCT,
    LEFT_DRAWER_MIN_MAX_PCT, SIDEBAR_FAVORITES_LABEL, SIDEBAR_HEIGHT_PX, SIDEBAR_MAX_HEIGHT_PX,
    SIDEBAR_MAX_WIDTH_PCT, SIDEBAR_MIN_HEIGHT_PX,
};
use crate::study_ui::dict_settings::{
    DEFAULT_DICTIONARY_FONT_SIZE, DEFAULT_DICTIONARY_LINE_SPACING, DICTIONARY_BOOKMARKS_DIR,
    DICTIONARY_COLOR_CODING, DICTIONARY_DOWNLOAD_DIR, DICTIONARY_FONT_FAMILY, DICTIONARY_FONT_SIZE,
    DICTIONARY_LINE_SPACING, DICTIONARY_SHOW_RELATIONS, DICTIONARY_STYLE, DictionaryStyle,
    LINE_SPACING_PRESETS, MAX_DICTIONARY_FONT_SIZE, MIN_DICTIONARY_FONT_SIZE, color_coding_enabled,
    disabled_pack_ids, resolved_bookmarks_dir, resolved_bookmarks_file, resolved_download_dir,
    show_relations_upfront, toggle_pack_enabled,
};
use crate::tabs::{
    Cycle, DEFAULT_TAB_FONT_SIZE_PX, DEFAULT_TAB_HEIGHT_PX, DEFAULT_TAB_MIN_WIDTH_PX,
    MAX_TAB_FONT_SIZE_PX, MAX_TAB_HEIGHT_PX, MAX_TAB_MIN_WIDTH_PX, MIN_TAB_FONT_SIZE_PX,
    MIN_TAB_HEIGHT_PX, MIN_TAB_MIN_WIDTH_PX, TAB_BORDERS, TAB_CYCLE_ORDER, TAB_FONT_SIZE_PX,
    TAB_HEIGHT_PX, TAB_HOVER_POPUP, TAB_MIN_WIDTH_PX, TAB_OUTLINE_COLOR, TAB_SHOW_FILE_ICONS,
    TAB_STYLE, TAB_UNSAVED_ICON, TabBorderMode, TabHoverPopupStyle, TabStyle, UnsavedTabIcon,
    show_tab_file_icons, tab_borders_enabled, tab_hover_popup_style, tab_outline_color,
    tab_outline_color_hex, unsaved_icon_src,
};
use crate::theme::{self as themes, ThemeChoice};
use crate::workspaces::{Elsewhere, OPEN_ELSEWHERE};

/// Outer settings dialog width in logical pixels (fits cleanly inside a 1280 px desktop viewport).
const DIALOG_WIDTH: f32 = 960.0;

/// Outer settings dialog height in logical pixels (leaves clickable backdrop margins at 800 px).
const DIALOG_HEIGHT: f32 = 640.0;

/// Default width of the standalone settings OS window in logical pixels.
const STANDALONE_WIDTH: f32 = 980.0;

/// Default height of the standalone settings OS window in logical pixels.
const STANDALONE_HEIGHT: f32 = 680.0;

/// Left section navigation sidebar width in logical pixels.
const SIDEBAR_WIDTH: f32 = 248.0;

/// Height of each section navigation button in the sidebar.
const SIDEBAR_ROW_HEIGHT: f32 = 34.0;

/// Corner radius of grouped settings cards (matching EcclesiaBible's `size::CARD_RADIUS`).
const CARD_RADIUS: f32 = 10.0;

/// Corner radius of standard controls and sidebar items (matching EcclesiaBible's `size::RADIUS`).
const CONTROL_RADIUS: f32 = 6.0;

/// The ruler colours offered: light tints that keep black text readable (content colours, not the theme's).
const RULER_COLORS: [(&str, &str); 5] = [
    ("#ffe082", "settings.ruler_color.yellow"),
    ("#c5e1a5", "settings.ruler_color.green"),
    ("#90caf9", "settings.ruler_color.blue"),
    ("#f8bbd0", "settings.ruler_color.pink"),
    ("#cfd8dc", "settings.ruler_color.grey"),
];

/// The focus-mode scopes, as `focus_scope` names them.
const FOCUS_SCOPES: [(&str, &str); 2] = [
    ("paragraph", "settings.focus_scope.paragraph"),
    ("line", "settings.focus_scope.line"),
];

/// Tailwind classes for the slider track, range, and thumb, which have no default look.
pub(crate) const SLIDER_TRACK: &str = "h-1 rounded-full bg-muted";
/// Tailwind classes for the filled range portion of a slider.
pub(crate) const SLIDER_RANGE: &str = "h-1 rounded-full bg-primary";
/// Tailwind classes for the draggable thumb of a slider.
pub(crate) const SLIDER_THUMB: &str =
    "size-4 rounded-full bg-background border-2 border-primary focus-visible:border-ring";
/// Tailwind classes for the switch track.
pub(crate) const SWITCH_TRACK: &str = "w-9 h-5 p-0.5 rounded-full bg-input checked:bg-primary \
                            focus-visible:ring-2 focus-visible:ring-ring";
/// Tailwind classes for the switch thumb.
pub(crate) const SWITCH_THUMB: &str = "size-4 rounded-full bg-background shadow-sm checked:ml-4";

/// `settings.toml` key selecting the Writing-mode pen pointer cursor style
/// (`"nib_dot_halo"` default when unset, `"drafting_reticle"`, `"stylus_nib"`, or `"true_width_ring"`).
pub(crate) const PEN_POINTER_STYLE: &str = "pen_pointer_style";

/// `settings.toml` key storing the Writing-mode pen pointer diameter in logical pixels (`6..=32`).
pub(crate) const PEN_POINTER_SIZE_PX: &str = "pen_pointer_size_px";

/// Default Writing-mode pen pointer size in logical pixels.
pub(crate) const DEFAULT_PEN_POINTER_SIZE_PX: f64 = 12.0;

/// Minimum Writing-mode pen pointer size in logical pixels.
pub(crate) const MIN_PEN_POINTER_SIZE_PX: f64 = 6.0;

/// Maximum Writing-mode pen pointer size in logical pixels.
pub(crate) const MAX_PEN_POINTER_SIZE_PX: f64 = 32.0;

/// Visual cursor style displayed over the document canvas while Writing mode is active.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum PenPointerStyle {
    /// Ink-colored center nib dot surrounded by a subtle high-contrast halo (default).
    #[default]
    NibDotHalo,
    /// Precision drafting crosshair reticle with an open center target.
    DraftingReticle,
    /// Angled stylus nib silhouette pointing to the exact ink tip.
    StylusNib,
    /// Live ring scaled to match the active ink stroke width.
    TrueWidthRing,
}

impl PenPointerStyle {
    /// All four selectable pen pointer styles in Settings display order (default first).
    pub(crate) const ALL: [Self; 4] = [
        Self::NibDotHalo,
        Self::DraftingReticle,
        Self::StylusNib,
        Self::TrueWidthRing,
    ];

    /// Parses a persisted `pen_pointer_style` setting value, defaulting to [`Self::NibDotHalo`].
    #[must_use]
    pub(crate) fn parse(raw: Option<&str>) -> Self {
        let Some(trimmed) = raw.map(str::trim) else {
            return Self::NibDotHalo;
        };
        if trimmed.eq_ignore_ascii_case("drafting_reticle")
            || trimmed.eq_ignore_ascii_case("drafting-reticle")
        {
            Self::DraftingReticle
        } else if trimmed.eq_ignore_ascii_case("stylus_nib")
            || trimmed.eq_ignore_ascii_case("stylus-nib")
        {
            Self::StylusNib
        } else if trimmed.eq_ignore_ascii_case("true_width_ring")
            || trimmed.eq_ignore_ascii_case("true-width-ring")
        {
            Self::TrueWidthRing
        } else {
            Self::NibDotHalo
        }
    }

    /// Reads the active [`PenPointerStyle`] from `settings`.
    #[must_use]
    pub(crate) fn from_settings(settings: &settings::Settings) -> Self {
        Self::parse(settings.text(PEN_POINTER_STYLE))
    }

    /// Persisted `settings.toml` string value (`None` omits the default [`Self::NibDotHalo`]).
    #[must_use]
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::NibDotHalo => None,
            Self::DraftingReticle => Some("drafting_reticle"),
            Self::StylusNib => Some("stylus_nib"),
            Self::TrueWidthRing => Some("true_width_ring"),
        }
    }

    /// Wire token serialized into the `penPointer` canvas prop (`style` field).
    #[must_use]
    pub(crate) const fn wire_token(self) -> &'static str {
        match self {
            Self::NibDotHalo => "nib_dot_halo",
            Self::DraftingReticle => "drafting_reticle",
            Self::StylusNib => "stylus_nib",
            Self::TrueWidthRing => "true_width_ring",
        }
    }

    /// Localization key for this pointer style's label in Settings.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::NibDotHalo => "settings.pen_pointer_style.nib_dot_halo",
            Self::DraftingReticle => "settings.pen_pointer_style.drafting_reticle",
            Self::StylusNib => "settings.pen_pointer_style.stylus_nib",
            Self::TrueWidthRing => "settings.pen_pointer_style.true_width_ring",
        }
    }
}

/// Reads the clamped Writing-mode pen pointer size in logical pixels (`6..=32`) from `settings`.
#[must_use]
fn pen_pointer_size_px_from_settings(settings: &settings::Settings) -> f64 {
    settings
        .number(PEN_POINTER_SIZE_PX)
        .filter(|v| v.is_finite())
        .unwrap_or(DEFAULT_PEN_POINTER_SIZE_PX)
        .clamp(MIN_PEN_POINTER_SIZE_PX, MAX_PEN_POINTER_SIZE_PX)
}

/// Serializes the `penPointer` canvas prop (`{ "style": ..., "sizePx": ... }`) from `settings`.
#[must_use]
fn pen_pointer_prop_from_settings(settings: &settings::Settings) -> nsh_core::JsonValue {
    let style = PenPointerStyle::from_settings(settings);
    let size_px = pen_pointer_size_px_from_settings(settings);
    serde_json::json!({
        "style": style.wire_token(),
        "sizePx": size_px,
    })
}

/// Reactive `penPointer` canvas prop combining the selected [`PenPointerStyle`] and clamped size.
#[must_use]
pub(crate) fn pen_pointer_prop(live: Live) -> nsh_core::JsonValue {
    live.read(pen_pointer_prop_from_settings)
}

pub(crate) use crate::annotate::laser::laser_config_prop;

/// Top-level sections listed in the settings sidebar, grouped into everyday reading sections
/// and a dedicated Advanced section for power-user preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SettingsSection {
    /// Theme family, light/dark appearance, language, and system high contrast.
    #[default]
    Appearance,
    /// Document colours, paper grain, reading theme, reflow text size, ruler, focus, auto-scroll.
    Reading,
    /// Dictionary & study layout style, typography, offline download directory, and saved-word backups.
    Dictionary,
    /// Tab bar style, dimensions, cycling, split-pane closing, sync scroll/zoom, and workspaces.
    TabsAndPanes,
    /// Home page design style, layout, thumbnail size, sort order, and recent document limit.
    HomePage,
    /// Annotation palette, tool colours, margin notes, polygon/star counts, modes, and toolbars.
    Annotations,
    /// Page print scaling, print annotations, and citation/equation hover previews.
    PrintAndLinks,
    /// Active keyboard shortcuts and direct editing of `settings.toml`.
    Shortcuts,
    /// Contextual tips and replaying the getting-started guide.
    Help,
    /// Power-user settings: sandbox/security, link protocols, packs, AI/CAD/TSA, automation,
    /// and the live `settings.toml` override inspector.
    Advanced,
    /// Application version, runtime info, offline-by-default privacy toggle, and OTA updates.
    About,
}

impl SettingsSection {
    /// Everyday user-facing sections shown in the top group of the sidebar.
    const GENERAL: [Self; 9] = [
        Self::Appearance,
        Self::Reading,
        Self::Dictionary,
        Self::TabsAndPanes,
        Self::HomePage,
        Self::Annotations,
        Self::PrintAndLinks,
        Self::Shortcuts,
        Self::Help,
    ];

    /// System & power-user sections shown beneath the hairline divider in the sidebar.
    const ADVANCED: [Self; 2] = [Self::Advanced, Self::About];

    /// Every section in search traversal order.
    const ALL: [Self; 11] = [
        Self::Appearance,
        Self::Reading,
        Self::Dictionary,
        Self::TabsAndPanes,
        Self::HomePage,
        Self::Annotations,
        Self::PrintAndLinks,
        Self::Shortcuts,
        Self::Help,
        Self::Advanced,
        Self::About,
    ];

    /// Localization key for the section title shown in the sidebar and page heading.
    const fn title_key(self) -> &'static str {
        match self {
            Self::Appearance => "settings.section.appearance",
            Self::Reading => "settings.section.reading",
            Self::Dictionary => "settings.section.dictionary",
            Self::TabsAndPanes => "settings.section.tabs_and_panes",
            Self::HomePage => "settings.section.home",
            Self::Annotations => "settings.section.annotations",
            Self::PrintAndLinks => "settings.section.print_and_links",
            Self::Shortcuts => "settings.section.shortcuts",
            Self::Help => "settings.section.help_and_guide",
            Self::Advanced => "settings.section.advanced_area",
            Self::About => "settings.section.about",
        }
    }

    /// Localization key for the one-sentence subtitle beneath the page heading.
    const fn summary_key(self) -> &'static str {
        match self {
            Self::Appearance => "settings.summary.appearance",
            Self::Reading => "settings.summary.reading",
            Self::Dictionary => "settings.summary.dictionary",
            Self::TabsAndPanes => "settings.summary.tabs_and_panes",
            Self::HomePage => "settings.summary.home",
            Self::Annotations => "settings.summary.annotations",
            Self::PrintAndLinks => "settings.summary.print_and_links",
            Self::Shortcuts => "settings.summary.shortcuts",
            Self::Help => "settings.summary.help",
            Self::Advanced => "settings.summary.advanced",
            Self::About => "settings.summary.about",
        }
    }

    /// Monochrome shell icon representing this section in the sidebar.
    const fn icon(self, sidebar_style: crate::shell::app_menu::SidebarIconStyle) -> ShellIcon {
        match self {
            Self::Appearance => ShellIcon::RailSettings,
            Self::Reading => ShellIcon::RailLibrary,
            Self::Dictionary => ShellIcon::RailBookmarks,
            Self::TabsAndPanes => ShellIcon::sidebar_left(sidebar_style),
            Self::HomePage => ShellIcon::RailPages,
            Self::Annotations => ShellIcon::RailAnnotations,
            Self::PrintAndLinks => ShellIcon::RailBookmarks,
            Self::Shortcuts => ShellIcon::RailSearch,
            Self::Help => ShellIcon::RailBookmarks,
            Self::Advanced => ShellIcon::RailOutline,
            Self::About => ShellIcon::RailUpdate,
        }
    }

    /// Semantic jewel accent representing this section when Luminous UI icon colors are enabled.
    const fn icon_accent(self) -> crate::toolbar_icons::IconAccent {
        use crate::toolbar_icons::IconAccent;
        match self {
            Self::Appearance => IconAccent::Violet,
            Self::Reading => IconAccent::Emerald,
            Self::Dictionary => IconAccent::Amber,
            Self::TabsAndPanes => IconAccent::Blue,
            Self::HomePage => IconAccent::Teal,
            Self::Annotations => IconAccent::Coral,
            Self::PrintAndLinks => IconAccent::Rose,
            Self::Shortcuts => IconAccent::Blue,
            Self::Help => IconAccent::Emerald,
            Self::Advanced => IconAccent::Indigo,
            Self::About => IconAccent::Teal,
        }
    }

    /// Localization keys `(label, hint)` of every setting row in this section, used for live search.
    const fn row_keys(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Appearance => &[
                ("settings.theme", "settings.theme_hint"),
                ("settings.appearance", "settings.appearance_hint"),
                ("settings.high_contrast", "settings.high_contrast_hint"),
                ("settings.language", "settings.language_hint"),
                ("settings.ui_font_family", "settings.ui_font_family_hint"),
                ("settings.ui_font_size", "settings.ui_font_size_hint"),
                ("settings.ui_zoom", "settings.ui_zoom_hint"),
                (
                    "settings.follow_system_contrast",
                    "settings.follow_system_contrast_hint",
                ),
                (
                    "settings.page_number_font_size",
                    "settings.page_number_font_size_hint",
                ),
                (
                    "settings.page_number_format",
                    "settings.page_number_format_hint",
                ),
                ("settings.sidebar_width", "settings.sidebar_width_hint"),
                ("settings.sidebar_height", "settings.sidebar_height_hint"),
                (
                    "settings.sidebar_favorites_label",
                    "settings.sidebar_favorites_label_hint",
                ),
                ("settings.app_icon", "settings.app_icon_hint"),
                ("settings.file_type_icons", "settings.file_type_icons_hint"),
                (
                    "settings.pro_tools_icon_pack",
                    "settings.pro_tools_icon_pack_hint",
                ),
                ("settings.ui_icon_colors", "settings.ui_icon_colors_hint"),
                ("settings.default_viewer", "settings.default_viewer_hint"),
            ],
            Self::Reading => &[
                ("settings.document_colors", "settings.document_colors_hint"),
                ("settings.paper_texture", "settings.paper_texture_hint"),
                ("settings.reading_theme", "settings.reading_theme_hint"),
                ("settings.reading_custom", "settings.reading_custom_hint"),
                (
                    "settings.reflow_page_size",
                    "settings.reflow_page_size_hint",
                ),
                ("settings.reflow_margins", "settings.reflow_margins_hint"),
                (
                    "settings.ebook_page_number_position",
                    "settings.ebook_page_number_position_hint",
                ),
                (
                    "settings.ebook_page_number_format",
                    "settings.ebook_page_number_format_hint",
                ),
                (
                    "settings.reflow_font_size",
                    "settings.reflow_font_size_hint",
                ),
                (
                    "settings.markdown_font_size",
                    "settings.markdown_font_size_hint",
                ),
                (
                    "settings.markdown_math_font_size",
                    "settings.markdown_math_font_size_hint",
                ),
                (
                    "settings.reflow_mono_font_size",
                    "settings.reflow_mono_font_size_hint",
                ),
                (
                    "settings.markdown_editor_font_size",
                    "settings.markdown_editor_font_size_hint",
                ),
                (
                    "settings.reflow_font_family",
                    "settings.reflow_font_family_hint",
                ),
                (
                    "settings.reflow_mono_font_family",
                    "settings.reflow_mono_font_family_hint",
                ),
                (
                    "settings.markdown_preview_font_family",
                    "settings.markdown_preview_font_family_hint",
                ),
                (
                    "settings.markdown_editor_font_family",
                    "settings.markdown_editor_font_family_hint",
                ),
                (
                    "settings.markdown_math_font_family",
                    "settings.markdown_math_font_family_hint",
                ),
                (
                    "settings.markdown_margins",
                    "settings.markdown_margins_hint",
                ),
                (
                    "settings.markdown_justify_document",
                    "settings.markdown_justify_document_hint",
                ),
                (
                    "settings.markdown_justify_paragraphs",
                    "settings.markdown_justify_paragraphs_hint",
                ),
                (
                    "settings.markdown_justify_tables",
                    "settings.markdown_justify_tables_hint",
                ),
                (
                    "settings.markdown_hyphenate",
                    "settings.markdown_hyphenate_hint",
                ),
                (
                    "settings.markdown_landscape_wide_tables",
                    "settings.markdown_landscape_wide_tables_hint",
                ),
                (
                    "settings.markdown_code_style",
                    "settings.markdown_code_style_hint",
                ),
                (
                    "settings.markdown_pygments_path",
                    "settings.markdown_pygments_path_hint",
                ),
                (
                    "settings.reflow_use_document_css",
                    "settings.reflow_use_document_css_hint",
                ),
                ("settings.reflow_user_css", "settings.reflow_user_css_hint"),
                ("settings.ruler_color", "settings.ruler_color_hint"),
                ("settings.ruler_height", "settings.ruler_height_hint"),
                ("settings.ruler_opacity", "settings.ruler_opacity_hint"),
                ("settings.ruler_invert", "settings.ruler_invert_hint"),
                ("settings.focus_scope", "settings.focus_scope_hint"),
                (
                    "settings.auto_scroll_speed",
                    "settings.auto_scroll_speed_hint",
                ),
                (
                    "settings.remember_reading_position",
                    "settings.remember_reading_position_hint",
                ),
                ("settings.auto_reload", "settings.auto_reload_hint"),
            ],
            Self::Dictionary => &[
                ("settings.dict_style", "settings.dict_style_hint"),
                (
                    "settings.dict_show_relations",
                    "settings.dict_show_relations_hint",
                ),
                (
                    "settings.dict_color_coding",
                    "settings.dict_color_coding_hint",
                ),
                (
                    "settings.dict_font_family",
                    "settings.dict_font_family_hint",
                ),
                ("settings.dict_font_size", "settings.dict_font_size_hint"),
                (
                    "settings.dict_line_spacing",
                    "settings.dict_line_spacing_hint",
                ),
                (
                    "settings.dict_download_dir",
                    "settings.dict_download_dir_hint",
                ),
                (
                    "settings.dict_installed_packs",
                    "settings.dict_installed_packs_hint",
                ),
                (
                    "settings.dict_bookmarks_dir",
                    "settings.dict_bookmarks_dir_hint",
                ),
                (
                    "settings.dict_bookmarks_transfer",
                    "settings.dict_bookmarks_transfer_hint",
                ),
            ],
            Self::TabsAndPanes => &[
                ("settings.tab_style", "settings.tab_style_hint"),
                ("settings.tab_borders", "settings.tab_borders_hint"),
                (
                    "settings.tab_outline_color",
                    "settings.tab_outline_color_hint",
                ),
                (
                    "settings.tab_show_file_icons",
                    "settings.tab_show_file_icons_hint",
                ),
                ("settings.tab_hover_popup", "settings.tab_hover_popup_hint"),
                (
                    "settings.sidebar_icon_style",
                    "settings.sidebar_icon_style_hint",
                ),
                (
                    "settings.title_bar_keycap_style",
                    "settings.title_bar_keycap_style_hint",
                ),
                (
                    "settings.window_caption_layout",
                    "settings.window_caption_layout_hint",
                ),
                (
                    "settings.window_caption_colors",
                    "settings.window_caption_colors_hint",
                ),
                (
                    "settings.tab_unsaved_icon",
                    "settings.tab_unsaved_icon_hint",
                ),
                ("settings.tab_min_width", "settings.tab_min_width_hint"),
                ("settings.tab_height", "settings.tab_height_hint"),
                ("settings.tab_font_size", "settings.tab_font_size_hint"),
                ("settings.tab_cycle", "settings.tab_cycle_hint"),
                ("settings.close_pane_tabs", "settings.close_pane_tabs_hint"),
                ("settings.sync_scroll", "settings.sync_scroll_hint"),
                ("settings.sync_zoom", "settings.sync_zoom_hint"),
                ("settings.open_elsewhere", "settings.open_elsewhere_hint"),
            ],
            Self::HomePage => &[
                (
                    "settings.home_design_style",
                    "settings.home_design_style_hint",
                ),
                ("settings.home_view_mode", "settings.home_view_mode_hint"),
                ("settings.home_thumb_size", "settings.home_thumb_size_hint"),
                (
                    "settings.home_sort_frequency",
                    "settings.home_sort_frequency_hint",
                ),
                (
                    "settings.home_thumb_padding",
                    "settings.home_thumb_padding_hint",
                ),
                (
                    "settings.home_show_progress",
                    "settings.home_show_progress_hint",
                ),
                ("settings.home_full_page", "settings.home_full_page_hint"),
                (
                    "settings.home_fixed_header",
                    "settings.home_fixed_header_hint",
                ),
                ("settings.home_max_recent", "settings.home_max_recent_hint"),
            ],
            Self::Annotations => &[
                (
                    "settings.annotation_palette",
                    "settings.annotation_palette_hint",
                ),
                (
                    "settings.annotation_colors",
                    "settings.annotation_colors_hint",
                ),
                ("settings.margin_notes", "settings.margin_notes_hint"),
                (
                    "settings.comment_icon_pack",
                    "settings.comment_icon_pack_hint",
                ),
                (
                    "settings.comment_margin_icon_size",
                    "settings.comment_margin_icon_size_hint",
                ),
                (
                    "settings.comment_popup_font_pt",
                    "settings.comment_popup_font_pt_hint",
                ),
                (
                    "settings.comment_popup_width",
                    "settings.comment_popup_width_hint",
                ),
                (
                    "settings.comment_popup_scale_with_zoom",
                    "settings.comment_popup_scale_with_zoom_hint",
                ),
                (
                    "settings.comment_max_zoom_scale",
                    "settings.comment_max_zoom_scale_hint",
                ),
                (
                    "settings.callout_dropcap_wrap",
                    "settings.callout_dropcap_wrap_hint",
                ),
                (
                    "settings.callout_formatting",
                    "settings.callout_formatting_hint",
                ),
                ("settings.polygon_sides", "settings.polygon_sides_hint"),
                ("settings.star_points", "settings.star_points_hint"),
                ("settings.pen_to_write", "settings.pen_to_write_hint"),
                ("settings.finger_draws", "settings.finger_draws_hint"),
                ("settings.pen_icon_style", "settings.pen_icon_style_hint"),
                ("settings.ink_nib_min_pt", "settings.ink_nib_min_pt_hint"),
                ("settings.ink_nib_max_pt", "settings.ink_nib_max_pt_hint"),
                (
                    "settings.pen_pointer_style",
                    "settings.pen_pointer_style_hint",
                ),
                (
                    "settings.pen_pointer_size",
                    "settings.pen_pointer_size_hint",
                ),
                ("settings.laser_mode", "settings.laser_mode_hint"),
                ("settings.laser_color", "settings.laser_color_hint"),
                ("settings.laser_width", "settings.laser_width_hint"),
                ("settings.laser_disappear", "settings.laser_disappear_hint"),
                ("settings.toolbar_style", "settings.toolbar_style_hint"),
                (
                    "settings.toolbar_icon_pack",
                    "settings.toolbar_icon_pack_hint",
                ),
                ("settings.ui_icon_colors", "settings.ui_icon_colors_hint"),
                (
                    "settings.toolbar_icon_size",
                    "settings.toolbar_icon_size_hint",
                ),
                (
                    "settings.sidebar_icon_size",
                    "settings.sidebar_icon_size_hint",
                ),
                (
                    "settings.sidebar_icon_style",
                    "settings.sidebar_icon_style_hint",
                ),
                ("settings.toolbar", "settings.toolbar_hint"),
                (
                    "settings.section.selection_popup",
                    "annotate.popup.customize_hint",
                ),
                (
                    "annotate.popup.picker_icon",
                    "annotate.popup.picker_icon_hint",
                ),
                (
                    "annotate.popup.remember_color",
                    "annotate.popup.remember_color_hint",
                ),
                (
                    "annotate.popup.colored_icons",
                    "annotate.popup.colored_icons_hint",
                ),
            ],
            Self::PrintAndLinks => &[
                ("settings.print_scaling", "settings.print_scaling_hint"),
                (
                    "settings.print_annotations",
                    "settings.print_annotations_hint",
                ),
                ("settings.ref_preview", "settings.ref_preview_hint"),
                (
                    "settings.ref_preview_max_width",
                    "settings.ref_preview_max_width_hint",
                ),
                ("settings.url_hover_style", "settings.url_hover_style_hint"),
                ("settings.url_color_https", "settings.url_hover_colors"),
                ("settings.url_color_http", "settings.url_hover_colors"),
                ("settings.url_color_host", "settings.url_hover_colors"),
                ("settings.url_color_path", "settings.url_hover_colors"),
                ("settings.url_color_query", "settings.url_hover_colors"),
            ],
            Self::Shortcuts => &[("settings.shortcuts", "settings.shortcuts_hint")],
            Self::Help => &[
                ("settings.show_tips", "settings.show_tips_hint"),
                ("settings.guide", "settings.guide_hint"),
            ],
            Self::Advanced => &[
                ("settings.link_protocols", "settings.link_protocols_hint"),
                (
                    "settings.ref_preview_delay",
                    "settings.ref_preview_delay_hint",
                ),
                (
                    "settings.ref_preview_max_width",
                    "settings.ref_preview_max_width_hint",
                ),
                ("settings.packs.index_url", "settings.packs.index_url_hint"),
                ("settings.packs.actions", "settings.packs.actions_hint"),
                ("settings.bionic", "settings.bionic_hint"),
                ("settings.synctex", "settings.synctex_hint"),
                ("settings.neural_voice", "settings.neural_voice_hint"),
                ("settings.watch", "settings.watch_hint"),
                ("settings.workspace_rules", "settings.workspace_rules_hint"),
                ("settings.control_channel", "settings.control_channel_hint"),
                (
                    "settings.control_channel_mode",
                    "settings.control_channel_mode_hint",
                ),
                ("settings.ai.consent", "settings.ai.consent_hint"),
                ("settings.ai.provider", "settings.ai.provider_hint"),
                ("settings.ai.endpoint", "settings.ai.endpoint_hint"),
                ("settings.ai.model", "settings.ai.model_hint"),
                ("settings.ai.api_key", "settings.ai.api_key_hint"),
                ("settings.ai.redact", "settings.ai.redact_hint"),
                ("settings.ai.budget", "settings.ai.budget_hint"),
                ("settings.lens.online", "settings.lens.online_hint"),
                ("settings.cad.mode", "settings.cad.mode_hint"),
                ("settings.cad.background", "settings.cad.background_hint"),
                ("settings.cad.weights", "settings.cad.weights_hint"),
                ("settings.tsa.consent", "settings.tsa.consent_hint"),
                ("settings.tsa.url", "settings.tsa.url_hint"),
                ("settings.toml_inspector", "settings.toml_inspector_hint"),
            ],
            Self::About => &[
                ("about.version_label", "about.version_hint"),
                (
                    "settings.update_notifications",
                    "settings.update_notifications_hint",
                ),
                ("about.updates_title", "about.updates_hint"),
                ("settings.offline_mode", "settings.offline_mode_hint"),
                ("about.card.diagnostics", "about.diag.subtitle"),
                ("about.action.whats_new", "about.resource.releases_desc"),
            ],
        }
    }

    /// Card titles belonging to this section, so searching a card heading matches its rows.
    const fn card_title_keys(self) -> &'static [&'static str] {
        match self {
            Self::Appearance => &["settings.section.appearance"],
            Self::Reading => &[
                "settings.group.reading_colors",
                "settings.group.reflow_books",
                "settings.group.reading_aids",
            ],
            Self::Dictionary => &[
                "settings.dict.group_style",
                "settings.dict.group_typography",
                "settings.dict.group_storage",
                "settings.dict.group_bookmarks",
            ],
            Self::TabsAndPanes => &[
                "settings.section.tabs",
                "settings.group.panes_and_workspaces",
            ],
            Self::HomePage => &["settings.section.home"],
            Self::Annotations => &[
                "settings.section.annotation",
                "settings.section.selection_popup",
                "settings.section.modes",
                "settings.section.laser_pointer",
            ],
            Self::PrintAndLinks => &["settings.section.print", "settings.section.links"],
            Self::Shortcuts => &["settings.section.shortcuts"],
            Self::Help => &["settings.section.help"],
            Self::Advanced => &[
                "settings.section.links_security",
                "settings.section.packs",
                "settings.section.advanced",
                "settings.section.ai_pro",
                "settings.group.toml_inspector",
            ],
            Self::About => &[
                "about.card.application",
                "about.card.updates",
                "about.card.diagnostics",
                "about.card.resources",
                "about.card.privacy",
            ],
        }
    }

    /// Returns whether the section's localized title matches `needle`.
    fn title_matches(self, needle: &str) -> bool {
        matches_query(&t!(self.title_key()), needle)
    }

    /// Returns whether any title, card heading, row, or shortcut command in this section matches `needle`.
    fn matches_query(self, needle: &str) -> bool {
        if self.title_matches(needle) {
            return true;
        }
        if self
            .card_title_keys()
            .iter()
            .any(|title| matches_query(&t!(title), needle))
        {
            return true;
        }
        if self.row_keys().iter().any(|(label, hint)| {
            matches_query(&t!(label), needle) || matches_query(&t!(hint), needle)
        }) {
            return true;
        }
        if self == Self::Shortcuts {
            return any_shortcut_matches(&keymap::current(), needle);
        }
        false
    }
}

/// Structural memoization key for the right-hand content pane.
///
/// Rebuilding the right pane only when `section` or trimmed `query` changes ensures that
/// unrelated `live` settings writes (dragging sliders, editing number inputs, typing hex colours)
/// never reconstruct the view tree or drop keyboard focus.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ContentKey {
    section: SettingsSection,
    query: String,
}

/// Whether a row is the first inside a card or separated from the previous row by a hairline border.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowDivider {
    /// Topmost row in a card (no top hairline).
    First,
    /// Subsequent row with a 1 px hairline divider above it.
    Divided,
}

/// Visual tone for shortcut keycaps, matching `Scope::Window` vs `Scope::Page`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeycapScope {
    /// Window-wide shortcut keycap.
    Window,
    /// Quieter page-canvas shortcut keycap.
    Page,
}

/// A single setting row definition before card assembly and optional search filtering.
struct RowItem {
    label: &'static str,
    hint: &'static str,
    control: AnyElement,
}

impl RowItem {
    fn new(label: &'static str, hint: &'static str, control: impl IntoElement) -> Self {
        Self {
            label,
            hint,
            control: control.into_element(),
        }
    }
}

/// Presentation container for the settings UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsHost {
    /// Standalone native OS window with system title bar (minimize, maximize, close).
    StandaloneWindow,
    /// Centered in-window modal fallback (used when no desktop multi-window host is available, e.g. headless tests).
    ModalFallback,
}

/// Handle managing the Settings window, opening a movable native OS window on desktop platforms
/// and falling back to an in-window modal dialog where multi-window hosting is unavailable.
#[derive(Clone, Copy)]
pub(crate) struct SettingsWindow {
    /// Whether the in-window modal fallback dialog is currently open.
    fallback_open: Signal<bool>,
    /// Live reference to the standalone OS Settings window while it is open.
    detached: Stored<Option<WindowRef>>,
    /// Hosting window that owns this handle, focused when handing over to a main-window dialog.
    host_window: Stored<WindowRef>,
    /// Active section requested when opening Settings (for example jumping directly to About).
    requested_section: Signal<SettingsSection>,
    /// Revision counter incremented on programmatic section jumps so an already-open Settings
    /// window switches immediately.
    section_jump_rev: Signal<u64>,
}

impl SettingsWindow {
    /// Creates a closed settings handle bound to the current window.
    pub(crate) fn new() -> Self {
        Self {
            fallback_open: signal(false),
            detached: stored(None),
            host_window: stored(current_window()),
            requested_section: signal(SettingsSection::default()),
            section_jump_rev: signal(0),
        }
    }

    /// Returns whether the in-window modal fallback dialog is currently open.
    ///
    /// When Settings is open in its own standalone OS window, this returns `false` so the main
    /// window's PDF canvas stays visible and interactive beside Settings.
    pub(crate) fn is_modal_open(self) -> bool {
        self.fallback_open.get()
    }

    /// Opens Settings in a standalone movable OS window with native Minimize, Maximize, and Close
    /// controls, raising the existing window if already open. Falls back to the in-window modal
    /// dialog when no desktop multi-window host is available.
    pub(crate) fn open(
        self,
        live: Live,
        theme_choice: Signal<ThemeChoice>,
        updater: crate::updater::UpdaterState,
        choose: impl Fn(CommandId) + Copy + 'static,
    ) {
        self.open_with_section(live, theme_choice, updater, None, choose);
    }

    /// Opens Settings directly to the **About** section (or focuses Settings and switches to About
    /// if the Settings window is already open).
    pub(crate) fn open_about(
        self,
        live: Live,
        theme_choice: Signal<ThemeChoice>,
        updater: crate::updater::UpdaterState,
        choose: impl Fn(CommandId) + Copy + 'static,
    ) {
        self.open_with_section(
            live,
            theme_choice,
            updater,
            Some(SettingsSection::About),
            choose,
        );
    }

    fn open_with_section(
        self,
        live: Live,
        theme_choice: Signal<ThemeChoice>,
        updater: crate::updater::UpdaterState,
        section: Option<SettingsSection>,
        choose: impl Fn(CommandId) + Copy + 'static,
    ) {
        if let Some(target) = section {
            self.requested_section.set(target);
            self.section_jump_rev.update(|r| *r = r.wrapping_add(1));
        }
        if let Some(existing) = self.detached.get() {
            existing.focus();
            return;
        }

        let win = nsh_core::element::desktop::window()
            .id("settings")
            .kind(WindowKind::Normal)
            .title(move || t!("settings.window_title"))
            .default_size(size(px(STANDALONE_WIDTH), px(STANDALONE_HEIGHT)))
            .restore_bounds(true)
            .on_open_change(move |event: &OpenChange| {
                if event.open {
                    crate::app_icon::apply_current_window_icon(live);
                } else {
                    let _ = self.detached.try_with(|slot| *slot = None);
                }
            })
            .content(move || {
                crate::ui_theme_bridge::provide_ecclesia_nsh_ui_theme();
                spawn(async move {
                    next_frame().await;
                    crate::app_icon::apply_current_window_icon(live);
                });
                let close = move || self.close();
                let hand_over = move |id: CommandId| {
                    self.close();
                    if let Some(host) = self.host_window.try_with(|w| w.clone()) {
                        host.focus();
                    }
                    choose(id);
                };
                let shortcut_capture = signal(false);
                let in_fields = KeyOptions {
                    when: When::Always,
                    ..KeyOptions::default()
                };
                on_key_with("escape", in_fields, move |_| {
                    if shortcut_capture.get_untracked() {
                        shortcut_capture.set(false);
                    } else {
                        close();
                    }
                });
                let body = settings_body(
                    live,
                    theme_choice,
                    updater,
                    self.requested_section,
                    self.section_jump_rev,
                    hand_over,
                    close,
                    SettingsHost::StandaloneWindow,
                    shortcut_capture,
                );
                view()
                    .flex_1()
                    .direction(move || live.read(crate::l10n::direction))
                    .bg(move || theme().background)
                    .child(body)
            });

        match open_window(win) {
            Some(window_ref) => {
                let _ = self.detached.replace(Some(window_ref));
                self.fallback_open.set(false);
            }
            None => {
                self.fallback_open.set(true);
            }
        }
    }

    /// Closes Settings, whether presented as a standalone OS window or an in-window modal fallback.
    pub(crate) fn close(self) {
        let _ = self.fallback_open.try_set(false);
        if let Some(window) = self.detached.try_with(Option::take).flatten() {
            window.close();
        }
    }

    /// Renders the centered in-window modal fallback dialog when multi-window hosting is unavailable.
    pub(crate) fn fallback_dialog(
        self,
        live: Live,
        theme_choice: Signal<ThemeChoice>,
        updater: crate::updater::UpdaterState,
        choose: impl Fn(CommandId) + Copy + 'static,
    ) -> impl IntoElement {
        let close = move || self.close();
        let hand_over = move |id: CommandId| {
            close();
            choose(id);
        };
        let shortcut_capture = signal(false);
        let cancel = move || {
            if shortcut_capture.get_untracked() {
                shortcut_capture.set(false);
            } else {
                close();
            }
        };
        let body = settings_body(
            live,
            theme_choice,
            updater,
            self.requested_section,
            self.section_jump_rev,
            hand_over,
            close,
            SettingsHost::ModalFallback,
            shortcut_capture,
        );
        list_dialog(
            t!("settings.title"),
            cancel,
            card(body).w(px(DIALOG_WIDTH)).h(px(DIALOG_HEIGHT)),
        )
    }
}

/// Shared two-pane settings layout (left navigation sidebar + scrollable right content pane).
#[allow(clippy::too_many_arguments)]
fn settings_body(
    live: Live,
    theme_choice: Signal<ThemeChoice>,
    updater: crate::updater::UpdaterState,
    requested_section: Signal<SettingsSection>,
    section_jump_rev: Signal<u64>,
    hand_over: impl Fn(CommandId) + Copy + 'static,
    close: impl Fn() + Copy + 'static,
    host: SettingsHost,
    shortcut_capture: Signal<bool>,
) -> View {
    let initial = requested_section.get_untracked();
    let active_section = signal(initial);
    let search_query = signal(String::new());
    let content_key = signal(ContentKey {
        section: initial,
        query: String::new(),
    });
    let last_jump = stored(section_jump_rev.get_untracked());

    effect(move || {
        let rev = section_jump_rev.get();
        if last_jump.replace(rev) != rev {
            active_section.set(requested_section.get_untracked());
            search_query.set(String::new());
        }
    });

    effect(move || {
        let next = ContentKey {
            section: active_section.get(),
            query: search_query.with(|q| q.trim().to_owned()),
        };
        if content_key.with_untracked(|cur| *cur != next) {
            content_key.set(next);
            shortcut_capture.set(false);
        }
    });

    let right_pane = view()
        .flex_1()
        .min_w(px(0.0))
        .bg(move || theme().background)
        .child(
            crate::scroll_bar::popup_scroll(view().w_full().px(px(28.0)).py(px(24.0)).child(
                dynamic(move || {
                    let key = content_key.get();
                    untracked(move || {
                        content_view(
                            &key,
                            live,
                            theme_choice,
                            updater,
                            hand_over,
                            close,
                            host,
                            shortcut_capture,
                        )
                    })
                    .into_element()
                }),
            ))
            .flex_1(),
        );

    view()
        .flex_1()
        .flex_row()
        .min_h(px(0.0))
        .child(sidebar(live, active_section, search_query))
        .child(right_pane)
}

/// Subtle muted group caption in the settings sidebar.
fn sidebar_group_label(key: &'static str) -> View {
    view().px(px(8.0)).pt(px(8.0)).pb(px(4.0)).child(
        text(move || t!(key))
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || theme().muted_foreground),
    )
}

/// Left sidebar with Settings title, live search bar, grouped section list (General vs. Advanced), and footer.
fn sidebar(
    live: Live,
    active_section: Signal<SettingsSection>,
    search_query: Signal<String>,
) -> View {
    let nav_list = dynamic(move || {
        let icon_px = crate::toolbar_icons::sidebar_icon_size(live);
        let sidebar_style = crate::shell::app_menu::SidebarIconStyle::from_live(live);
        untracked(move || {
            let mut list = view()
                .gap(px(2.0))
                .px(px(10.0))
                .py(px(4.0))
                .child(sidebar_group_label("settings.nav.general"));
            for section in SettingsSection::GENERAL {
                list = list.child(sidebar_row(
                    live,
                    section,
                    active_section,
                    search_query,
                    icon_px,
                    sidebar_style,
                ));
            }
            list = list
                .child(
                    view()
                        .my(px(8.0))
                        .mx(px(8.0))
                        .h(px(1.0))
                        .bg(move || theme().border),
                )
                .child(sidebar_group_label("settings.nav.advanced"));
            for section in SettingsSection::ADVANCED {
                list = list.child(sidebar_row(
                    live,
                    section,
                    active_section,
                    search_query,
                    icon_px,
                    sidebar_style,
                ));
            }
            list.into_element()
        })
    });

    let header = view()
        .px(px(16.0))
        .pt(px(18.0))
        .pb(px(12.0))
        .gap(px(10.0))
        .child(
            text(move || t!("settings.title"))
                .text_size(px(16.0))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().sidebar_foreground),
        )
        .child(search_field(live, search_query));

    let footer = view()
        .p(px(12.0))
        .gap(px(8.0))
        .border_t_1()
        .border_t_color(move || theme().border)
        .child(
            text(move || t!("settings.saved_as_you_go"))
                .text_size(px(12.5))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            button()
                .accessibility_label(t!("settings.open_file"))
                .on_press(open_settings_file)
                .h(px(30.0))
                .px(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .items_center()
                .justify_center()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .hover(|s| s.bg(move || theme().sidebar_accent))
                .focus_visible(|s| s.border_color(move || theme().ring))
                .child(
                    text(move || t!("settings.open_file"))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().sidebar_foreground),
                ),
        );

    view()
        .w(px(SIDEBAR_WIDTH))
        .flex_shrink_0()
        .bg(move || theme().sidebar)
        .border_r_1()
        .border_r_color(move || theme().border)
        .child(header)
        .child(crate::scroll_bar::popup_scroll(nav_list).flex_1())
        .child(footer)
}

/// Search field in the sidebar header that filters across all settings live.
fn search_field(live: Live, search_query: Signal<String>) -> View {
    let has_query = move || search_query.with(|q| !q.is_empty());
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(move || px((crate::toolbar_icons::sidebar_icon_size(live) + 12.0).max(34.0)))
        .px(px(8.0))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(dynamic(move || {
            let icon_px = crate::toolbar_icons::sidebar_icon_size(live).clamp(16.0, 26.0);
            untracked(move || {
                shell_icon(ShellIcon::RailSearch, icon_px, move || {
                    if crate::toolbar_icons::active_color_mode(live).is_luminous() {
                        crate::toolbar_icons::semantic_shell_icon_color(
                            ShellIcon::RailSearch,
                            crate::toolbar_icons::IconColorState::Normal,
                        )
                    } else {
                        theme().muted_foreground
                    }
                })
                .into_element()
            })
        }))
        .child(
            input()
                .flex_1()
                .min_w(px(0.0))
                .placeholder(t!("settings.search_placeholder"))
                .label(t!("settings.search_placeholder"))
                .text_size(px(13.5))
                .text_color(move || theme().foreground)
                .value(move || search_query.get())
                .on_change(move |value: &str| search_query.set(value.to_owned())),
        )
        .child(when(has_query, move || {
            crate::shell::app_menu::close_x_button(
                t!("settings.search_clear"),
                18.0,
                10.0,
                9.0,
                move || search_query.set(String::new()),
            )
        }))
}

/// One section row in the left sidebar with a clean rounded active fill and minimal left inset.
fn sidebar_row(
    live: Live,
    section: SettingsSection,
    active_section: Signal<SettingsSection>,
    search_query: Signal<String>,
    icon_px: f32,
    sidebar_style: crate::shell::app_menu::SidebarIconStyle,
) -> View {
    let active =
        move || search_query.with(|q| q.trim().is_empty()) && active_section.get() == section;
    let row_h = (icon_px + 14.0).max(SIDEBAR_ROW_HEIGHT);
    let jewel_active = section
        .icon_accent()
        .adaptive(crate::toolbar_icons::IconColorState::Normal);
    let jewel_rest = section
        .icon_accent()
        .adaptive(crate::toolbar_icons::IconColorState::Subtle);
    view()
        .h(px(row_h))
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(8.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .role(AccessibilityRole::Button)
        .label(t!(section.title_key()))
        .accessibility_state(move || AccessibilityState {
            selected: active(),
            ..AccessibilityState::default()
        })
        .style_when(active, |s| s.bg(move || theme().accent))
        .hover(|s| s.bg(move || theme().sidebar_accent))
        .on_press(move || {
            active_section.set(section);
            search_query.set(String::new());
        })
        .child(shell_icon(
            section.icon(sidebar_style),
            icon_px,
            move || {
                if crate::toolbar_icons::active_color_mode(live).is_luminous() {
                    if active() { jewel_active } else { jewel_rest }
                } else if active() {
                    theme().foreground
                } else {
                    theme().muted_foreground
                }
            },
        ))
        .child(
            text(move || t!(section.title_key()))
                .flex_1()
                .number_of_lines(1u32)
                .text_size(px(13.5))
                .style_when(active, |s| s.font_weight(FontWeight::SEMIBOLD))
                .text_color(move || {
                    if active() {
                        theme().foreground
                    } else {
                        theme().muted_foreground
                    }
                }),
        )
}

/// Renders either the active section's cards or live search results across every section.
#[allow(clippy::too_many_arguments)]
fn content_view(
    key: &ContentKey,
    live: Live,
    theme_choice: Signal<ThemeChoice>,
    updater: crate::updater::UpdaterState,
    hand_over: impl Fn(CommandId) + Copy + 'static,
    close: impl Fn() + Copy + 'static,
    host: SettingsHost,
    shortcut_capture: Signal<bool>,
) -> View {
    let mut page = view().w_full().gap(px(22.0));
    if key.query.is_empty() {
        page = page.child(page_heading(
            key.section.title_key(),
            key.section.summary_key(),
            host,
            close,
        ));
        for card_view in section_cards(
            key.section,
            None,
            live,
            theme_choice,
            updater,
            hand_over,
            shortcut_capture,
        ) {
            page = page.child(card_view);
        }
        return page;
    }

    let needle = key.query.to_lowercase();
    page = page.child(page_heading(
        "settings.search_results",
        "settings.search_results_hint",
        host,
        close,
    ));

    let mut matched_cards = 0usize;
    for section in SettingsSection::ALL {
        if !section.matches_query(&needle) {
            continue;
        }
        let row_filter = if section.title_matches(&needle) {
            None
        } else {
            Some(needle.as_str())
        };
        for card_view in section_cards(
            section,
            row_filter,
            live,
            theme_choice,
            updater,
            hand_over,
            shortcut_capture,
        ) {
            matched_cards += 1;
            page = page.child(card_view);
        }
    }

    if matched_cards == 0 {
        let display_query = key.query.clone();
        page = page.child(
            view()
                .rounded(px(CARD_RADIUS))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .px(px(20.0))
                .py(px(24.0))
                .child(
                    text(move || t!("settings.search_no_results", query = display_query.as_str()))
                        .text_size(px(13.5))
                        .text_color(move || theme().muted_foreground),
                ),
        );
    }

    page
}

/// Page heading row: section title and summary on the left, plus an inline close button in modal fallback mode.
fn page_heading(
    title_key: &'static str,
    summary_key: &'static str,
    host: SettingsHost,
    close: impl Fn() + Copy + 'static,
) -> View {
    let heading = view()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(16.0))
        .pb(px(4.0))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(6.0))
                .child(
                    text(move || t!(title_key))
                        .text_size(px(24.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(px(-0.4))
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!(summary_key))
                        .text_size(px(13.5))
                        .text_color(move || theme().muted_foreground),
                ),
        );
    match host {
        SettingsHost::StandaloneWindow => heading,
        SettingsHost::ModalFallback => heading.child(close_button(close)),
    }
}

/// Top-right close icon button for the settings pane.
fn close_button(close: impl Fn() + 'static) -> impl IntoElement {
    crate::shell::app_menu::close_x_button(
        t!("tabs.properties.close"),
        28.0,
        13.0,
        CONTROL_RADIUS,
        close,
    )
}

/// Builds the grouped cards for one section, optionally filtering rows by a lowercase search query.
fn section_cards(
    section: SettingsSection,
    query: Option<&str>,
    live: Live,
    theme_choice: Signal<ThemeChoice>,
    updater: crate::updater::UpdaterState,
    hand_over: impl Fn(CommandId) + Copy + 'static,
    shortcut_capture: Signal<bool>,
) -> Vec<View> {
    match section {
        SettingsSection::Appearance => appearance_cards(live, theme_choice, query),
        SettingsSection::Reading => reading_cards(live, query),
        SettingsSection::Dictionary => dictionary_cards(live, query),
        SettingsSection::TabsAndPanes => tabs_and_panes_cards(live, query),
        SettingsSection::HomePage => home_cards(live, query),
        SettingsSection::Annotations => annotations_cards(live, query),
        SettingsSection::PrintAndLinks => print_and_links_cards(live, query),
        SettingsSection::Shortcuts => shortcuts_cards(live, query, shortcut_capture),
        SettingsSection::Help => help_cards(live, hand_over, query),
        SettingsSection::Advanced => advanced_cards(live, query),
        SettingsSection::About => about_cards(live, updater, query),
    }
}

/// Case-insensitive substring match helper for live settings search.
fn matches_query(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(needle)
}

/// Opens `settings.toml` in the system's default editor.
fn open_settings_file() {
    if let Some(path) = settings::file_to_edit() {
        spawn(async move {
            if let Err(err) = open_path(path).await {
                log::warn!("settings: can't open the settings file: {err}");
            }
        });
    }
}

/// Builds a grouped card from `items`, filtering rows when `query` is `Some` and does not match the card title.
fn card_from_rows(
    title_key: &'static str,
    query: Option<&str>,
    items: Vec<RowItem>,
) -> Option<View> {
    let row_query = query.filter(|needle| !matches_query(&t!(title_key), needle));
    let filtered: Vec<RowItem> = match row_query {
        None => items,
        Some(needle) => items
            .into_iter()
            .filter(|item| {
                matches_query(&t!(item.label), needle) || matches_query(&t!(item.hint), needle)
            })
            .collect(),
    };
    if filtered.is_empty() {
        return None;
    }
    let rows = filtered
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let divider = if idx == 0 {
                RowDivider::First
            } else {
                RowDivider::Divided
            };
            card_row(divider, item.label, item.hint, item.control)
        })
        .collect();
    Some(settings_card(title_key, rows))
}

/// A titled group of hairline-divided rows inside a rounded popover card.
fn settings_card(title_key: &'static str, rows: Vec<View>) -> View {
    let mut body = view()
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().popover)
        .overflow_hidden();
    for row in rows {
        body = body.child(row);
    }
    view()
        .gap(px(8.0))
        .child(
            text(move || t!(title_key))
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().muted_foreground),
        )
        .child(body)
}

/// A setting row inside a card: label and description on the left, control on the right.
fn card_row(
    divider: RowDivider,
    label: &'static str,
    hint: &'static str,
    control: impl IntoElement,
) -> View {
    let base = view()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .px(px(16.0))
        .py(px(12.0));
    let styled = match divider {
        RowDivider::First => base,
        RowDivider::Divided => base.border_t_1().border_t_color(move || theme().border),
    };
    styled
        .child(
            view()
                .flex_1()
                .min_w(px(200.0))
                .gap(px(2.0))
                .child(
                    text(move || t!(label))
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!(hint))
                        .text_size(px(13.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            view()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_end()
                .child(control),
        )
}

// ---------------------------------------------------------------------------
// Section 1: Appearance
// ---------------------------------------------------------------------------

fn appearance_cards(
    live: Live,
    theme_choice: Signal<ThemeChoice>,
    query: Option<&str>,
) -> Vec<View> {
    let apply_choice = move |next: ThemeChoice| {
        theme_choice.set(next);
        themes::apply(next);
        themes::save(next);
    };

    let appearance_bar = [
        (Appearance::System, "appearance.system"),
        (Appearance::Light, "appearance.light"),
        (Appearance::Dark, "appearance.dark"),
    ]
    .into_iter()
    .fold(segmented(), |row, (mode, label)| {
        row.child(segment(
            label,
            move || theme_choice.get().appearance == mode,
            move || {
                let next = theme_choice.get_untracked().with_appearance(mode);
                apply_choice(next);
            },
        ))
    });

    let theme_open = signal(false);
    let theme_trigger = button()
        .accessibility_label(t!("settings.theme"))
        .h(px(34.0))
        .min_w(px(210.0))
        .max_w(px(250.0))
        .px_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(dynamic(move || {
            let current = theme_choice.get();
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(themes::swatch_of(current.family, current.contrast))
                .child(
                    text(current.family.name())
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().popover_foreground),
                )
        }))
        .child(view().flex_shrink(0.0).child(dropdown_arrow()));

    let theme_picker = popover()
        .open(move || Some(theme_open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                theme_open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(theme_trigger)
        .child({
            let list = dynamic(move || {
                let current = theme_choice.get();
                themes::FAMILIES
                    .iter()
                    .fold(view().gap(px(2.0)), |col, family| {
                        let selected = current.family == family;
                        col.child(
                            button()
                                .accessibility_label(family.name())
                                .on_press(move || {
                                    let mut next = theme_choice.get_untracked();
                                    next.family = family;
                                    if let Some(app) = family.preferred_appearance {
                                        next.appearance = app;
                                    }
                                    apply_choice(next);
                                    theme_open.set(false);
                                })
                                .w_full()
                                .h(px(32.0))
                                .px_2p5()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .rounded(px(6.0))
                                .bg(move || {
                                    if selected {
                                        theme().accent
                                    } else {
                                        Hsla::transparent_black().into()
                                    }
                                })
                                .hover(|s| s.bg(move || theme().accent))
                                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .child(themes::swatch_of(family, current.contrast))
                                        .child(
                                            text(family.name())
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(if selected {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(move || theme().foreground),
                                        ),
                                )
                                .child(
                                    view()
                                        .w(px(14.0))
                                        .h(px(14.0))
                                        .items_center()
                                        .justify_center()
                                        .child(when(
                                            move || selected,
                                            move || check_mark(13.0, move || theme().primary),
                                        )),
                                ),
                        )
                    })
            });
            view()
                .w(px(240.0))
                .p(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(crate::scroll_bar::popup_scroll(list).max_h(px(280.0)))
        });

    let rows = vec![
        RowItem::new("settings.theme", "settings.theme_hint", theme_picker),
        RowItem::new(
            "settings.appearance",
            "settings.appearance_hint",
            appearance_bar,
        ),
        RowItem::new(
            "settings.high_contrast",
            "settings.high_contrast_hint",
            on_off(
                "settings.high_contrast",
                move || theme_choice.get().contrast == themes::Contrast::High,
                move |on| {
                    let mut next = theme_choice.get_untracked();
                    next.contrast = if on {
                        themes::Contrast::High
                    } else {
                        themes::Contrast::Standard
                    };
                    apply_choice(next);
                },
            ),
        ),
        RowItem::new(
            "settings.language",
            "settings.language_hint",
            language_choice(live),
        ),
        RowItem::new(
            "settings.ui_font_family",
            "settings.ui_font_family_hint",
            system_font_picker(
                live,
                themes::UI_FONT_FAMILY,
                "settings.ui_font_family",
                "settings.ui_font_default",
            ),
        ),
        RowItem::new(
            "settings.ui_font_size",
            "settings.ui_font_size_hint",
            number_field(
                live,
                "settings.ui_font_size",
                themes::UI_FONT_SIZE,
                themes::DEFAULT_UI_FONT_SIZE,
                (themes::MIN_UI_FONT_SIZE, themes::MAX_UI_FONT_SIZE),
                1.0,
                "settings.unit.pixels",
            ),
        ),
        RowItem::new(
            "settings.ui_zoom",
            "settings.ui_zoom_hint",
            number_field(
                live,
                "settings.ui_zoom",
                themes::UI_ZOOM,
                themes::DEFAULT_UI_ZOOM_PCT,
                (themes::MIN_UI_ZOOM_PCT, themes::MAX_UI_ZOOM_PCT),
                10.0,
                "settings.unit.percent",
            ),
        ),
        RowItem::new(
            "settings.follow_system_contrast",
            "settings.follow_system_contrast_hint",
            on_off(
                "settings.follow_system_contrast",
                move || live.read(|s| s.flag(themes::FOLLOW_SYSTEM_CONTRAST).unwrap_or(true)),
                move |on| {
                    live.change(|s| {
                        s.set_flag(themes::FOLLOW_SYSTEM_CONTRAST, (!on).then_some(false));
                    });
                },
            ),
        ),
        RowItem::new(
            "settings.page_number_font_size",
            "settings.page_number_font_size_hint",
            number_field(
                live,
                "settings.page_number_font_size",
                PAGE_NUMBER_FONT_SIZE,
                f64::from(DEFAULT_PAGE_NUMBER_FONT_SIZE),
                (
                    f64::from(MIN_PAGE_NUMBER_FONT_SIZE),
                    f64::from(MAX_PAGE_NUMBER_FONT_SIZE),
                ),
                1.0,
                "settings.unit.pixels",
            ),
        ),
        RowItem::new(
            "settings.page_number_format",
            "settings.page_number_format_hint",
            PageNumberFormat::ALL
                .into_iter()
                .fold(segmented(), |bar, choice| {
                    bar.child(segment(
                        choice.label_key(),
                        move || live.read(PageNumberFormat::from_settings) == choice,
                        move || {
                            live.change(|s| {
                                s.set_text(PAGE_NUMBER_FORMAT, choice.setting_value());
                            });
                        },
                    ))
                }),
        ),
        RowItem::new(
            "settings.sidebar_width",
            "settings.sidebar_width_hint",
            optional_number_field(
                live,
                "settings.sidebar_width",
                SIDEBAR_MAX_WIDTH_PCT,
                format_setting_number(f64::from(LEFT_DRAWER_DEFAULT_MAX_PCT)),
                (
                    f64::from(LEFT_DRAWER_MIN_MAX_PCT),
                    f64::from(LEFT_DRAWER_MAX_MAX_PCT),
                ),
                "settings.unit.percent",
            ),
        ),
        RowItem::new(
            "settings.sidebar_height",
            "settings.sidebar_height_hint",
            optional_number_field(
                live,
                "settings.sidebar_height",
                SIDEBAR_HEIGHT_PX,
                t!("settings.sidebar_height_default"),
                (
                    f64::from(SIDEBAR_MIN_HEIGHT_PX),
                    f64::from(SIDEBAR_MAX_HEIGHT_PX),
                ),
                "settings.unit.pixels",
            ),
        ),
        RowItem::new(
            "settings.sidebar_favorites_label",
            "settings.sidebar_favorites_label_hint",
            FavoritesLabelStyle::ALL
                .into_iter()
                .fold(segmented(), |bar, choice| {
                    bar.child(segment(
                        choice.settings_option_key(),
                        move || live.read(FavoritesLabelStyle::from_settings) == choice,
                        move || {
                            live.change(|s| {
                                s.set_text(SIDEBAR_FAVORITES_LABEL, choice.setting_value());
                            });
                        },
                    ))
                }),
        ),
        RowItem::new(
            "settings.app_icon",
            "settings.app_icon_hint",
            app_icon_picker(live),
        ),
        RowItem::new(
            "settings.file_type_icons",
            "settings.file_type_icons_hint",
            file_type_icon_pack_picker(live),
        ),
        RowItem::new(
            "settings.pro_tools_icon_pack",
            "settings.pro_tools_icon_pack_hint",
            ProToolIconPack::ALL
                .into_iter()
                .fold(segmented().max_w(px(400.0)), |bar, choice| {
                    bar.child(segment(
                        choice.label_key(),
                        move || live.read(ProToolIconPack::from_settings) == choice,
                        move || {
                            live.change(|s| {
                                s.set_text(PRO_TOOLS_ICON_PACK, choice.setting_value());
                            });
                        },
                    ))
                }),
        ),
        RowItem::new(
            "settings.ui_icon_colors",
            "settings.ui_icon_colors_hint",
            crate::modes::toolbar_icon_color_picker(live),
        ),
        RowItem::new(
            "settings.default_viewer",
            "settings.default_viewer_hint",
            picker_button(
                move || t!("command.set_default_viewer"),
                move || crate::open::set_as_default_viewer(live),
            ),
        ),
    ];
    card_from_rows("settings.section.appearance", query, rows)
        .into_iter()
        .collect()
}

// ---------------------------------------------------------------------------
// Section 2: Reading
// ---------------------------------------------------------------------------

fn reading_cards(live: Live, query: Option<&str>) -> Vec<View> {
    let default = ruler::Style::default();
    let default_color = format!("#{:06x}", default.color);
    let color = move || {
        live.read(|s| s.text(RULER_COLOR).map(str::to_ascii_lowercase))
            .unwrap_or_else(|| default_color.clone())
    };
    let ruler_picker_open = signal(false);
    let default_ruler_rgb = default.color;
    let swatches = {
        let mut row = RULER_COLORS.iter().fold(
            view().flex_row().items_center().gap_2(),
            |swatches, &(hex, name)| {
                let color = color.clone();
                swatches.child(
                    toggle()
                        .pressed(move || color() == hex)
                        .accessibility_label(t!(name))
                        .on_change(move |_: &bool| {
                            live.change(|s| {
                                let is_default = hex == format!("#{:06x}", default.color);
                                s.set_text(RULER_COLOR, (!is_default).then_some(hex));
                            });
                        })
                        .size(px(26.0))
                        .rounded_full()
                        .bg(Hsla::parse_hex(hex).expect("a built-in colour"))
                        .border_1()
                        .border_color(move || theme().border)
                        .pressed_style(|s| s.border_2().border_color(move || theme().foreground))
                        .focus_visible(|s| s.border_2().border_color(move || theme().ring)),
                )
            },
        );
        let ruler_picker_trigger = button()
            .accessibility_label(t!(
                "settings.reading_pick_color",
                name = t!("settings.ruler_color")
            ))
            .w(px(28.0))
            .h(px(28.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(move || {
                if ruler_picker_open.get() {
                    theme().ring
                } else {
                    theme().input
                }
            })
            .bg(move || {
                if ruler_picker_open.get() {
                    theme().accent
                } else {
                    theme().background
                }
            })
            .items_center()
            .justify_center()
            .hover(|s| s.bg(move || theme().accent))
            .focus_visible(|s| s.border_2().border_color(move || theme().ring))
            .child(dynamic(move || {
                let icon = live.read(selected_picker_icon);
                picker_icon_glyph(icon, 16.0)
            }));
        row = row.child(
            popover()
                .open(move || Some(ruler_picker_open.get()))
                .on_open_change(move |ev: &nsh_base::PopoverEvent| {
                    if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                        ruler_picker_open.set(next);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(px(6.0))
                .margin(px(8.0))
                .trigger(ruler_picker_trigger)
                .child(
                    view()
                        .w(px(300.0))
                        .p(px(12.0))
                        .gap_2()
                        .rounded(px(10.0))
                        .bg(move || theme().popover)
                        .border_1()
                        .border_color(move || theme().border)
                        .shadow_lg()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    text(move || t!("settings.ruler_color"))
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(
                                    button()
                                        .accessibility_label(t!("settings.reading_picker_done"))
                                        .on_press(move || ruler_picker_open.set(false))
                                        .h(px(24.0))
                                        .px_2()
                                        .rounded(px(6.0))
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(move || theme().accent))
                                        .child(
                                            text(move || t!("settings.reading_picker_done"))
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        )
                        .child(nsh_full_picker(
                            FullPickerConfig {
                                area_height: 132.0,
                                show_alpha: false,
                            },
                            move || {
                                live.read(|s| {
                                    s.text(RULER_COLOR).and_then(|c| Hsla::parse_hex(c).ok())
                                })
                                .unwrap_or_else(|| {
                                    Hsla::from(nsh_core::color::rgb(default_ruler_rgb))
                                })
                            },
                            move |chosen| {
                                let hex_code = hex_from_hsla(chosen);
                                let default_hex = format!("#{:06x}", default.color);
                                live.change(|s| {
                                    s.set_text(
                                        RULER_COLOR,
                                        (hex_code != default_hex).then_some(hex_code.as_str()),
                                    );
                                });
                            },
                            || view().into_element(),
                        )),
                ),
        );
        row
    };
    let opacity_shown = signal(None::<f64>);
    let opacity = move || {
        opacity_shown.get().unwrap_or_else(|| {
            live.read(|s| s.number(RULER_OPACITY))
                .unwrap_or(f64::from(default.opacity))
        })
    };
    let scope = move || {
        live.read(|s| s.text(FOCUS_SCOPE).map(str::to_owned))
            .unwrap_or_else(|| FOCUS_SCOPES[0].0.to_owned())
    };
    let scopes = FOCUS_SCOPES.iter().fold(segmented(), |group, &(id, name)| {
        group.child(segment(
            name,
            move || scope() == id,
            move || {
                live.change(|s| s.set_text(FOCUS_SCOPE, (id != FOCUS_SCOPES[0].0).then_some(id)));
            },
        ))
    });
    let reading = Reading::new(live);
    let document_colors = DocumentColors::ALL
        .into_iter()
        .fold(segmented(), |group, colors| {
            group.child(segment(
                colors.label(),
                move || reading.document_colors() == colors,
                move || reading.set_document_colors(colors),
            ))
        });
    let contrast = move || {
        let palette = reading.custom_palette();
        let ratio = format!("{:.1}", palette.text_contrast());
        if palette.passes_aa() {
            t!("settings.reading_custom_contrast", ratio = ratio)
        } else {
            t!("settings.reading_custom_contrast_low", ratio = ratio)
        }
    };

    let colors_card = card_from_rows(
        "settings.group.reading_colors",
        query,
        vec![
            RowItem::new(
                "settings.document_colors",
                "settings.document_colors_hint",
                document_colors,
            ),
            RowItem::new(
                "settings.paper_texture",
                "settings.paper_texture_hint",
                on_off(
                    "settings.paper_texture",
                    move || live.read(|s| s.flag(PAPER_TEXTURE).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(PAPER_TEXTURE, on.then_some(true))),
                ),
            ),
            RowItem::new(
                "settings.reading_theme",
                "settings.reading_theme_hint",
                reading_theme_dropdown(reading),
            ),
            RowItem::new(
                "settings.reading_custom",
                "settings.reading_custom_hint",
                custom_reading_theme_control(live, reading, contrast),
            ),
        ],
    );

    let reflow_card = card_from_rows(
        "settings.group.reflow_books",
        query,
        vec![
            RowItem::new(
                "settings.reflow_page_size",
                "settings.reflow_page_size_hint",
                reflow_page_size_control(live),
            ),
            RowItem::new(
                "settings.reflow_margins",
                "settings.reflow_margins_hint",
                page_margins_control(
                    live,
                    MarginKeys {
                        top: REFLOW_MARGIN_TOP,
                        right: REFLOW_MARGIN_RIGHT,
                        bottom: REFLOW_MARGIN_BOTTOM,
                        left: REFLOW_MARGIN_LEFT,
                        unit: REFLOW_MARGIN_UNIT,
                    },
                ),
            ),
            RowItem::new(
                "settings.ebook_page_number_position",
                "settings.ebook_page_number_position_hint",
                EbookPageNumberPosition::ALL
                    .into_iter()
                    .fold(segmented(), |bar, pos| {
                        bar.child(segment(
                            pos.label_key(),
                            move || {
                                live.read(|s| {
                                    EbookPageNumberPosition::parse(
                                        s.text(EBOOK_PAGE_NUMBER_POSITION),
                                    )
                                }) == pos
                            },
                            move || {
                                live.change(|s| {
                                    s.set_text(EBOOK_PAGE_NUMBER_POSITION, pos.setting_value());
                                });
                            },
                        ))
                    }),
            ),
            RowItem::new(
                "settings.ebook_page_number_format",
                "settings.ebook_page_number_format_hint",
                EbookPageNumberFormat::ALL
                    .into_iter()
                    .fold(segmented(), |bar, fmt| {
                        bar.child(segment(
                            fmt.label_key(),
                            move || {
                                live.read(|s| {
                                    EbookPageNumberFormat::parse(s.text(EBOOK_PAGE_NUMBER_FORMAT))
                                }) == fmt
                            },
                            move || {
                                live.change(|s| {
                                    s.set_text(EBOOK_PAGE_NUMBER_FORMAT, fmt.setting_value());
                                });
                            },
                        ))
                    }),
            ),
            RowItem::new(
                "settings.reflow_font_size",
                "settings.reflow_font_size_hint",
                number_field(
                    live,
                    "settings.reflow_font_size",
                    REFLOW_FONT_SIZE,
                    f64::from(DEFAULT_FONT_SIZE),
                    (f64::from(*FONT_SIZES.start()), f64::from(*FONT_SIZES.end())),
                    1.0,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.markdown_font_size",
                "settings.markdown_font_size_hint",
                number_field_with_default(
                    live,
                    "settings.markdown_font_size",
                    MARKDOWN_FONT_SIZE,
                    move || f64::from(live.read(resolve_reflow_font_size_pt)),
                    (f64::from(*FONT_SIZES.start()), f64::from(*FONT_SIZES.end())),
                    1.0,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.markdown_math_font_size",
                "settings.markdown_math_font_size_hint",
                number_field_with_default(
                    live,
                    "settings.markdown_math_font_size",
                    MARKDOWN_MATH_FONT_SIZE,
                    move || f64::from(live.read(resolve_markdown_font_size_pt)),
                    (
                        f64::from(MIN_MATH_FONT_SIZE_PT),
                        f64::from(MAX_MATH_FONT_SIZE_PT),
                    ),
                    0.5,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.reflow_mono_font_size",
                "settings.reflow_mono_font_size_hint",
                number_field_with_default(
                    live,
                    "settings.reflow_mono_font_size",
                    REFLOW_MONO_FONT_SIZE,
                    move || {
                        let body = f64::from(live.read(resolve_markdown_font_size_pt));
                        ((body * f64::from(ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE))
                            * 100.0)
                            .round()
                            / 100.0
                    },
                    (6.0, f64::from(*FONT_SIZES.end())),
                    0.5,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.markdown_editor_font_size",
                "settings.markdown_editor_font_size_hint",
                number_field_with_default(
                    live,
                    "settings.markdown_editor_font_size",
                    MARKDOWN_EDITOR_FONT_SIZE,
                    move || {
                        let mono = live.read(|s| {
                            let body = resolve_markdown_font_size_pt(s);
                            resolve_mono_font_size_pt(s, body)
                        });
                        (f64::from(mono) * 100.0).round() / 100.0
                    },
                    (6.0, f64::from(*FONT_SIZES.end())),
                    0.5,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.reflow_font_family",
                "settings.reflow_font_family_hint",
                system_font_picker(
                    live,
                    REFLOW_FONT_FAMILY,
                    "settings.reflow_font_family",
                    "settings.reflow_font_default",
                ),
            ),
            RowItem::new(
                "settings.reflow_mono_font_family",
                "settings.reflow_mono_font_family_hint",
                system_font_picker(
                    live,
                    REFLOW_MONO_FONT_FAMILY,
                    "settings.reflow_mono_font_family",
                    "settings.reflow_mono_font_default",
                ),
            ),
            RowItem::new(
                "settings.markdown_preview_font_family",
                "settings.markdown_preview_font_family_hint",
                system_font_picker(
                    live,
                    MARKDOWN_PREVIEW_FONT_FAMILY,
                    "settings.markdown_preview_font_family",
                    "settings.markdown_preview_font_default",
                ),
            ),
            RowItem::new(
                "settings.markdown_editor_font_family",
                "settings.markdown_editor_font_family_hint",
                system_font_picker(
                    live,
                    MARKDOWN_EDITOR_FONT_FAMILY,
                    "settings.markdown_editor_font_family",
                    "settings.markdown_editor_font_default",
                ),
            ),
            RowItem::new(
                "settings.markdown_math_font_family",
                "settings.markdown_math_font_family_hint",
                system_font_picker(
                    live,
                    MARKDOWN_MATH_FONT_FAMILY,
                    "settings.markdown_math_font_family",
                    "settings.markdown_math_font_default",
                ),
            ),
            RowItem::new(
                "settings.markdown_margins",
                "settings.markdown_margins_hint",
                page_margins_control(
                    live,
                    MarginKeys {
                        top: MARKDOWN_MARGIN_TOP,
                        right: MARKDOWN_MARGIN_RIGHT,
                        bottom: MARKDOWN_MARGIN_BOTTOM,
                        left: MARKDOWN_MARGIN_LEFT,
                        unit: MARKDOWN_MARGIN_UNIT,
                    },
                ),
            ),
            RowItem::new(
                "settings.markdown_justify_document",
                "settings.markdown_justify_document_hint",
                on_off(
                    "settings.markdown_justify_document",
                    move || {
                        live.read(|s| s.flag(MARKDOWN_JUSTIFY_DOCUMENT))
                            .unwrap_or(false)
                    },
                    move |on| {
                        live.change(|s| {
                            s.set_flag(MARKDOWN_JUSTIFY_DOCUMENT, on.then_some(true));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.markdown_justify_paragraphs",
                "settings.markdown_justify_paragraphs_hint",
                on_off(
                    "settings.markdown_justify_paragraphs",
                    move || {
                        live.read(|s| s.flag(MARKDOWN_JUSTIFY_PARAGRAPHS))
                            .unwrap_or(false)
                    },
                    move |on| {
                        live.change(|s| {
                            s.set_flag(MARKDOWN_JUSTIFY_PARAGRAPHS, on.then_some(true));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.markdown_justify_tables",
                "settings.markdown_justify_tables_hint",
                on_off(
                    "settings.markdown_justify_tables",
                    move || {
                        live.read(|s| s.flag(MARKDOWN_JUSTIFY_TABLES))
                            .unwrap_or(false)
                    },
                    move |on| {
                        live.change(|s| {
                            s.set_flag(MARKDOWN_JUSTIFY_TABLES, on.then_some(true));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.markdown_hyphenate",
                "settings.markdown_hyphenate_hint",
                on_off(
                    "settings.markdown_hyphenate",
                    move || live.read(|s| s.flag(MARKDOWN_HYPHENATE)).unwrap_or(false),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(MARKDOWN_HYPHENATE, on.then_some(true));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.markdown_landscape_wide_tables",
                "settings.markdown_landscape_wide_tables_hint",
                on_off(
                    "settings.markdown_landscape_wide_tables",
                    move || {
                        live.read(|s| s.flag(MARKDOWN_LANDSCAPE_WIDE_TABLES))
                            .unwrap_or(false)
                    },
                    move |on| {
                        live.change(|s| {
                            s.set_flag(MARKDOWN_LANDSCAPE_WIDE_TABLES, on.then_some(true));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.markdown_code_style",
                "settings.markdown_code_style_hint",
                markdown_code_style_picker(live),
            ),
            RowItem::new(
                "settings.markdown_pygments_path",
                "settings.markdown_pygments_path_hint",
                markdown_pygments_path_control(live),
            ),
            RowItem::new(
                "settings.reflow_use_document_css",
                "settings.reflow_use_document_css_hint",
                on_off(
                    "settings.reflow_use_document_css",
                    move || live.read(|s| s.flag(REFLOW_USE_DOCUMENT_CSS).unwrap_or(true)),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(REFLOW_USE_DOCUMENT_CSS, (!on).then_some(false));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.reflow_user_css",
                "settings.reflow_user_css_hint",
                reflow_css_picker(live),
            ),
        ],
    );

    let aids_card = card_from_rows(
        "settings.group.reading_aids",
        query,
        vec![
            RowItem::new(
                "settings.ruler_color",
                "settings.ruler_color_hint",
                swatches,
            ),
            RowItem::new(
                "settings.ruler_height",
                "settings.ruler_height_hint",
                number_field(
                    live,
                    "settings.ruler_height",
                    RULER_HEIGHT,
                    f64::from(default.height),
                    (f64::from(MIN_HEIGHT), f64::from(MAX_HEIGHT)),
                    4.0,
                    "settings.unit.pixels",
                ),
            ),
            RowItem::new(
                "settings.ruler_opacity",
                "settings.ruler_opacity_hint",
                view()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        slider()
                            .value(move || Some(SliderValue::Single(opacity())))
                            .min(0.1)
                            .max(1.0)
                            .step(0.05)
                            .accessibility_label(t!("settings.ruler_opacity"))
                            .on_change(move |value: &SliderValue| {
                                opacity_shown.set(Some(value.start()));
                            })
                            .on_change_end(move |value: &SliderValue| {
                                let value = (value.start() * 100.0).round() / 100.0;
                                opacity_shown.set(None);
                                live.change(|s| {
                                    let is_default =
                                        (value - f64::from(default.opacity)).abs() < 0.005;
                                    s.set_number(RULER_OPACITY, (!is_default).then_some(value));
                                });
                            })
                            .w(px(160.0))
                            .h(px(20.0))
                            .justify_center()
                            .track_class(SLIDER_TRACK)
                            .range_class(SLIDER_RANGE)
                            .thumb_class(SLIDER_THUMB),
                    )
                    .child(
                        text(move || format!("{:.0} %", opacity() * 100.0))
                            .w(px(44.0))
                            .text_size(px(13.0))
                            .tabular_nums()
                            .text_color(move || theme().muted_foreground),
                    ),
            ),
            RowItem::new(
                "settings.ruler_invert",
                "settings.ruler_invert_hint",
                on_off(
                    "settings.ruler_invert",
                    move || live.read(|s| s.flag(RULER_INVERT)).unwrap_or(false),
                    move |on| live.change(|s| s.set_flag(RULER_INVERT, on.then_some(true))),
                ),
            ),
            RowItem::new("settings.focus_scope", "settings.focus_scope_hint", scopes),
            RowItem::new(
                "settings.auto_scroll_speed",
                "settings.auto_scroll_speed_hint",
                number_field(
                    live,
                    "settings.auto_scroll_speed",
                    AUTO_SCROLL_SPEED,
                    f64::from(DEFAULT_SPEED),
                    (f64::from(SPEEDS[0]), f64::from(SPEEDS[SPEEDS.len() - 1])),
                    4.0,
                    "settings.unit.pixels_a_second",
                ),
            ),
            RowItem::new(
                "settings.remember_reading_position",
                "settings.remember_reading_position_hint",
                on_off(
                    "settings.remember_reading_position",
                    move || live.read(remember_reading_position),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(REMEMBER_READING_POSITION, (!on).then_some(false))
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.auto_reload",
                "settings.auto_reload_hint",
                auto_reload_control(live),
            ),
        ],
    );

    [colors_card, reflow_card, aids_card]
        .into_iter()
        .flatten()
        .collect()
}

/// Compact dropdown selector for the page reading theme right inside Settings.
fn reflow_page_preset_label(preset: ecclesia_core::formats::ReflowPagePreset) -> &'static str {
    use ecclesia_core::formats::ReflowPagePreset as P;
    match preset {
        P::Auto => "settings.reflow_page_size.auto",
        P::A4 => "settings.reflow_page_size.a4",
        P::A5 => "settings.reflow_page_size.a5",
        P::B5 => "settings.reflow_page_size.b5",
        P::Letter => "settings.reflow_page_size.letter",
        P::Legal => "settings.reflow_page_size.legal",
        P::Trade6x9 => "settings.reflow_page_size.trade_6x9",
        P::Ereader => "settings.reflow_page_size.ereader",
        P::Custom => "settings.reflow_page_size.custom",
    }
}

/// EPUB / MOBI / reflowable page-size selector: preset dropdown (`Auto`, `A4`, `A5`, `B5`,
/// `US Letter`, `US Legal`, `6x9 Trade`, `E-Reader`, `Custom`), optional Landscape toggle, and
/// custom `width x height + unit (mm/cm/in/pt/px)` inputs that also accept inline units like `15 cm`
/// or `6 in`.
fn reflow_page_size_control(live: Live) -> impl IntoElement {
    use ecclesia_core::formats::{LengthUnit, ReflowPagePreset};

    let open = signal(false);
    let unit_open = signal(false);
    let active_preset = move || live.read(|s| ReflowPagePreset::parse(s.text(REFLOW_PAGE_PRESET)));
    let active_unit = move || {
        live.read(|s| {
            s.text(REFLOW_PAGE_UNIT)
                .and_then(LengthUnit::parse)
                .unwrap_or_default()
        })
    };
    let is_landscape = move || live.read(|s| s.flag(REFLOW_PAGE_LANDSCAPE).unwrap_or(false));
    let width_text = signal(live.read(|s| s.text(REFLOW_PAGE_WIDTH).unwrap_or("210").to_owned()));
    let height_text = signal(live.read(|s| s.text(REFLOW_PAGE_HEIGHT).unwrap_or("297").to_owned()));

    let trigger = button()
        .accessibility_label(t!("settings.reflow_page_size"))
        .h(px(34.0))
        .min_w(px(210.0))
        .max_w(px(250.0))
        .px_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(
            text(move || t!(reflow_page_preset_label(active_preset())))
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        )
        .child(view().flex_shrink_0().child(dropdown_arrow()));

    let preset_dropdown = popover()
        .open(move || Some(open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child({
            let list = dynamic(move || {
                let current = active_preset();
                ReflowPagePreset::ALL
                    .into_iter()
                    .fold(view().gap(px(2.0)), |col, choice| {
                        let selected = current == choice;
                        col.child(
                            button()
                                .accessibility_label(t!(reflow_page_preset_label(choice)))
                                .on_press(move || {
                                    live.change(|s| {
                                        let val = (choice != ReflowPagePreset::Auto)
                                            .then_some(choice.id());
                                        s.set_text(REFLOW_PAGE_PRESET, val);
                                    });
                                    open.set(false);
                                })
                                .w_full()
                                .h(px(32.0))
                                .px_2p5()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .rounded(px(6.0))
                                .bg(move || {
                                    if selected {
                                        theme().accent
                                    } else {
                                        AdaptiveColor::TRANSPARENT
                                    }
                                })
                                .hover(|s| s.bg(move || theme().accent))
                                .child(
                                    text(move || t!(reflow_page_preset_label(choice)))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_size(px(13.0))
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(when(
                                    move || selected,
                                    move || check_mark(13.0, move || theme().primary),
                                )),
                        )
                    })
            });
            view()
                .w(px(240.0))
                .p_1p5()
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(crate::scroll_bar::popup_scroll(list).max_h(px(280.0)))
        });

    let unit_dropdown = move || {
        let unit_trigger = button()
            .accessibility_label(t!("settings.reflow_page_size.unit"))
            .h(px(32.0))
            .w(px(64.0))
            .px_2()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_1()
            .rounded(px(CONTROL_RADIUS))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background)
            .hover(|s| s.bg(move || theme().accent))
            .child(
                text(move || active_unit().id())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().popover_foreground),
            )
            .child(dropdown_arrow());

        popover()
            .open(move || Some(unit_open.get()))
            .on_open_change(move |ev: &nsh_base::PopoverEvent| {
                if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                    unit_open.set(next);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(4.0))
            .margin(px(8.0))
            .trigger(unit_trigger)
            .child({
                let list = dynamic(move || {
                    let current = active_unit();
                    LengthUnit::ALL
                        .into_iter()
                        .fold(view().gap(px(2.0)), |col, u| {
                            let selected = current == u;
                            col.child(
                                button()
                                    .accessibility_label(u.id())
                                    .on_press(move || {
                                        live.change(|s| {
                                            let val = (u != LengthUnit::Mm).then_some(u.id());
                                            s.set_text(REFLOW_PAGE_UNIT, val);
                                        });
                                        unit_open.set(false);
                                    })
                                    .w_full()
                                    .h(px(28.0))
                                    .px_2()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .rounded(px(6.0))
                                    .bg(move || {
                                        if selected {
                                            theme().accent
                                        } else {
                                            AdaptiveColor::TRANSPARENT
                                        }
                                    })
                                    .hover(|s| s.bg(move || theme().accent))
                                    .child(
                                        text(u.id())
                                            .text_size(px(12.5))
                                            .text_color(move || theme().popover_foreground),
                                    )
                                    .child(when(
                                        move || selected,
                                        move || check_mark(13.0, move || theme().primary),
                                    )),
                            )
                        })
                });
                view()
                    .w(px(90.0))
                    .p_1()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().popover)
                    .shadow_lg()
                    .child(list)
            })
    };

    let dim_input = move |label_key: &'static str,
                          setting_key: &'static str,
                          sig: Signal<String>,
                          placeholder: &'static str| {
        input()
            .value(move || sig.get())
            .on_change(move |raw: &str| {
                sig.set(raw.to_owned());
                let trimmed = raw.trim().to_owned();
                live.change(|s| {
                    let v = (!trimmed.is_empty()).then_some(trimmed.as_str());
                    s.set_text(setting_key, v);
                });
            })
            .placeholder(placeholder)
            .label(t!(label_key))
            .w(px(84.0))
            .h(px(32.0))
            .px_2()
            .rounded(px(CONTROL_RADIUS))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background)
            .text_size(px(12.5))
            .text_color(move || theme().popover_foreground)
            .placeholder_color(move || color(theme().muted_foreground))
            .caret_color(move || color(theme().popover_foreground))
    };

    view()
        .flex_col()
        .items_end()
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(preset_dropdown)
                .child(when(
                    move || active_preset() != ReflowPagePreset::Auto,
                    move || {
                        button()
                            .accessibility_label(t!("settings.reflow_page_size.landscape"))
                            .on_press(move || {
                                let next = !untracked(is_landscape);
                                live.change(|s| {
                                    s.set_flag(REFLOW_PAGE_LANDSCAPE, next.then_some(true));
                                });
                            })
                            .h(px(34.0))
                            .px_2p5()
                            .rounded(px(CONTROL_RADIUS))
                            .border_1()
                            .border_color(move || {
                                if is_landscape() {
                                    theme().primary
                                } else {
                                    theme().border
                                }
                            })
                            .bg(move || {
                                if is_landscape() {
                                    theme().accent
                                } else {
                                    theme().background
                                }
                            })
                            .hover(|s| s.bg(move || theme().accent))
                            .child(
                                text(move || t!("settings.reflow_page_size.landscape"))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().popover_foreground),
                            )
                    },
                )),
        )
        .child(when(
            move || active_preset() == ReflowPagePreset::Custom,
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(dim_input(
                        "settings.reflow_page_size.width",
                        REFLOW_PAGE_WIDTH,
                        width_text,
                        "210",
                    ))
                    .child(
                        text("x")
                            .text_size(px(12.5))
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(dim_input(
                        "settings.reflow_page_size.height",
                        REFLOW_PAGE_HEIGHT,
                        height_text,
                        "297",
                    ))
                    .child(unit_dropdown())
            },
        ))
}

#[derive(Clone, Copy)]
struct MarginKeys {
    top: &'static str,
    right: &'static str,
    bottom: &'static str,
    left: &'static str,
    unit: &'static str,
}

fn page_margins_control(live: Live, keys: MarginKeys) -> impl IntoElement {
    use ecclesia_core::formats::LengthUnit;

    let unit_open = signal(false);
    let top_text = signal(live.read(|s| s.text(keys.top).unwrap_or_default().to_owned()));
    let right_text = signal(live.read(|s| s.text(keys.right).unwrap_or_default().to_owned()));
    let bottom_text = signal(live.read(|s| s.text(keys.bottom).unwrap_or_default().to_owned()));
    let left_text = signal(live.read(|s| s.text(keys.left).unwrap_or_default().to_owned()));

    let active_unit = move || {
        live.read(|s| {
            s.text(keys.unit)
                .and_then(LengthUnit::parse)
                .unwrap_or_default()
        })
    };
    let any_set = move || {
        !top_text.with(|v| v.trim().is_empty())
            || !right_text.with(|v| v.trim().is_empty())
            || !bottom_text.with(|v| v.trim().is_empty())
            || !left_text.with(|v| v.trim().is_empty())
    };

    let side_input = move |short_label: &'static str,
                           a11y_key: &'static str,
                           setting_key: &'static str,
                           sig: Signal<String>| {
        view()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(
                text(short_label)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                input()
                    .value(move || sig.get())
                    .on_change(move |raw: &str| {
                        sig.set(raw.to_owned());
                        let trimmed = raw.trim().to_owned();
                        live.change(|s| {
                            let v = (!trimmed.is_empty()).then_some(trimmed.as_str());
                            s.set_text(setting_key, v);
                        });
                    })
                    .placeholder("Auto")
                    .label(t!(a11y_key))
                    .w(px(58.0))
                    .h(px(30.0))
                    .px_1p5()
                    .rounded(px(CONTROL_RADIUS))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().background)
                    .text_size(px(12.0))
                    .text_color(move || theme().popover_foreground)
                    .placeholder_color(move || color(theme().muted_foreground))
                    .caret_color(move || color(theme().popover_foreground)),
            )
    };

    let unit_trigger = button()
        .accessibility_label(t!("settings.reflow_page_size.unit"))
        .h(px(30.0))
        .w(px(62.0))
        .px_2()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_1()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .child(
            text(move || active_unit().id())
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        )
        .child(dropdown_arrow());

    let unit_dropdown = popover()
        .open(move || Some(unit_open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                unit_open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(unit_trigger)
        .child({
            let list = dynamic(move || {
                let current = active_unit();
                LengthUnit::ALL
                    .into_iter()
                    .fold(view().gap(px(2.0)), |col, u| {
                        let selected = current == u;
                        col.child(
                            button()
                                .accessibility_label(u.id())
                                .on_press(move || {
                                    live.change(|s| {
                                        let val = (u != LengthUnit::Mm).then_some(u.id());
                                        s.set_text(keys.unit, val);
                                    });
                                    unit_open.set(false);
                                })
                                .w_full()
                                .h(px(28.0))
                                .px_2()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .rounded(px(6.0))
                                .bg(move || {
                                    if selected {
                                        theme().accent
                                    } else {
                                        AdaptiveColor::TRANSPARENT
                                    }
                                })
                                .hover(|s| s.bg(move || theme().accent))
                                .child(
                                    text(u.id())
                                        .text_size(px(12.5))
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(when(
                                    move || selected,
                                    move || check_mark(13.0, move || theme().primary),
                                )),
                        )
                    })
            });
            view()
                .w(px(90.0))
                .p_1()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(list)
        });

    view()
        .flex_col()
        .items_end()
        .gap(px(6.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(side_input("T", "settings.margins.top", keys.top, top_text))
                .child(side_input(
                    "R",
                    "settings.margins.right",
                    keys.right,
                    right_text,
                ))
                .child(side_input(
                    "B",
                    "settings.margins.bottom",
                    keys.bottom,
                    bottom_text,
                ))
                .child(side_input(
                    "L",
                    "settings.margins.left",
                    keys.left,
                    left_text,
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(unit_dropdown)
                .child(when(any_set, move || {
                    button()
                        .accessibility_label(t!("settings.margins.reset"))
                        .on_press(move || {
                            top_text.set(String::new());
                            right_text.set(String::new());
                            bottom_text.set(String::new());
                            left_text.set(String::new());
                            live.change(|s| {
                                s.set_text(keys.top, None);
                                s.set_text(keys.right, None);
                                s.set_text(keys.bottom, None);
                                s.set_text(keys.left, None);
                            });
                        })
                        .h(px(30.0))
                        .px_2p5()
                        .rounded(px(CONTROL_RADIUS))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().background)
                        .hover(|s| s.bg(move || theme().accent))
                        .child(
                            text(move || t!("settings.margins.reset"))
                                .text_size(px(12.0))
                                .text_color(move || theme().muted_foreground),
                        )
                })),
        )
}

fn reading_theme_dropdown(reading: Reading) -> impl IntoElement {
    let open = signal(false);
    let swatch = move |choice: ReadingTheme| {
        let palette = move || reading.palette(choice);
        let color = |rgb| Hsla::parse_hex(&hex(rgb)).expect("hex() writes #rrggbb");
        view()
            .w(px(18.0))
            .h(px(18.0))
            .flex_shrink(0.0)
            .rounded(px(4.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || color(palette().paper))
            .items_center()
            .justify_center()
            .child(
                text("A")
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || color(palette().ink)),
            )
    };
    let trigger = button()
        .accessibility_label(t!("settings.reading_theme"))
        .h(px(34.0))
        .min_w(px(210.0))
        .max_w(px(250.0))
        .px_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(dynamic(move || {
            let active = reading.reading_theme();
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(swatch(active))
                .child(
                    text(move || t!(reading_theme_bar::label(active)))
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().popover_foreground),
                )
        }))
        .child(view().flex_shrink(0.0).child(dropdown_arrow()));

    popover()
        .open(move || Some(open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child({
            let list = dynamic(move || {
                let active = reading.reading_theme();
                ReadingTheme::ALL
                    .into_iter()
                    .fold(view().gap(px(2.0)), |col, choice| {
                        let selected = active == choice;
                        col.child(
                            button()
                                .accessibility_label(t!(reading_theme_bar::label(choice)))
                                .on_press(move || {
                                    reading.set_reading_theme(choice);
                                    open.set(false);
                                })
                                .w_full()
                                .h(px(32.0))
                                .px_2p5()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .rounded(px(6.0))
                                .bg(move || {
                                    if selected {
                                        theme().accent
                                    } else {
                                        Hsla::transparent_black().into()
                                    }
                                })
                                .hover(|s| s.bg(move || theme().accent))
                                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .child(swatch(choice))
                                        .child(
                                            text(move || t!(reading_theme_bar::label(choice)))
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(if selected {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(move || theme().foreground),
                                        ),
                                )
                                .child(
                                    view()
                                        .w(px(14.0))
                                        .h(px(14.0))
                                        .items_center()
                                        .justify_center()
                                        .child(when(
                                            move || selected,
                                            move || check_mark(13.0, move || theme().primary),
                                        )),
                                ),
                        )
                    })
            });
            view()
                .w(px(240.0))
                .p(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(crate::scroll_bar::popup_scroll(list).max_h(px(260.0)))
        })
}

/// Searchable system-font picker backed by settings key `key` (`None` = default labelled by `default_key`).
fn system_font_picker(
    live: Live,
    key: &'static str,
    label_key: &'static str,
    default_key: &'static str,
) -> impl IntoElement {
    let open = signal(false);
    let filter = signal(String::new());
    let chosen = move || {
        live.read(|s| {
            s.text(key)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        })
    };
    let button_label = move || chosen().unwrap_or_else(|| t!(default_key));

    let trigger = button()
        .accessibility_label(t!(label_key))
        .h(px(32.0))
        .min_w(px(210.0))
        .max_w(px(260.0))
        .px_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(
            text(button_label)
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
        .child(view().flex_shrink(0.0).child(dropdown_arrow()));

    popover()
        .open(move || Some(open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                if next {
                    filter.set(String::new());
                }
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child({
            let search = input()
                .value(move || filter.get())
                .placeholder(t!("settings.reflow_font_search"))
                .label(t!("settings.reflow_font_search"))
                .auto_focus(true)
                .on_change(move |next: &str| filter.set(next.to_owned()))
                .h(px(30.0))
                .px_2p5()
                .rounded(px(CONTROL_RADIUS))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .text_size(px(12.5))
                .text_color(move || theme().foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().foreground))
                .focus_visible(|s| s.border_color(move || theme().ring));

            let list = dynamic(move || {
                let needle = filter.with(|q| q.trim().to_ascii_lowercase());
                let active = chosen();
                let mut rows: Vec<AnyElement> = Vec::new();
                if needle.is_empty() || t!(default_key).to_ascii_lowercase().contains(&needle) {
                    let is_active = active.is_none();
                    rows.push(
                        font_option_row(t!(default_key), is_active, move || {
                            live.change(|s| s.set_text(key, None));
                            open.set(false);
                        })
                        .into_element(),
                    );
                }
                for family in ecclesia_core::formats::system_font_families() {
                    if !needle.is_empty() && !family.to_ascii_lowercase().contains(&needle) {
                        continue;
                    }
                    let is_active = active.as_deref() == Some(family.as_str());
                    let family_pick = family.clone();
                    rows.push(
                        font_option_row(family.clone(), is_active, move || {
                            live.change(|s| {
                                s.set_text(key, Some(family_pick.as_str()));
                            });
                            open.set(false);
                        })
                        .into_element(),
                    );
                }
                if rows.is_empty() {
                    return view()
                        .px_2p5()
                        .py_2()
                        .child(
                            text(t!("settings.reflow_font_none"))
                                .text_size(px(12.0))
                                .text_color(move || theme().muted_foreground),
                        )
                        .into_element();
                }
                let mut col = view().gap(px(2.0));
                for row in rows {
                    col = col.child(row);
                }
                col.into_element()
            });

            view()
                .w(px(260.0))
                .p(px(8.0))
                .gap(px(6.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(search)
                .child(crate::scroll_bar::popup_scroll(list).max_h(px(210.0)))
        })
}

fn font_option_row(label: String, active: bool, on_pick: impl Fn() + 'static) -> impl IntoElement {
    button()
        .accessibility_label(label.clone())
        .on_press(on_pick)
        .w_full()
        .h(px(28.0))
        .px_2p5()
        .flex_row()
        .items_center()
        .justify_between()
        .rounded(px(5.0))
        .bg(move || {
            if active {
                theme().accent
            } else {
                Hsla::transparent_black().into()
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(label)
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(12.5))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(move || theme().foreground),
        )
}

/// Dropdown picker for [`PygmentsStyle`] controlling Markdown code block syntax colors.
fn markdown_code_style_picker(live: Live) -> impl IntoElement {
    let open = signal(false);
    let current = move || live.read(|s| PygmentsStyle::parse(s.text(MARKDOWN_CODE_STYLE)));

    let trigger = button()
        .accessibility_label(move || Some(SharedString::from(t!("settings.markdown_code_style"))))
        .cursor(Cursor::Pointer)
        .w(px(210.0))
        .h(px(32.0))
        .px_2p5()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(
            text(move || t!(current().label_key()))
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
        .child(view().flex_shrink(0.0).child(dropdown_arrow()));

    popover()
        .open(move || Some(open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child({
            let list = dynamic(move || {
                let active = current();
                PygmentsStyle::ALL
                    .into_iter()
                    .fold(view().gap(px(2.0)), |col, style| {
                        let selected = active == style;
                        let label_key = style.label_key();
                        col.child(
                            button()
                                .accessibility_label(move || {
                                    Some(SharedString::from(t!(label_key)))
                                })
                                .on_press(move || {
                                    live.change(|s| {
                                        s.set_text(MARKDOWN_CODE_STYLE, style.setting_value());
                                    });
                                    open.set(false);
                                })
                                .cursor(Cursor::Pointer)
                                .w_full()
                                .h(px(28.0))
                                .px_2p5()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .rounded(px(5.0))
                                .bg(move || {
                                    if selected {
                                        theme().accent
                                    } else {
                                        AdaptiveColor::TRANSPARENT
                                    }
                                })
                                .hover(|s| s.bg(move || theme().accent))
                                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                                .child(
                                    text(move || t!(label_key))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(when(
                                    move || selected,
                                    move || check_mark(13.0, move || theme().primary),
                                )),
                        )
                    })
            });
            view()
                .w(px(220.0))
                .p_1()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(crate::scroll_bar::popup_scroll(list).max_h(px(260.0)))
        })
}

/// Optional custom Pygments (`pygmentize` or `python`) executable path control with live
/// asynchronous detection status.
fn markdown_pygments_path_control(live: Live) -> impl IntoElement {
    let saved_path = move || {
        live.read(|s| {
            s.text(MARKDOWN_PYGMENTS_PATH)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        })
    };
    let draft = signal(untracked(saved_path).unwrap_or_default());
    let probe_detected: Signal<Option<bool>> = signal(None);
    let probe_gen = stored(0u64);
    let owner = Owner::current();

    effect(move || {
        let configured = saved_path();
        let next_draft = configured.clone().unwrap_or_default();
        if untracked(|| draft.get()) != next_draft {
            draft.set(next_draft);
        }
        let seq = probe_gen.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        probe_detected.set(None);
        owner.run(|| {
            spawn(async move {
                let res =
                    blocking(move || discover_pygments(configured.as_deref()).is_some()).await;
                if probe_gen.try_with(|g| *g) != Some(seq) {
                    return;
                }
                if let Ok(found) = res {
                    let _ = probe_detected.try_set(Some(found));
                }
            });
        });
    });

    let commit = move || {
        let trimmed = untracked(|| draft.get()).trim().to_owned();
        let next = (!trimmed.is_empty()).then_some(trimmed);
        if untracked(saved_path) != next {
            live.change(|s| s.set_text(MARKDOWN_PYGMENTS_PATH, next.as_deref()));
        }
    };

    let browse = move || {
        let answer = file_dialog()
            .title(t!("settings.markdown_pygments_path"))
            .open_file();
        spawn(async move {
            if let Ok(Some(path)) = answer.await
                && let Some(utf8) = path.to_str()
            {
                let owned = utf8.to_owned();
                draft.set(owned.clone());
                live.change(|s| s.set_text(MARKDOWN_PYGMENTS_PATH, Some(owned.as_str())));
            }
        });
    };

    view()
        .flex_col()
        .items_end()
        .gap(px(5.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    input()
                        .value(move || draft.get())
                        .placeholder("pygmentize")
                        .label(t!("settings.markdown_pygments_path"))
                        .on_change(move |v: &str| draft.set(v.to_owned()))
                        .on_submit(move |_: &str| commit())
                        .on_blur(commit)
                        .w(px(210.0))
                        .h(px(32.0))
                        .px_2p5()
                        .rounded(px(CONTROL_RADIUS))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().background)
                        .text_size(px(12.5))
                        .text_color(move || theme().foreground)
                        .placeholder_color(move || color(theme().muted_foreground))
                        .caret_color(move || color(theme().foreground))
                        .focus_visible(|s| s.border_color(move || theme().ring)),
                )
                .child(picker_button(
                    move || t!("settings.reflow_user_css_browse"),
                    browse,
                ))
                .child(when(
                    move || saved_path().is_some(),
                    move || {
                        picker_button(
                            move || t!("settings.reflow_user_css_clear"),
                            move || {
                                draft.set(String::new());
                                live.change(|s| s.set_text(MARKDOWN_PYGMENTS_PATH, None));
                            },
                        )
                    },
                )),
        )
        .child(
            text(move || match probe_detected.get() {
                Some(true) => t!("settings.markdown_pygments_detected"),
                Some(false) | None => t!("settings.markdown_pygments_builtin"),
            })
            .text_size(px(11.5))
            .text_color(move || {
                if probe_detected.get() == Some(true) {
                    theme().primary
                } else {
                    theme().muted_foreground
                }
            }),
        )
}

/// Custom `.css` stylesheet file picker (Browse + Clear) for reflowable documents.
fn reflow_css_picker(live: Live) -> View {
    let css_path = move || {
        live.read(|s| {
            s.text(REFLOW_USER_CSS_PATH)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        })
    };
    let display_name = move || match css_path() {
        Some(path) => std::path::Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .map_or(path.clone(), str::to_owned),
        None => t!("settings.reflow_user_css_none"),
    };
    let browse = move || {
        let answer = file_dialog()
            .title(t!("settings.reflow_user_css_pick"))
            .filter(nsh_core::file_dialog::FileFilter::new(
                t!("settings.reflow_user_css_filter"),
                ["css"],
            ))
            .open_file();
        spawn(async move {
            if let Ok(Some(path)) = answer.await
                && let Some(utf8) = path.to_str()
            {
                let owned = utf8.to_owned();
                live.change(|s| s.set_text(REFLOW_USER_CSS_PATH, Some(owned.as_str())));
            }
        });
    };

    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            text(display_name)
                .max_w(px(150.0))
                .number_of_lines(1)
                .text_size(px(12.5))
                .text_color(move || {
                    if css_path().is_some() {
                        theme().foreground
                    } else {
                        theme().muted_foreground
                    }
                }),
        )
        .child(picker_button(
            move || t!("settings.reflow_user_css_browse"),
            browse,
        ))
        .child(when(
            move || css_path().is_some(),
            move || {
                picker_button(
                    move || t!("settings.reflow_user_css_clear"),
                    move || live.change(|s| s.set_text(REFLOW_USER_CSS_PATH, None)),
                )
            },
        ))
}

/// Segmented selector for [`AutoReloadMode`] (`Silent` / `Ask` / `Off`).
fn auto_reload_control(live: Live) -> impl IntoElement {
    let mode = move || live.read(AutoReloadMode::from_settings);
    let choose = move |choice: AutoReloadMode| {
        live.change(|s| {
            s.set_text(
                AUTO_RELOAD_MODE,
                (choice != AutoReloadMode::default()).then_some(choice.as_str()),
            );
        });
    };
    segmented()
        .child(segment(
            "settings.auto_reload.silent",
            move || mode() == AutoReloadMode::Silent,
            move || choose(AutoReloadMode::Silent),
        ))
        .child(segment(
            "settings.auto_reload.ask",
            move || mode() == AutoReloadMode::Ask,
            move || choose(AutoReloadMode::Ask),
        ))
        .child(segment(
            "settings.auto_reload.off",
            move || mode() == AutoReloadMode::Off,
            move || choose(AutoReloadMode::Off),
        ))
}

// ---------------------------------------------------------------------------
// Section 3: Tabs & Panes
// ---------------------------------------------------------------------------

fn tabs_and_panes_cards(live: Live, query: Option<&str>) -> Vec<View> {
    let tab_style = move || live.read(|s| TabStyle::parse(s.text(TAB_STYLE)));
    let choose_style = move |style: TabStyle| {
        live.change(|s| {
            s.set_text(TAB_STYLE, style.setting_value());
            if style == TabStyle::Outlined
                && TabBorderMode::from_settings(s) == TabBorderMode::HideAll
            {
                s.set_flag(TAB_BORDERS, None);
            }
        });
    };
    let unsaved_icon = move || live.read(|s| UnsavedTabIcon::parse(s.text(TAB_UNSAVED_ICON)));
    let unsaved_picker_open = signal(false);
    let unsaved_trigger = button()
        .accessibility_label(move || Some(SharedString::from(t!("settings.tab_unsaved_icon"))))
        .cursor(Cursor::Pointer)
        .w(px(230.0))
        .h(px(34.0))
        .px_2p5()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(
                    image(move || unsaved_icon_src(unsaved_icon()))
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink(0.0)
                        .object_fit(ResizeMode::Contain)
                        .accessibility_elements_hidden(true),
                )
                .child(
                    text(move || t!(unsaved_icon().label_key()))
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().popover_foreground),
                ),
        )
        .child(view().flex_shrink(0.0).child(dropdown_arrow()));
    let unsaved_picker = popover()
        .open(move || Some(unsaved_picker_open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                unsaved_picker_open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(unsaved_trigger)
        .child({
            let list = UnsavedTabIcon::ALL
                .into_iter()
                .fold(view().gap(px(2.0)), |col, choice| {
                    let selected = move || unsaved_icon() == choice;
                    col.child(
                        button()
                            .accessibility_label(move || {
                                Some(SharedString::from(t!(choice.label_key())))
                            })
                            .on_press(move || {
                                live.change(|s| {
                                    s.set_text(TAB_UNSAVED_ICON, choice.setting_value());
                                });
                                unsaved_picker_open.set(false);
                            })
                            .cursor(Cursor::Pointer)
                            .w_full()
                            .h(px(34.0))
                            .px_2p5()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .rounded(px(6.0))
                            .bg(move || {
                                if selected() {
                                    theme().accent
                                } else {
                                    Hsla::transparent_black().into()
                                }
                            })
                            .hover(|s| s.bg(move || theme().accent))
                            .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        image(unsaved_icon_src(choice))
                                            .w(px(18.0))
                                            .h(px(18.0))
                                            .flex_shrink(0.0)
                                            .object_fit(ResizeMode::Contain)
                                            .accessibility_elements_hidden(true),
                                    )
                                    .child(
                                        text(move || t!(choice.label_key()))
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(move || {
                                                if selected() {
                                                    theme().foreground
                                                } else {
                                                    theme().popover_foreground
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                view()
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex_shrink(0.0)
                                    .items_center()
                                    .justify_center()
                                    .child(when(selected, move || {
                                        check_mark(13.0, move || theme().primary)
                                    })),
                            ),
                    )
                });
            view()
                .w(px(230.0))
                .p(px(4.0))
                .rounded(px(CONTROL_RADIUS))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(list)
        });
    let order = move || live.read(|s| Cycle::parse(s.text(TAB_CYCLE_ORDER)));
    let choose_cycle = move |cycle: Cycle| {
        live.change(|s| {
            s.set_text(TAB_CYCLE_ORDER, (cycle == Cycle::Strip).then_some("strip"));
        });
    };
    let closing = move || live.read(|s| ClosingTabs::parse(s.text(CLOSE_PANE_TABS)));
    let choose_closing = move |choice: ClosingTabs| {
        live.change(|s| {
            s.set_text(
                CLOSE_PANE_TABS,
                (choice == ClosingTabs::Close).then_some("close"),
            );
        });
    };
    let follow = move || live.read(|s| Follow::parse(s.text(SYNC_SCROLL)));
    let choose_follow = move |choice: Follow| {
        live.change(|s| {
            s.set_text(
                SYNC_SCROLL,
                (choice != Follow::default()).then_some(choice.name()),
            );
        });
    };
    let elsewhere = move || live.read(|s| Elsewhere::parse(s.text(OPEN_ELSEWHERE)));
    let choose_elsewhere = move |choice: Elsewhere| {
        live.change(|s| {
            s.set_text(
                OPEN_ELSEWHERE,
                (choice == Elsewhere::Here).then_some("here"),
            );
        });
    };

    let tabs_card = card_from_rows(
        "settings.section.tabs",
        query,
        vec![
            RowItem::new(
                "settings.tab_style",
                "settings.tab_style_hint",
                TabStyle::ALL
                    .into_iter()
                    .fold(segmented().max_w(px(400.0)), |bar, style| {
                        bar.child(segment(
                            style.label_key(),
                            move || tab_style() == style,
                            move || choose_style(style),
                        ))
                    }),
            ),
            RowItem::new(
                "settings.tab_borders",
                "settings.tab_borders_hint",
                on_off(
                    "settings.tab_borders",
                    move || live.read(tab_borders_enabled),
                    move |on| live.change(|s| s.set_flag(TAB_BORDERS, Some(on))),
                ),
            ),
            RowItem::new(
                "settings.tab_outline_color",
                "settings.tab_outline_color_hint",
                tab_outline_color_control(live),
            ),
            RowItem::new(
                "settings.tab_show_file_icons",
                "settings.tab_show_file_icons_hint",
                on_off(
                    "settings.tab_show_file_icons",
                    move || live.read(show_tab_file_icons),
                    move |on| {
                        live.change(|s| s.set_flag(TAB_SHOW_FILE_ICONS, (!on).then_some(false)))
                    },
                ),
            ),
            RowItem::new(
                "settings.tab_hover_popup",
                "settings.tab_hover_popup_hint",
                {
                    let hover_style = move || live.read(tab_hover_popup_style);
                    TabHoverPopupStyle::ALL
                        .into_iter()
                        .fold(segmented(), |bar, choice| {
                            bar.child(segment(
                                choice.label_key(),
                                move || hover_style() == choice,
                                move || {
                                    live.change(|s| {
                                        s.set_text(TAB_HOVER_POPUP, choice.setting_value());
                                    });
                                },
                            ))
                        })
                },
            ),
            RowItem::new(
                "settings.sidebar_icon_style",
                "settings.sidebar_icon_style_hint",
                sidebar_icon_style_selector(live),
            ),
            RowItem::new(
                "settings.title_bar_keycap_style",
                "settings.title_bar_keycap_style_hint",
                title_bar_keycap_style_selector(live),
            ),
            RowItem::new(
                "settings.window_caption_layout",
                "settings.window_caption_layout_hint",
                window_caption_layout_selector(live),
            ),
            RowItem::new(
                "settings.window_caption_colors",
                "settings.window_caption_colors_hint",
                window_caption_colors_selector(live),
            ),
            RowItem::new(
                "settings.tab_unsaved_icon",
                "settings.tab_unsaved_icon_hint",
                unsaved_picker,
            ),
            RowItem::new(
                "settings.tab_min_width",
                "settings.tab_min_width_hint",
                number_field(
                    live,
                    "settings.tab_min_width",
                    TAB_MIN_WIDTH_PX,
                    DEFAULT_TAB_MIN_WIDTH_PX,
                    (MIN_TAB_MIN_WIDTH_PX, MAX_TAB_MIN_WIDTH_PX),
                    10.0,
                    "settings.unit.px",
                ),
            ),
            RowItem::new(
                "settings.tab_height",
                "settings.tab_height_hint",
                number_field(
                    live,
                    "settings.tab_height",
                    TAB_HEIGHT_PX,
                    DEFAULT_TAB_HEIGHT_PX,
                    (MIN_TAB_HEIGHT_PX, MAX_TAB_HEIGHT_PX),
                    2.0,
                    "settings.unit.px",
                ),
            ),
            RowItem::new(
                "settings.tab_font_size",
                "settings.tab_font_size_hint",
                number_field(
                    live,
                    "settings.tab_font_size",
                    TAB_FONT_SIZE_PX,
                    DEFAULT_TAB_FONT_SIZE_PX,
                    (MIN_TAB_FONT_SIZE_PX, MAX_TAB_FONT_SIZE_PX),
                    1.0,
                    "settings.unit.px",
                ),
            ),
            RowItem::new(
                "settings.tab_cycle",
                "settings.tab_cycle_hint",
                segmented()
                    .child(segment(
                        "settings.tab_cycle.recent",
                        move || order() == Cycle::Recent,
                        move || choose_cycle(Cycle::Recent),
                    ))
                    .child(segment(
                        "settings.tab_cycle.strip",
                        move || order() == Cycle::Strip,
                        move || choose_cycle(Cycle::Strip),
                    )),
            ),
        ],
    );

    let panes_card = card_from_rows(
        "settings.group.panes_and_workspaces",
        query,
        vec![
            RowItem::new(
                "settings.close_pane_tabs",
                "settings.close_pane_tabs_hint",
                segmented()
                    .child(segment(
                        "settings.close_pane_tabs.move",
                        move || closing() == ClosingTabs::Move,
                        move || choose_closing(ClosingTabs::Move),
                    ))
                    .child(segment(
                        "settings.close_pane_tabs.close",
                        move || closing() == ClosingTabs::Close,
                        move || choose_closing(ClosingTabs::Close),
                    )),
            ),
            RowItem::new(
                "settings.sync_scroll",
                "settings.sync_scroll_hint",
                segmented()
                    .child(segment(
                        "settings.sync_scroll.page",
                        move || follow() == Follow::SamePage,
                        move || choose_follow(Follow::SamePage),
                    ))
                    .child(segment(
                        "settings.sync_scroll.position",
                        move || follow() == Follow::SamePosition,
                        move || choose_follow(Follow::SamePosition),
                    ))
                    .child(segment(
                        "settings.sync_scroll.pairs",
                        move || follow() == Follow::Pairs,
                        move || choose_follow(Follow::Pairs),
                    )),
            ),
            RowItem::new(
                "settings.sync_zoom",
                "settings.sync_zoom_hint",
                on_off(
                    "settings.sync_zoom",
                    move || live.read(|s| s.flag(SYNC_ZOOM).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(SYNC_ZOOM, on.then_some(true))),
                ),
            ),
            RowItem::new(
                "settings.open_elsewhere",
                "settings.open_elsewhere_hint",
                segmented()
                    .child(segment(
                        "settings.open_elsewhere.switch",
                        move || elsewhere() == Elsewhere::Switch,
                        move || choose_elsewhere(Elsewhere::Switch),
                    ))
                    .child(segment(
                        "settings.open_elsewhere.here",
                        move || elsewhere() == Elsewhere::Here,
                        move || choose_elsewhere(Elsewhere::Here),
                    )),
            ),
        ],
    );

    [tabs_card, panes_card].into_iter().flatten().collect()
}

/// Curated quick-preset outline colors + live full-spectrum custom color picker + Auto reset
/// for the `tab_outline_color` setting.
fn tab_outline_color_control(live: Live) -> impl IntoElement {
    const PRESETS: [(&str, u32, &str); 6] = [
        ("#1e2228", 0x1E_2228, "settings.tab_outline_color.charcoal"),
        ("#2d6ae0", 0x2D_6AE0, "settings.tab_outline_color.blue"),
        ("#168a4a", 0x16_8A4A, "settings.tab_outline_color.emerald"),
        ("#7c3aed", 0x7C_3AED, "settings.tab_outline_color.violet"),
        ("#c27d0e", 0xC2_7D0E, "settings.tab_outline_color.amber"),
        ("#dc3b30", 0xDC_3B30, "settings.tab_outline_color.coral"),
    ];

    let picker_open = signal(false);
    let current_hex = move || live.read(tab_outline_color_hex);

    let mut row = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(6.0))
        .child(
            toggle()
                .pressed(move || current_hex().is_none())
                .accessibility_label(t!("settings.tab_outline_color.default"))
                .on_change(move |_: &bool| {
                    live.change(|s| s.set_text(TAB_OUTLINE_COLOR, None));
                })
                .h(px(26.0))
                .px_2p5()
                .rounded(px(CONTROL_RADIUS))
                .items_center()
                .justify_center()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .pressed_style(|s| {
                    s.bg(move || theme().accent)
                        .border_color(move || theme().foreground)
                })
                .hover(|s| s.bg(move || theme().accent))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                .child(
                    text(move || t!("settings.tab_outline_color.default"))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            if current_hex().is_none() {
                                theme().foreground
                            } else {
                                theme().muted_foreground
                            }
                        }),
                ),
        );

    for (hex_str, rgb_u32, label_key) in PRESETS {
        row = row.child(
            toggle()
                .pressed(move || current_hex().as_deref() == Some(hex_str))
                .accessibility_label(t!(label_key))
                .on_change(move |_: &bool| {
                    live.change(|s| s.set_text(TAB_OUTLINE_COLOR, Some(hex_str)));
                })
                .size(px(24.0))
                .rounded_full()
                .bg(Hsla::from(nsh_core::color::rgb(rgb_u32)))
                .border_1()
                .border_color(move || theme().border)
                .pressed_style(|s| s.border_2().border_color(move || theme().foreground))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring)),
        );
    }

    let trigger = button()
        .accessibility_label(t!(
            "settings.reading_pick_color",
            name = t!("settings.tab_outline_color")
        ))
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(move || {
            if picker_open.get() {
                theme().ring
            } else if let Some(custom) = live.read(tab_outline_color) {
                custom.into()
            } else {
                theme().input
            }
        })
        .bg(move || {
            if picker_open.get() {
                theme().accent
            } else {
                theme().background
            }
        })
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(dynamic(move || {
            let icon = live.read(selected_picker_icon);
            picker_icon_glyph(icon, 16.0)
        }));

    row.child(
        popover()
            .open(move || Some(picker_open.get()))
            .on_open_change(move |ev: &nsh_base::PopoverEvent| {
                if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                    picker_open.set(next);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(6.0))
            .margin(px(8.0))
            .trigger(trigger)
            .child(
                view()
                    .w(px(300.0))
                    .p(px(12.0))
                    .gap_2()
                    .rounded(px(10.0))
                    .bg(move || theme().popover)
                    .border_1()
                    .border_color(move || theme().border)
                    .shadow_lg()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(move || t!("settings.tab_outline_color"))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().popover_foreground),
                            )
                            .child(
                                button()
                                    .accessibility_label(t!("settings.reading_picker_done"))
                                    .on_press(move || picker_open.set(false))
                                    .h(px(24.0))
                                    .px_2()
                                    .rounded(px(6.0))
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(move || theme().accent))
                                    .child(
                                        text(move || t!("settings.reading_picker_done"))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(move || theme().muted_foreground),
                                    ),
                            ),
                    )
                    .child(nsh_full_picker(
                        FullPickerConfig {
                            area_height: 132.0,
                            show_alpha: false,
                        },
                        move || {
                            live.read(tab_outline_color)
                                .unwrap_or_else(|| Hsla::from(nsh_core::color::rgb(0x1E_2228)))
                        },
                        move |chosen| {
                            let hex_code = hex_from_hsla(chosen);
                            live.change(|s| {
                                s.set_text(TAB_OUTLINE_COLOR, Some(hex_code.as_str()));
                            });
                        },
                        || view().into_element(),
                    )),
            ),
    )
}

// ---------------------------------------------------------------------------
// Section: Dictionary & Study
// ---------------------------------------------------------------------------

fn dictionary_cards(live: Live, query: Option<&str>) -> Vec<View> {
    use ecclesia_features::dictionary::{DictionaryBookmarkStore, scan_edp_directory};
    use nsh_core::file_dialog::FileFilter;

    let current_style =
        move || live.read(|s| DictionaryStyle::from_setting(s.text(DICTIONARY_STYLE)));
    let choose_style = move |style: DictionaryStyle| {
        live.change(|s| s.set_text(DICTIONARY_STYLE, style.to_setting()));
    };

    let current_spacing = move || {
        live.read(|s| {
            s.number(DICTIONARY_LINE_SPACING)
                .map(|n| n as f32)
                .unwrap_or(DEFAULT_DICTIONARY_LINE_SPACING)
        })
    };
    let choose_spacing = move |val: f32| {
        live.change(|s| {
            let is_default = (val - DEFAULT_DICTIONARY_LINE_SPACING).abs() < 0.01;
            s.set_number(
                DICTIONARY_LINE_SPACING,
                (!is_default).then_some(f64::from(val)),
            );
        });
    };

    let pack_rev = signal(0_u64);
    let backup_status = signal(String::new());

    let pick_download_dir = move || {
        let answer = file_dialog()
            .title(t!("settings.dict_download_dir"))
            .open_folder();
        spawn(async move {
            if let Ok(Some(dir)) = answer.await {
                let path_str = dir.to_string_lossy().into_owned();
                live.change(|s| s.set_text(DICTIONARY_DOWNLOAD_DIR, Some(&path_str)));
                pack_rev.update(|n| *n += 1);
            }
        });
    };
    let reset_download_dir = move || {
        live.change(|s| s.set_text(DICTIONARY_DOWNLOAD_DIR, None));
        pack_rev.update(|n| *n += 1);
    };

    let pick_bookmarks_dir = move || {
        let answer = file_dialog()
            .title(t!("settings.dict_bookmarks_dir"))
            .open_folder();
        spawn(async move {
            if let Ok(Some(dir)) = answer.await {
                let old_file = live.read(resolved_bookmarks_file);
                let path_str = dir.to_string_lossy().into_owned();
                live.change(|s| s.set_text(DICTIONARY_BOOKMARKS_DIR, Some(&path_str)));
                let new_file = live.read(resolved_bookmarks_file);
                if old_file != new_file
                    && old_file.is_file()
                    && !new_file.exists()
                    && let Ok(store) = DictionaryBookmarkStore::load_from_file(&old_file)
                {
                    let _ = store.save_to_file(&new_file);
                }
                pack_rev.update(|n| *n += 1);
            }
        });
    };
    let reset_bookmarks_dir = move || {
        live.change(|s| s.set_text(DICTIONARY_BOOKMARKS_DIR, None));
        pack_rev.update(|n| *n += 1);
    };

    let export_bookmarks = move || {
        let answer = file_dialog()
            .title(t!("settings.dict_export_backup"))
            .filter(FileFilter::new("JSON", ["json"]))
            .save_file();
        spawn(async move {
            if let Ok(Some(dest)) = answer.await {
                let src = live.read(resolved_bookmarks_file);
                match DictionaryBookmarkStore::load_from_file(&src)
                    .and_then(|store| store.export_backup(&dest).map(|()| store.len()))
                {
                    Ok(count) => backup_status.set(format!(
                        "Exported {count} saved words to {}",
                        dest.display()
                    )),
                    Err(err) => backup_status.set(err.to_string()),
                }
            }
        });
    };

    let import_bookmarks = move || {
        let answer = file_dialog()
            .title(t!("settings.dict_import_backup"))
            .filter(FileFilter::new("JSON", ["json"]))
            .open_file();
        spawn(async move {
            if let Ok(Some(src)) = answer.await {
                let dest = live.read(resolved_bookmarks_file);
                let res = DictionaryBookmarkStore::load_from_file(&dest).and_then(|mut store| {
                    let report = store.import_merge_file(&src)?;
                    store.save_to_file(&dest)?;
                    Ok(report)
                });
                match res {
                    Ok(rep) => {
                        backup_status.set(format!(
                            "Imported: +{} added, {} updated, {} unchanged",
                            rep.added, rep.updated, rep.unchanged
                        ));
                        pack_rev.update(|n| *n += 1);
                    }
                    Err(err) => backup_status.set(err.to_string()),
                }
            }
        });
    };

    let style_card = card_from_rows(
        "settings.dict.group_style",
        query,
        vec![
            RowItem::new(
                "settings.dict_style",
                "settings.dict_style_hint",
                segmented()
                    .child(segment(
                        DictionaryStyle::EcclesiaHybrid.label_key(),
                        move || current_style() == DictionaryStyle::EcclesiaHybrid,
                        move || choose_style(DictionaryStyle::EcclesiaHybrid),
                    ))
                    .child(segment(
                        DictionaryStyle::EditorialMarginalia.label_key(),
                        move || current_style() == DictionaryStyle::EditorialMarginalia,
                        move || choose_style(DictionaryStyle::EditorialMarginalia),
                    ))
                    .child(segment(
                        DictionaryStyle::LuminaLens.label_key(),
                        move || current_style() == DictionaryStyle::LuminaLens,
                        move || choose_style(DictionaryStyle::LuminaLens),
                    ))
                    .child(segment(
                        DictionaryStyle::LexiconWorkbench.label_key(),
                        move || current_style() == DictionaryStyle::LexiconWorkbench,
                        move || choose_style(DictionaryStyle::LexiconWorkbench),
                    )),
            ),
            RowItem::new(
                "settings.dict_show_relations",
                "settings.dict_show_relations_hint",
                on_off(
                    "settings.dict_show_relations",
                    move || live.read(show_relations_upfront),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(DICTIONARY_SHOW_RELATIONS, (!on).then_some(false));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.dict_color_coding",
                "settings.dict_color_coding_hint",
                on_off(
                    "settings.dict_color_coding",
                    move || live.read(color_coding_enabled),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(DICTIONARY_COLOR_CODING, (!on).then_some(false));
                        });
                    },
                ),
            ),
        ],
    );

    let spacing_seg = LINE_SPACING_PRESETS
        .into_iter()
        .fold(segmented(), |bar, val| {
            bar.child(segment_of(
                move || format!("{val:.2}x"),
                move || (current_spacing() - val).abs() < 0.03,
                move || choose_spacing(val),
            ))
        });

    let typography_card = card_from_rows(
        "settings.dict.group_typography",
        query,
        vec![
            RowItem::new(
                "settings.dict_font_family",
                "settings.dict_font_family_hint",
                system_font_picker(
                    live,
                    DICTIONARY_FONT_FAMILY,
                    "settings.dict_font_family",
                    "settings.dict_font_default",
                ),
            ),
            RowItem::new(
                "settings.dict_font_size",
                "settings.dict_font_size_hint",
                number_field(
                    live,
                    "settings.dict_font_size",
                    DICTIONARY_FONT_SIZE,
                    f64::from(DEFAULT_DICTIONARY_FONT_SIZE),
                    (
                        f64::from(MIN_DICTIONARY_FONT_SIZE),
                        f64::from(MAX_DICTIONARY_FONT_SIZE),
                    ),
                    1.0,
                    "settings.unit.pixels",
                ),
            ),
            RowItem::new(
                "settings.dict_line_spacing",
                "settings.dict_line_spacing_hint",
                spacing_seg,
            ),
        ],
    );

    let download_dir_ctrl = view()
        .gap_2()
        .items_end()
        .child(
            text(move || {
                let _ = pack_rev.get();
                live.read(resolved_download_dir)
                    .to_string_lossy()
                    .into_owned()
            })
            .text_size(px(11.5))
            .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(crate::tabs::action_button(
                    "settings.dict_choose_folder",
                    crate::tabs::Tone::Plain,
                    pick_download_dir,
                ))
                .child(crate::tabs::action_button(
                    "settings.dict_reset_default",
                    crate::tabs::Tone::Plain,
                    reset_download_dir,
                )),
        );

    let packs_expanded = signal(false);
    let installed_packs_block = view()
        .border_t_1()
        .border_t_color(move || theme().border)
        .px(px(16.0))
        .py(px(12.0))
        .gap(px(10.0))
        .child(dynamic(move || {
            let _ = pack_rev.get();
            let dir = live.read(resolved_download_dir);
            let disabled = live.read(disabled_pack_ids);
            let packs = scan_edp_directory(&dir);
            let total_count = packs.len();
            let active_count = packs
                .iter()
                .filter(|p| !disabled.iter().any(|d| d.eq_ignore_ascii_case(&p.id)))
                .count();
            let total_bytes: u64 = packs.iter().map(|p| p.file_bytes).sum();
            let expanded = packs_expanded.get();

            let all_ids: Vec<String> = packs.iter().map(|p| p.id.clone()).collect();
            let all_ids_off = all_ids.clone();

            let summary = if total_count == 0 {
                t!("settings.dict_installed_packs_hint")
            } else {
                format!(
                    "{active_count}/{total_count} active  ({})",
                    format_size(total_bytes)
                )
            };

            let header = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            text(move || t!("settings.dict_installed_packs"))
                                .text_size(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            text(summary)
                                .text_size(px(12.5))
                                .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            button()
                                .on_press(move || {
                                    live.change(|s| {
                                        s.set_text(
                                            crate::study_ui::dict_settings::DICTIONARY_DISABLED_PACKS,
                                            None,
                                        );
                                    });
                                    pack_rev.update(|n| *n += 1);
                                })
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().background)
                                .child(
                                    text("All on")
                                        .text_size(px(11.5))
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            button()
                                .on_press(move || {
                                    let joined = all_ids_off.join(",");
                                    live.change(|s| {
                                        s.set_text(
                                            crate::study_ui::dict_settings::DICTIONARY_DISABLED_PACKS,
                                            (!joined.is_empty()).then_some(joined.as_str()),
                                        );
                                    });
                                    pack_rev.update(|n| *n += 1);
                                })
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().background)
                                .child(
                                    text("All off")
                                        .text_size(px(11.5))
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            button()
                                .on_press(move || packs_expanded.update(|v| *v = !*v))
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().secondary)
                                .child(
                                    text(if expanded { "Hide" } else { "Show" })
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().foreground),
                                ),
                        ),
                );

            if !expanded {
                return view().child(header);
            }
            if packs.is_empty() {
                return view().gap(px(8.0)).child(header).child(
                    text(move || t!("settings.dict_no_packs"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                );
            }

            let format_entries = |n: u64| -> String {
                if n >= 1_000_000 {
                    format!("{:.2}M", n as f64 / 1_000_000.0)
                } else if n >= 1_000 {
                    format!("{:.1}K", n as f64 / 1_000.0)
                } else {
                    n.to_string()
                }
            };

            let make_cell = |info: ecclesia_features::dictionary::InstalledEdpInfo| -> View {
                let pid = info.id.clone();
                let enabled_now = !disabled.iter().any(|d| d.eq_ignore_ascii_case(&info.id));
                let meta = format!(
                    "{} | {}",
                    format_size(info.file_bytes),
                    format_entries(info.entry_count)
                );
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().background)
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                text(info.title)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || {
                                        if enabled_now {
                                            theme().foreground
                                        } else {
                                            theme().muted_foreground
                                        }
                                    }),
                            )
                            .child(
                                text(meta)
                                    .text_size(px(10.5))
                                    .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(
                        button()
                            .on_press(move || {
                                live.change(|s| toggle_pack_enabled(s, &pid));
                                pack_rev.update(|n| *n += 1);
                            })
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || {
                                if enabled_now {
                                    theme().primary
                                } else {
                                    theme().secondary
                                }
                            })
                            .child(
                                text(if enabled_now { "On" } else { "Off" })
                                    .text_size(px(10.5))
                                    .text_color(move || {
                                        if enabled_now {
                                            theme().primary_foreground
                                        } else {
                                            theme().muted_foreground
                                        }
                                    }),
                            ),
                    )
            };

            let mut grid = view().gap(px(6.0));
            let mut iter = packs.into_iter();
            while let Some(left) = iter.next() {
                let mut pair = view()
                    .flex_row()
                    .items_stretch()
                    .gap(px(8.0))
                    .child(make_cell(left));
                if let Some(right) = iter.next() {
                    pair = pair.child(make_cell(right));
                } else {
                    pair = pair.child(view().flex_1());
                }
                grid = grid.child(pair);
            }

            view()
                .gap(px(8.0))
                .child(header)
                .child(crate::scroll_bar::popup_scroll(grid).max_h(px(240.0)))
        }));

    let storage_card = {
        let card_matches = query.is_none()
            || query.is_some_and(|q| {
                matches_query(&t!("settings.dict.group_storage"), q)
                    || matches_query(&t!("settings.dict_download_dir"), q)
                    || matches_query(&t!("settings.dict_download_dir_hint"), q)
                    || matches_query(&t!("settings.dict_installed_packs"), q)
                    || matches_query(&t!("settings.dict_installed_packs_hint"), q)
            });
        card_matches.then(|| {
            settings_card(
                "settings.dict.group_storage",
                vec![
                    card_row(
                        RowDivider::First,
                        "settings.dict_download_dir",
                        "settings.dict_download_dir_hint",
                        download_dir_ctrl,
                    ),
                    installed_packs_block,
                ],
            )
        })
    };

    let bookmarks_dir_ctrl = view()
        .gap_2()
        .items_end()
        .child(
            text(move || {
                let _ = pack_rev.get();
                let dir = live.read(resolved_bookmarks_dir);
                let file = live.read(resolved_bookmarks_file);
                let count = DictionaryBookmarkStore::load_from_file(&file)
                    .map(|s| s.len())
                    .unwrap_or(0);
                format!("{} ({count} saved)", dir.display())
            })
            .text_size(px(11.5))
            .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(crate::tabs::action_button(
                    "settings.dict_choose_folder",
                    crate::tabs::Tone::Plain,
                    pick_bookmarks_dir,
                ))
                .child(crate::tabs::action_button(
                    "settings.dict_reset_default",
                    crate::tabs::Tone::Plain,
                    reset_bookmarks_dir,
                )),
        );

    let transfer_ctrl = view()
        .gap_2()
        .items_end()
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(crate::tabs::action_button(
                    "settings.dict_export_backup",
                    crate::tabs::Tone::Plain,
                    export_bookmarks,
                ))
                .child(crate::tabs::action_button(
                    "settings.dict_import_backup",
                    crate::tabs::Tone::Plain,
                    import_bookmarks,
                )),
        )
        .child(dynamic(move || {
            let msg = backup_status.get();
            if msg.is_empty() {
                view()
            } else {
                view().child(
                    text(msg)
                        .text_size(px(11.5))
                        .text_color(move || theme().primary),
                )
            }
        }));

    let bookmarks_card = card_from_rows(
        "settings.dict.group_bookmarks",
        query,
        vec![
            RowItem::new(
                "settings.dict_bookmarks_dir",
                "settings.dict_bookmarks_dir_hint",
                bookmarks_dir_ctrl,
            ),
            RowItem::new(
                "settings.dict_bookmarks_transfer",
                "settings.dict_bookmarks_transfer_hint",
                transfer_ctrl,
            ),
        ],
    );

    [style_card, typography_card, storage_card, bookmarks_card]
        .into_iter()
        .flatten()
        .collect()
}

// ---------------------------------------------------------------------------
// Section 4: Home Page
// ---------------------------------------------------------------------------

fn home_cards(live: Live, query: Option<&str>) -> Vec<View> {
    let design_style = move || live.read(|s| HomeDesignStyle::parse(s.text(HOME_DESIGN_STYLE)));
    let choose_design = move |style: HomeDesignStyle| {
        live.change(|s| {
            s.set_text(
                HOME_DESIGN_STYLE,
                (style != HomeDesignStyle::default()).then_some(style.name()),
            );
        });
    };
    let view_mode = move || live.read(|s| HomeViewMode::parse(s.text(HOME_VIEW_MODE)));
    let choose_view = move |mode: HomeViewMode| {
        live.change(|s| {
            s.set_text(
                HOME_VIEW_MODE,
                (mode == HomeViewMode::List).then_some("list"),
            );
        });
    };
    let freq_sort = move || live.read(|s| s.flag(HOME_SORT_BY_FREQUENCY).unwrap_or(false));

    card_from_rows(
        "settings.section.home",
        query,
        vec![
            RowItem::new(
                "settings.home_design_style",
                "settings.home_design_style_hint",
                segmented()
                    .child(segment(
                        "settings.home_design_style.enhanced_warm",
                        move || design_style() == HomeDesignStyle::EnhancedWarm,
                        move || choose_design(HomeDesignStyle::EnhancedWarm),
                    ))
                    .child(segment(
                        "settings.home_design_style.modern_green",
                        move || design_style() == HomeDesignStyle::ModernGreen,
                        move || choose_design(HomeDesignStyle::ModernGreen),
                    ))
                    .child(segment(
                        "settings.home_design_style.classic_clean",
                        move || design_style() == HomeDesignStyle::ClassicClean,
                        move || choose_design(HomeDesignStyle::ClassicClean),
                    )),
            ),
            RowItem::new(
                "settings.home_view_mode",
                "settings.home_view_mode_hint",
                segmented()
                    .child(segment(
                        "settings.home_view_mode.thumbnails",
                        move || view_mode() == HomeViewMode::Thumbnails,
                        move || choose_view(HomeViewMode::Thumbnails),
                    ))
                    .child(segment(
                        "settings.home_view_mode.list",
                        move || view_mode() == HomeViewMode::List,
                        move || choose_view(HomeViewMode::List),
                    )),
            ),
            RowItem::new(
                "settings.home_thumb_size",
                "settings.home_thumb_size_hint",
                number_field(
                    live,
                    "settings.home_thumb_size",
                    HOME_THUMBNAIL_SIZE,
                    f64::from(DEFAULT_HOME_THUMB_SIZE),
                    (
                        f64::from(MIN_HOME_THUMB_SIZE),
                        f64::from(MAX_HOME_THUMB_SIZE),
                    ),
                    25.0,
                    "settings.unit.percent",
                ),
            ),
            RowItem::new(
                "settings.home_sort_frequency",
                "settings.home_sort_frequency_hint",
                segmented()
                    .child(segment(
                        "settings.home_sort.recent",
                        move || !freq_sort(),
                        move || live.change(|s| s.set_flag(HOME_SORT_BY_FREQUENCY, None)),
                    ))
                    .child(segment(
                        "settings.home_sort.frequent",
                        freq_sort,
                        move || live.change(|s| s.set_flag(HOME_SORT_BY_FREQUENCY, Some(true))),
                    )),
            ),
            RowItem::new(
                "settings.home_thumb_padding",
                "settings.home_thumb_padding_hint",
                on_off(
                    "settings.home_thumb_padding",
                    move || live.read(|s| s.flag(HOME_THUMBNAIL_PADDING).unwrap_or(true)),
                    move |on| {
                        live.change(|s| s.set_flag(HOME_THUMBNAIL_PADDING, (!on).then_some(false)));
                    },
                ),
            ),
            RowItem::new(
                "settings.home_show_progress",
                "settings.home_show_progress_hint",
                on_off(
                    "settings.home_show_progress",
                    move || live.read(|s| s.flag(HOME_SHOW_PROGRESS).unwrap_or(true)),
                    move |on| {
                        live.change(|s| s.set_flag(HOME_SHOW_PROGRESS, (!on).then_some(false)));
                    },
                ),
            ),
            RowItem::new(
                "settings.home_full_page",
                "settings.home_full_page_hint",
                on_off(
                    "settings.home_full_page",
                    move || live.read(|s| s.flag(HOME_FULL_PAGE_THUMBNAILS).unwrap_or(false)),
                    move |on| {
                        live.change(|s| s.set_flag(HOME_FULL_PAGE_THUMBNAILS, on.then_some(true)));
                    },
                ),
            ),
            RowItem::new(
                "settings.home_fixed_header",
                "settings.home_fixed_header_hint",
                on_off(
                    "settings.home_fixed_header",
                    move || live.read(|s| s.flag(HOME_FIXED_HEADER).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(HOME_FIXED_HEADER, on.then_some(true))),
                ),
            ),
            RowItem::new(
                "settings.home_max_recent",
                "settings.home_max_recent_hint",
                number_field(
                    live,
                    "settings.home_max_recent",
                    HOME_MAX_RECENT,
                    f64::from(DEFAULT_HOME_MAX_RECENT),
                    (
                        f64::from(MIN_HOME_MAX_RECENT),
                        f64::from(MAX_HOME_MAX_RECENT),
                    ),
                    10.0,
                    "settings.unit.docs",
                ),
            ),
        ],
    )
    .into_iter()
    .collect()
}

// ---------------------------------------------------------------------------
// Section 5: Annotations & Modes
// ---------------------------------------------------------------------------

fn annotations_cards(live: Live, query: Option<&str>) -> Vec<View> {
    use crate::annotate::callout::{
        CALLOUT_DROPCAP_WRAP, CALLOUT_SHOW_RAW_SYNTAX, COMMENT_MARGIN_ICON_SIZE,
        COMMENT_MAX_ZOOM_SCALE, COMMENT_POPUP_FONT_PT, COMMENT_POPUP_SCALE_WITH_ZOOM,
        COMMENT_POPUP_WIDTH, DEFAULT_COMMENT_MAX_ZOOM_PCT, DEFAULT_COMMENT_POPUP_FONT_PT,
        DEFAULT_COMMENT_POPUP_WIDTH, DEFAULT_MARGIN_ICON_SIZE, MAX_COMMENT_MAX_ZOOM_PCT,
        MAX_COMMENT_POPUP_FONT_PT, MAX_COMMENT_POPUP_WIDTH, MAX_MARGIN_ICON_SIZE,
        MIN_COMMENT_MAX_ZOOM_PCT, MIN_COMMENT_POPUP_FONT_PT, MIN_COMMENT_POPUP_WIDTH,
        MIN_MARGIN_ICON_SIZE,
    };
    use crate::annotate::margin::MARGIN_NOTES;
    use crate::annotate::{POLYGON_SIDES, STAR_POINTS, colors, favorites};
    use ecclesia_features::annotate::colors::Palette as AnnotPalette;
    use ecclesia_features::annotate::polygons::{DEFAULT_SIDES, SIDES};

    let colors_open = signal(false);
    let toolbar_open = signal(false);

    let counts = (f64::from(*SIDES.start()), f64::from(*SIDES.end()));
    let palette = [
        (
            AnnotPalette::Standard,
            "settings.annotation_palette_standard",
        ),
        (
            AnnotPalette::ColorBlindSafe,
            "settings.annotation_palette_safe",
        ),
    ]
    .into_iter()
    .fold(segmented(), |row, (choice, label)| {
        row.child(segment(
            label,
            move || colors::palette(live) == choice,
            move || colors::set_palette(live, choice),
        ))
    });

    let annotation_card = card_from_rows(
        "settings.section.annotation",
        query,
        vec![
            RowItem::new(
                "settings.annotation_palette",
                "settings.annotation_palette_hint",
                palette,
            ),
            RowItem::new(
                "settings.annotation_colors",
                "settings.annotation_colors_hint",
                view()
                    .items_end()
                    .gap(px(10.0))
                    .child(picker_button(
                        move || t!("settings.annotation_colors_choose"),
                        move || colors_open.update(|open| *open = !*open),
                    ))
                    .child(when(
                        move || colors_open.get(),
                        move || view().w(px(360.0)).child(colors::inline_color_editor(live)),
                    )),
            ),
            RowItem::new(
                "settings.margin_notes",
                "settings.margin_notes_hint",
                on_off(
                    "settings.margin_notes",
                    move || live.read(|s| s.flag(MARGIN_NOTES).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(MARGIN_NOTES, on.then_some(true))),
                ),
            ),
            RowItem::new(
                "settings.comment_icon_pack",
                "settings.comment_icon_pack_hint",
                comment_icon_pack_picker(live),
            ),
            RowItem::new(
                "settings.comment_margin_icon_size",
                "settings.comment_margin_icon_size_hint",
                number_field(
                    live,
                    "settings.comment_margin_icon_size",
                    COMMENT_MARGIN_ICON_SIZE,
                    f64::from(DEFAULT_MARGIN_ICON_SIZE),
                    (
                        f64::from(MIN_MARGIN_ICON_SIZE),
                        f64::from(MAX_MARGIN_ICON_SIZE),
                    ),
                    4.0,
                    "settings.unit.pixels",
                ),
            ),
            RowItem::new(
                "settings.comment_popup_font_pt",
                "settings.comment_popup_font_pt_hint",
                number_field(
                    live,
                    "settings.comment_popup_font_pt",
                    COMMENT_POPUP_FONT_PT,
                    f64::from(DEFAULT_COMMENT_POPUP_FONT_PT),
                    (
                        f64::from(MIN_COMMENT_POPUP_FONT_PT),
                        f64::from(MAX_COMMENT_POPUP_FONT_PT),
                    ),
                    1.0,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.comment_popup_width",
                "settings.comment_popup_width_hint",
                number_field(
                    live,
                    "settings.comment_popup_width",
                    COMMENT_POPUP_WIDTH,
                    f64::from(DEFAULT_COMMENT_POPUP_WIDTH),
                    (
                        f64::from(MIN_COMMENT_POPUP_WIDTH),
                        f64::from(MAX_COMMENT_POPUP_WIDTH),
                    ),
                    20.0,
                    "settings.unit.pixels",
                ),
            ),
            RowItem::new(
                "settings.comment_popup_scale_with_zoom",
                "settings.comment_popup_scale_with_zoom_hint",
                on_off(
                    "settings.comment_popup_scale_with_zoom",
                    move || live.read(|s| s.flag(COMMENT_POPUP_SCALE_WITH_ZOOM).unwrap_or(true)),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(COMMENT_POPUP_SCALE_WITH_ZOOM, (!on).then_some(false));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.comment_max_zoom_scale",
                "settings.comment_max_zoom_scale_hint",
                number_field(
                    live,
                    "settings.comment_max_zoom_scale",
                    COMMENT_MAX_ZOOM_SCALE,
                    f64::from(DEFAULT_COMMENT_MAX_ZOOM_PCT),
                    (
                        f64::from(MIN_COMMENT_MAX_ZOOM_PCT),
                        f64::from(MAX_COMMENT_MAX_ZOOM_PCT),
                    ),
                    25.0,
                    "settings.unit.percent",
                ),
            ),
            RowItem::new(
                "settings.callout_dropcap_wrap",
                "settings.callout_dropcap_wrap_hint",
                on_off(
                    "settings.callout_dropcap_wrap",
                    move || live.read(|s| s.flag(CALLOUT_DROPCAP_WRAP).unwrap_or(true)),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(CALLOUT_DROPCAP_WRAP, (!on).then_some(false));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.callout_formatting",
                "settings.callout_formatting_hint",
                segmented()
                    .child(segment(
                        "settings.callout_formatting.formatted",
                        move || !live.read(|s| s.flag(CALLOUT_SHOW_RAW_SYNTAX).unwrap_or(false)),
                        move || {
                            live.change(|s| {
                                s.set_flag(CALLOUT_SHOW_RAW_SYNTAX, None);
                            });
                        },
                    ))
                    .child(segment(
                        "settings.callout_formatting.markdown",
                        move || live.read(|s| s.flag(CALLOUT_SHOW_RAW_SYNTAX).unwrap_or(false)),
                        move || {
                            live.change(|s| {
                                s.set_flag(CALLOUT_SHOW_RAW_SYNTAX, Some(true));
                            });
                        },
                    )),
            ),
            RowItem::new(
                "settings.polygon_sides",
                "settings.polygon_sides_hint",
                number_field(
                    live,
                    "settings.polygon_sides",
                    POLYGON_SIDES,
                    f64::from(DEFAULT_SIDES),
                    counts,
                    1.0,
                    "settings.unit.sides",
                ),
            ),
            RowItem::new(
                "settings.star_points",
                "settings.star_points_hint",
                number_field(
                    live,
                    "settings.star_points",
                    STAR_POINTS,
                    f64::from(DEFAULT_SIDES),
                    counts,
                    1.0,
                    "settings.unit.star_points",
                ),
            ),
        ],
    );

    let modes_card = card_from_rows(
        "settings.section.modes",
        query,
        vec![
            RowItem::new(
                "settings.pen_to_write",
                "settings.pen_to_write_hint",
                on_off(
                    "settings.pen_to_write",
                    move || live.read(|s| s.flag(PEN_TO_WRITE).unwrap_or(true)),
                    move |on| live.change(|s| s.set_flag(PEN_TO_WRITE, (!on).then_some(false))),
                ),
            ),
            RowItem::new(
                "settings.finger_draws",
                "settings.finger_draws_hint",
                on_off(
                    "settings.finger_draws",
                    move || live.read(|s| s.flag(FINGER_DRAWS).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(FINGER_DRAWS, on.then_some(true))),
                ),
            ),
            RowItem::new(
                "settings.pen_icon_style",
                "settings.pen_icon_style_hint",
                pen_icon_style_selector(live),
            ),
            RowItem::new(
                "settings.ink_nib_min_pt",
                "settings.ink_nib_min_pt_hint",
                custom_number_field(
                    "settings.ink_nib_min_pt",
                    move || f64::from(favorites::nib_size_bounds(live).0),
                    move || {
                        let (_, max_pt) = favorites::nib_size_bounds(live);
                        (0.1, 20.0_f64.min(f64::from(max_pt)).max(0.1))
                    },
                    move |val| favorites::set_nib_min_pt(live, val),
                    0.25,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.ink_nib_max_pt",
                "settings.ink_nib_max_pt_hint",
                custom_number_field(
                    "settings.ink_nib_max_pt",
                    move || f64::from(favorites::nib_size_bounds(live).1),
                    move || {
                        let (min_pt, _) = favorites::nib_size_bounds(live);
                        (1.0_f64.max(f64::from(min_pt)).min(120.0), 120.0)
                    },
                    move |val| favorites::set_nib_max_pt(live, val),
                    1.0,
                    "settings.unit.points",
                ),
            ),
            RowItem::new(
                "settings.pen_pointer_style",
                "settings.pen_pointer_style_hint",
                pen_pointer_style_selector(live),
            ),
            RowItem::new(
                "settings.pen_pointer_size",
                "settings.pen_pointer_size_hint",
                number_field(
                    live,
                    "settings.pen_pointer_size",
                    PEN_POINTER_SIZE_PX,
                    DEFAULT_PEN_POINTER_SIZE_PX,
                    (MIN_PEN_POINTER_SIZE_PX, MAX_PEN_POINTER_SIZE_PX),
                    2.0,
                    "settings.unit.px",
                ),
            ),
            RowItem::new(
                "settings.toolbar_style",
                "settings.toolbar_style_hint",
                view()
                    .w(px(300.0))
                    .child(crate::modes::toolbar_style_picker(live)),
            ),
            RowItem::new(
                "settings.toolbar_icon_pack",
                "settings.toolbar_icon_pack_hint",
                view()
                    .w(px(420.0))
                    .child(crate::modes::toolbar_pack_picker(live)),
            ),
            RowItem::new(
                "settings.ui_icon_colors",
                "settings.ui_icon_colors_hint",
                crate::modes::toolbar_icon_color_picker(live),
            ),
            RowItem::new(
                "settings.toolbar_icon_size",
                "settings.toolbar_icon_size_hint",
                number_field(
                    live,
                    "settings.toolbar_icon_size",
                    crate::toolbar_icons::TOOLBAR_ICON_SIZE_PX,
                    crate::toolbar_icons::DEFAULT_TOOLBAR_ICON_SIZE_PX,
                    (
                        crate::toolbar_icons::MIN_TOOLBAR_ICON_SIZE_PX,
                        crate::toolbar_icons::MAX_TOOLBAR_ICON_SIZE_PX,
                    ),
                    2.0,
                    "settings.unit.px",
                ),
            ),
            RowItem::new(
                "settings.sidebar_icon_size",
                "settings.sidebar_icon_size_hint",
                number_field(
                    live,
                    "settings.sidebar_icon_size",
                    crate::toolbar_icons::SIDEBAR_ICON_SIZE_PX,
                    crate::toolbar_icons::DEFAULT_SIDEBAR_ICON_SIZE_PX,
                    (
                        crate::toolbar_icons::MIN_SIDEBAR_ICON_SIZE_PX,
                        crate::toolbar_icons::MAX_SIDEBAR_ICON_SIZE_PX,
                    ),
                    2.0,
                    "settings.unit.px",
                ),
            ),
            RowItem::new(
                "settings.sidebar_icon_style",
                "settings.sidebar_icon_style_hint",
                sidebar_icon_style_selector(live),
            ),
            RowItem::new(
                "settings.toolbar",
                "settings.toolbar_hint",
                view()
                    .items_end()
                    .gap(px(10.0))
                    .child(picker_button(
                        move || t!("settings.toolbar_customize"),
                        move || toolbar_open.update(|open| *open = !*open),
                    ))
                    .child(when(
                        move || toolbar_open.get(),
                        move || {
                            view()
                                .w(px(460.0))
                                .child(crate::modes::inline_customize_panel(live))
                        },
                    )),
            ),
        ],
    );

    let popup_matches = query.is_none_or(|needle| {
        matches_query(&t!("settings.section.selection_popup"), needle)
            || matches_query(&t!("annotate.popup.customize_hint"), needle)
            || matches_query(&t!("annotate.popup.picker_icon"), needle)
            || matches_query(&t!("annotate.popup.picker_icon_hint"), needle)
            || matches_query(&t!("annotate.popup.remember_color"), needle)
            || matches_query(&t!("annotate.popup.remember_color_hint"), needle)
            || matches_query(&t!("annotate.popup.colored_icons"), needle)
            || matches_query(&t!("annotate.popup.colored_icons_hint"), needle)
            || ColorPickerIcon::ALL
                .iter()
                .any(|icon| matches_query(&t!(icon.label_key()), needle))
            || PopupItem::ALL
                .iter()
                .any(|item| matches_query(&t!(item.label_key()), needle))
    });
    let popup_card = popup_matches.then(|| {
        settings_card(
            "settings.section.selection_popup",
            selection_popup_settings_rows(live),
        )
    });

    let laser_card = card_from_rows(
        "settings.section.laser_pointer",
        query,
        vec![
            RowItem::new(
                "settings.laser_mode",
                "settings.laser_mode_hint",
                view()
                    .w(px(340.0))
                    .child(crate::annotate::laser::laser_mode_selector(live)),
            ),
            RowItem::new(
                "settings.laser_color",
                "settings.laser_color_hint",
                crate::annotate::laser::laser_color_settings_control(live),
            ),
            RowItem::new(
                "settings.laser_width",
                "settings.laser_width_hint",
                view()
                    .w(px(280.0))
                    .child(crate::annotate::laser::laser_width_control(
                        live,
                        crate::annotate::laser::LaserControlHeader::Bare,
                    )),
            ),
            RowItem::new(
                "settings.laser_disappear",
                "settings.laser_disappear_hint",
                view()
                    .w(px(280.0))
                    .child(crate::annotate::laser::laser_disappear_control(
                        live,
                        crate::annotate::laser::LaserControlHeader::Bare,
                    )),
            ),
        ],
    );

    [annotation_card, popup_card, modes_card, laser_card]
        .into_iter()
        .flatten()
        .collect()
}

// ---------------------------------------------------------------------------
// Section 6: Print & Links
// ---------------------------------------------------------------------------

fn print_and_links_cards(live: Live, query: Option<&str>) -> Vec<View> {
    let scaling = move || live.read(|s| Scaling::parse(s.text(PRINT_SCALING)));
    let choose_scaling = move |choice: Scaling| {
        live.change(|s| {
            s.set_text(
                PRINT_SCALING,
                (choice != Scaling::default()).then_some(choice.name()),
            );
        });
    };
    let segments = Scaling::ALL.into_iter().fold(segmented(), |group, choice| {
        let label = match choice {
            Scaling::Shrink => "settings.print_scaling.shrink",
            Scaling::Fit => "settings.print_scaling.fit",
            Scaling::Actual => "settings.print_scaling.actual",
        };
        group.child(segment(
            label,
            move || scaling() == choice,
            move || choose_scaling(choice),
        ))
    });
    let annotations = move || live.read(|s| s.flag(PRINT_ANNOTATIONS).unwrap_or(true));
    let print_query = query.filter(|q| !matches_query(&t!("settings.section.print"), q));
    let print_card = card_from_rows(
        "settings.section.print",
        print_query,
        vec![
            RowItem::new(
                "settings.print_scaling",
                "settings.print_scaling_hint",
                segments,
            ),
            RowItem::new(
                "settings.print_annotations",
                "settings.print_annotations_hint",
                on_off("settings.print_annotations", annotations, move |on| {
                    live.change(|s| s.set_flag(PRINT_ANNOTATIONS, (!on).then_some(false)));
                }),
            ),
        ],
    );

    let previews = move || live.read(|s| s.flag(REF_PREVIEW)).unwrap_or(true);
    let links_query = query.filter(|q| !matches_query(&t!("settings.section.links"), q));
    let links_card = card_from_rows(
        "settings.section.links",
        links_query,
        vec![
            RowItem::new(
                "settings.ref_preview",
                "settings.ref_preview_hint",
                on_off("settings.ref_preview", previews, move |on| {
                    live.change(|s| s.set_flag(REF_PREVIEW, (!on).then_some(false)));
                }),
            ),
            RowItem::new(
                "settings.ref_preview_max_width",
                "settings.ref_preview_max_width_hint",
                number_field(
                    live,
                    "settings.ref_preview_max_width",
                    REF_PREVIEW_MAX_WIDTH,
                    DEFAULT_PREVIEW_MAX_WIDTH,
                    (MIN_PREVIEW_MAX_WIDTH, MAX_PREVIEW_MAX_WIDTH),
                    5.0,
                    "settings.unit.percent",
                ),
            ),
        ],
    );

    let url_hover_matches = query.is_none_or(|q| {
        matches_query(&t!("settings.section.url_hover"), q)
            || matches_query(&t!("settings.url_hover_style"), q)
            || matches_query(&t!("settings.url_hover_style_hint"), q)
            || matches_query(&t!("settings.url_hover_colors"), q)
            || matches_query(&t!("settings.url_color_https"), q)
            || matches_query(&t!("settings.url_color_http"), q)
            || matches_query(&t!("settings.url_color_host"), q)
            || matches_query(&t!("settings.url_color_path"), q)
            || matches_query(&t!("settings.url_color_query"), q)
    });
    let url_hover_card = url_hover_matches.then(|| {
        settings_card(
            "settings.section.url_hover",
            vec![
                view()
                    .p_4()
                    .child(crate::url_hover::url_hover_settings_section(live)),
            ],
        )
    });

    [print_card, links_card, url_hover_card]
        .into_iter()
        .flatten()
        .collect()
}

/// The protocol list as the setting keeps it: lower case, comma-separated, without blanks or repeats.
fn tidy_protocols(text: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    for protocol in text
        .split([',', ' '])
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        let protocol = protocol.trim_end_matches(':').to_ascii_lowercase();
        if !kept.contains(&protocol) {
            kept.push(protocol);
        }
    }
    kept.join(",")
}

// ---------------------------------------------------------------------------
// Advanced Settings (Security & Sandbox, Packs & Services, settings.toml Inspector)
// ---------------------------------------------------------------------------

fn advanced_cards(live: Live, query: Option<&str>) -> Vec<View> {
    let mut cards = Vec::new();
    if let Some(card) = security_card(live, query) {
        cards.push(card);
    }
    if let Some(card) = packs_card(live, query) {
        cards.push(card);
    }
    if let Some(card) = phase5_card(live, query) {
        cards.push(card);
    }
    if let Some(card) = phase6_7_card(live, query) {
        cards.push(card);
    }
    if let Some(card) = toml_inspector_card(live, query) {
        cards.push(card);
    }
    cards
}

/// Optional packs card (K.21): signed index URL, offline `.expack` import, and installed/available lists.
fn packs_card(live: Live, query: Option<&str>) -> Option<View> {
    let packs_matches = match query {
        None => true,
        Some(needle) => {
            matches_query(&t!("settings.section.packs"), needle)
                || matches_query(&t!("settings.packs.index_url"), needle)
                || matches_query(&t!("settings.packs.index_url_hint"), needle)
                || matches_query(&t!("settings.packs.actions"), needle)
                || matches_query(&t!("settings.packs.actions_hint"), needle)
        }
    };
    if !packs_matches {
        return None;
    }

    let state = PacksState::new(live);
    let url_draft = signal(None::<String>);
    let commit_url = move || {
        let Some(typed) = url_draft.get_untracked() else {
            return;
        };
        url_draft.set(None);
        let trimmed = typed.trim();
        live.change(|s| s.set_text(PACKS_INDEX_URL, (!trimmed.is_empty()).then_some(trimmed)));
    };
    let url_field = input()
        .value(move || {
            url_draft.get().unwrap_or_else(|| {
                live.read(|s| s.text(PACKS_INDEX_URL).unwrap_or_default().to_owned())
            })
        })
        .on_change(move |text: &str| url_draft.set(Some(text.to_owned())))
        .on_submit(move |_: &str| commit_url())
        .on_blur(commit_url)
        .placeholder(t!("settings.packs.index_placeholder"))
        .label(t!("settings.packs.index_url"))
        .w(px(230.0))
        .h(px(32.0))
        .px_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().input)
        .focus(|s| s.border_color(move || theme().ring))
        .text_size(px(12.0))
        .text_color(move || theme().popover_foreground);

    let actions = view()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(crate::tabs::action_button(
            "settings.packs.install_file",
            crate::tabs::Tone::Plain,
            move || state.install_from_file(),
        ))
        .child(crate::tabs::action_button(
            "settings.packs.refresh_index",
            crate::tabs::Tone::Plain,
            move || state.refresh_index(),
        ))
        .child(dynamic(move || {
            if state.is_busy() {
                view().child(crate::tabs::action_button(
                    "settings.packs.cancel",
                    crate::tabs::Tone::Plain,
                    move || state.cancel_download(),
                ))
            } else {
                view()
            }
        }));

    let unavailable_notice = if packs::packs_available() {
        view()
    } else {
        view().pt_1().child(
            text(move || t!("packs.unavailable"))
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        )
    };
    let status_bar = dynamic(move || match state.status() {
        Some(message) => view().pt_1().child(
            text(message)
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        ),
        None => view(),
    });
    let installed_list = dynamic(move || {
        let items = state.installed();
        if items.is_empty() {
            return view().py_1().child(
                text(move || t!("settings.packs.none_installed"))
                    .text_size(px(12.0))
                    .text_color(move || theme().muted_foreground),
            );
        }
        items.into_iter().fold(view().gap_1().pt_1(), |list, item| {
            let id = item.manifest.id.clone();
            let title = item.manifest.title.clone();
            let meta = format!("v{} - {}", item.manifest.version, item.manifest.id);
            list.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .child(
                        view()
                            .flex_1()
                            .gap_0p5()
                            .child(
                                text(title)
                                    .text_size(px(13.0))
                                    .text_color(move || theme().popover_foreground),
                            )
                            .child(
                                text(meta)
                                    .text_size(px(12.0))
                                    .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(crate::tabs::action_button(
                        "settings.packs.remove",
                        crate::tabs::Tone::Plain,
                        move || state.remove(id.clone()),
                    )),
            )
        })
    });
    let available_list = dynamic(move || {
        let entries = state.available();
        if entries.is_empty() {
            return view();
        }
        entries.into_iter().fold(
            view().gap_1().pt_2().child(
                text(move || t!("settings.packs.available_title"))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().muted_foreground),
            ),
            |list, entry| {
                let title = entry.title.clone();
                let meta = format!("v{} - {}", entry.version, format_size(entry.size));
                list.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .py_1()
                        .child(
                            view()
                                .flex_1()
                                .gap_0p5()
                                .child(
                                    text(title)
                                        .text_size(px(13.0))
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(
                                    text(meta)
                                        .text_size(px(12.0))
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(crate::tabs::action_button(
                            "settings.packs.download",
                            crate::tabs::Tone::Plain,
                            move || state.download(entry.clone()),
                        )),
                )
            },
        )
    });

    let details = view()
        .px(px(16.0))
        .py(px(10.0))
        .border_t_1()
        .border_t_color(move || theme().border)
        .child(unavailable_notice)
        .child(status_bar)
        .child(installed_list)
        .child(available_list);

    Some(settings_card(
        "settings.section.packs",
        vec![
            card_row(
                RowDivider::First,
                "settings.packs.index_url",
                "settings.packs.index_url_hint",
                url_field,
            ),
            card_row(
                RowDivider::Divided,
                "settings.packs.actions",
                "settings.packs.actions_hint",
                actions,
            ),
            details,
        ],
    ))
}

/// Phase 5 settings: Folder watch (F.9), Workspace rules (W.12), SyncTeX preset (R.27),
/// Bionic reading (R.22), Neural offline voice (U.6), and UI control channel (E.4).
fn phase5_card(live: Live, query: Option<&str>) -> Option<View> {
    use crate::shell::control_channel::{
        CONTROL_CHANNEL_ENABLED, CONTROL_CHANNEL_MODE, ControlChannelMode,
    };
    use crate::shell::reading_extra::{BIONIC_ENABLED, SYNCTEX_PRESET};
    use crate::study_ui::{StudyState, phase5::NEURAL_VOICE_ID};
    use ecclesia_features::library::{Library, WatchDepth};

    let rules_open = signal(false);

    let watch_status = signal(String::new());
    let add_watched_folder = move || {
        let answer = file_dialog().title(t!("settings.watch.add")).open_folder();
        spawn(async move {
            if let Ok(Some(dir)) = answer.await
                && let Some(store) = crate::library::store()
            {
                let lib = Library::new(store);
                let _ = lib.watch_folder(&dir, WatchDepth::Recursive);
                if let Ok(report) = lib.reconcile_watched() {
                    watch_status.set(t!(
                        "library.folder_watched",
                        added = report.added,
                        updated = report.modified
                    ));
                }
            }
        });
    };

    let current_preset =
        move || live.read(|s| s.text(SYNCTEX_PRESET).unwrap_or("vscode").to_owned());
    let set_preset = move |id: &str| {
        let owned = id.to_owned();
        live.change(|s| s.set_text(SYNCTEX_PRESET, Some(owned.as_str())));
    };
    let presets = [
        ("vscode", "settings.synctex.vscode"),
        ("vim", "settings.synctex.vim"),
        ("emacs", "settings.synctex.emacs"),
        ("texstudio", "settings.synctex.texstudio"),
    ]
    .into_iter()
    .fold(segmented(), |row, (id, label)| {
        row.child(segment(
            label,
            move || current_preset() == id,
            move || set_preset(id),
        ))
    });

    let neural_voices = StudyState::installed_neural_voices();
    let current_voice = move || live.read(|s| s.text(NEURAL_VOICE_ID).map(str::to_owned));
    let voice_picker = if neural_voices.is_empty() {
        segmented().child(segment(
            "settings.neural_voice.system",
            move || current_voice().is_none(),
            move || live.change(|s| s.set_text(NEURAL_VOICE_ID, None)),
        ))
    } else {
        let mut bar = segmented().child(segment(
            "settings.neural_voice.system",
            move || current_voice().is_none(),
            move || live.change(|s| s.set_text(NEURAL_VOICE_ID, None)),
        ));
        for (vid, vlabel) in neural_voices {
            let vid_sig = signal(vid);
            bar = bar.child(segment_owned(
                vlabel,
                move || vid_sig.with(|v| current_voice().as_deref() == Some(v.as_str())),
                move || {
                    vid_sig
                        .with(|v| live.change(|s| s.set_text(NEURAL_VOICE_ID, Some(v.as_str()))));
                },
            ));
        }
        bar
    };

    let current_control_mode =
        move || live.read(|s| ControlChannelMode::parse(s.text(CONTROL_CHANNEL_MODE)));
    let control_channel_mode_picker = segmented()
        .child(segment(
            "settings.control_channel_mode_read_only",
            move || current_control_mode() == ControlChannelMode::ReadOnly,
            move || live.change(|s| s.set_text(CONTROL_CHANNEL_MODE, None)),
        ))
        .child(segment(
            "settings.control_channel_mode_full",
            move || current_control_mode() == ControlChannelMode::Full,
            move || {
                live.change(|s| {
                    s.set_text(
                        CONTROL_CHANNEL_MODE,
                        Some(ControlChannelMode::Full.as_str()),
                    );
                });
            },
        ));

    let effective_query = query.filter(|q| !matches_query(&t!("settings.section.advanced"), q));
    card_from_rows(
        "settings.section.advanced",
        effective_query,
        vec![
            RowItem::new(
                "settings.bionic",
                "settings.bionic_hint",
                on_off(
                    "settings.bionic",
                    move || live.read(|s| s.flag(BIONIC_ENABLED).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(BIONIC_ENABLED, on.then_some(true))),
                ),
            ),
            RowItem::new("settings.synctex", "settings.synctex_hint", presets),
            RowItem::new(
                "settings.neural_voice",
                "settings.neural_voice_hint",
                voice_picker,
            ),
            RowItem::new(
                "settings.watch",
                "settings.watch_hint",
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(picker_button(
                        move || {
                            let s = watch_status.get();
                            if s.is_empty() {
                                t!("settings.watch.add")
                            } else {
                                s
                            }
                        },
                        add_watched_folder,
                    )),
            ),
            RowItem::new(
                "settings.workspace_rules",
                "settings.workspace_rules_hint",
                view()
                    .items_end()
                    .gap(px(10.0))
                    .child(picker_button(
                        move || t!("command.workspace_rules"),
                        move || rules_open.update(|open| *open = !*open),
                    ))
                    .child(when(
                        move || rules_open.get(),
                        move || {
                            view()
                                .w(px(460.0))
                                .child(crate::shell::library_ui::inline_workspace_rules_panel())
                        },
                    )),
            ),
            RowItem::new(
                "settings.control_channel",
                "settings.control_channel_hint",
                on_off(
                    "settings.control_channel",
                    move || live.read(|s| s.flag(CONTROL_CHANNEL_ENABLED).unwrap_or(false)),
                    move |on| {
                        live.change(|s| s.set_flag(CONTROL_CHANNEL_ENABLED, on.then_some(true)));
                    },
                ),
            ),
            RowItem::new(
                "settings.control_channel_mode",
                "settings.control_channel_mode_hint",
                control_channel_mode_picker,
            ),
        ],
    )
}

/// Phase 6 & 7 settings: AI consent & providers (I.1), PII redaction & budget, Google Lens
/// online toggle (R.31), CAD drawing view defaults (R.26), and TSA remote consent (O.14/O.20).
fn phase6_7_card(live: Live, query: Option<&str>) -> Option<View> {
    use crate::shell::ai_ui::{
        AI_CONSENT_MODE, AI_ENDPOINT_URL, AI_MODEL_NAME, AI_PROVIDER_KIND, AI_REDACTION_MODE,
        AI_SESSION_BUDGET, LENS_ONLINE_ENABLED, load_ai_api_key, password_field, store_ai_api_key,
    };
    use crate::shell::forms_sign_ui::{TSA_REMOTE_CONSENT, TSA_REMOTE_URL};
    use crate::shell::pro_pdf_ui::{CAD_BACKGROUND_MODE, CAD_ENHANCE_MODE, CAD_LINE_WEIGHTS};

    let consent_picker = [
        ("disabled", "settings.ai.consent_off"),
        ("local", "settings.ai.consent_local"),
        ("prompt", "settings.ai.consent_prompt"),
        ("cloud", "settings.ai.consent_cloud"),
    ]
    .into_iter()
    .fold(segmented(), |row, (id, label)| {
        row.child(segment(
            label,
            move || live.read(|s| s.text(AI_CONSENT_MODE).unwrap_or("local") == id),
            move || live.change(|s| s.set_text(AI_CONSENT_MODE, Some(id))),
        ))
    });

    let provider_picker = [
        ("ollama", "settings.ai.provider_ollama"),
        ("llama_server", "settings.ai.provider_llama"),
        ("openai", "settings.ai.provider_openai"),
        ("anthropic", "settings.ai.provider_anthropic"),
        ("gemini", "settings.ai.provider_gemini"),
    ]
    .into_iter()
    .fold(segmented(), |row, (id, label)| {
        row.child(segment(
            label,
            move || live.read(|s| s.text(AI_PROVIDER_KIND).unwrap_or("ollama") == id),
            move || live.change(|s| s.set_text(AI_PROVIDER_KIND, Some(id))),
        ))
    });

    let cad_picker = [
        ("auto", "settings.cad.auto"),
        ("on", "settings.cad.on"),
        ("off", "settings.cad.off"),
    ]
    .into_iter()
    .fold(segmented(), |row, (id, label)| {
        row.child(segment(
            label,
            move || live.read(|s| s.text(CAD_ENHANCE_MODE).unwrap_or("auto") == id),
            move || live.change(|s| s.set_text(CAD_ENHANCE_MODE, Some(id))),
        ))
    });

    let cad_bg_picker = [
        ("light", "settings.cad.light"),
        ("blueprint", "settings.cad.blueprint"),
    ]
    .into_iter()
    .fold(segmented(), |row, (id, label)| {
        row.child(segment(
            label,
            move || live.read(|s| s.text(CAD_BACKGROUND_MODE).unwrap_or("light") == id),
            move || live.change(|s| s.set_text(CAD_BACKGROUND_MODE, Some(id))),
        ))
    });

    let text_setting = |key: &'static str, label: &'static str, placeholder: &'static str| {
        let draft = signal(None::<String>);
        let commit = move || {
            let Some(typed) = draft.get_untracked() else {
                return;
            };
            draft.set(None);
            let trimmed = typed.trim();
            live.change(|s| s.set_text(key, (!trimmed.is_empty()).then_some(trimmed)));
        };
        input()
            .value(move || {
                draft
                    .get()
                    .unwrap_or_else(|| live.read(|s| s.text(key).unwrap_or_default().to_owned()))
            })
            .on_change(move |text: &str| draft.set(Some(text.to_owned())))
            .on_submit(move |_: &str| commit())
            .on_blur(commit)
            .placeholder(t!(placeholder))
            .label(t!(label))
            .w(px(230.0))
            .h(px(32.0))
            .px_2()
            .rounded(px(CONTROL_RADIUS))
            .border_1()
            .border_color(move || theme().input)
            .focus(|s| s.border_color(move || theme().ring))
            .text_size(px(12.0))
            .text_color(move || theme().popover_foreground)
    };

    let effective_query = query.filter(|q| !matches_query(&t!("settings.section.ai_pro"), q));
    let api_key_visible = effective_query.is_none_or(|q| {
        matches_query(&t!("settings.ai.api_key"), q)
            || matches_query(&t!("settings.ai.api_key_hint"), q)
    });
    let initial_api_key = if api_key_visible {
        untracked(|| load_ai_api_key(live)).unwrap_or_default()
    } else {
        String::new()
    };
    let api_key = signal(initial_api_key);
    let api_key_error = signal(None::<String>);
    let save_api_key = move |val: String| {
        let result = store_ai_api_key(live, &val);
        api_key.set(val);
        match result {
            Ok(()) => api_key_error.set(None),
            Err(err) => {
                log::warn!("settings: failed to persist AI API key: {err}");
                api_key_error.set(Some(err));
            }
        }
    };
    let api_key_control = view()
        .w(px(360.0))
        .gap_1()
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(view().flex_1().min_w(px(0.0)).child(password_field(
                    move || api_key.get(),
                    save_api_key,
                    t!("settings.ai.api_key_placeholder"),
                    t!("settings.ai.api_key"),
                )))
                .child(when(
                    move || api_key.with(|k| !k.is_empty()),
                    move || {
                        button()
                            .accessibility_label(t!("settings.ai.api_key_clear"))
                            .on_press(move || save_api_key(String::new()))
                            .h(px(34.0))
                            .px_2p5()
                            .flex_shrink_0()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().secondary)
                            .items_center()
                            .justify_center()
                            .hover(|s| s.opacity(0.9))
                            .active(|s| s.opacity(0.75))
                            .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                            .child(
                                text(move || t!("settings.ai.api_key_clear"))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().secondary_foreground),
                            )
                    },
                )),
        )
        .child(when(
            move || api_key_error.with(Option::is_some),
            move || {
                text(move || api_key_error.get().unwrap_or_default())
                    .text_size(px(11.5))
                    .text_color(move || theme().destructive)
            },
        ));

    card_from_rows(
        "settings.section.ai_pro",
        effective_query,
        vec![
            RowItem::new(
                "settings.ai.consent",
                "settings.ai.consent_hint",
                consent_picker,
            ),
            RowItem::new(
                "settings.ai.provider",
                "settings.ai.provider_hint",
                provider_picker,
            ),
            RowItem::new(
                "settings.ai.endpoint",
                "settings.ai.endpoint_hint",
                text_setting(
                    AI_ENDPOINT_URL,
                    "settings.ai.endpoint",
                    "settings.ai.endpoint_placeholder",
                ),
            ),
            RowItem::new(
                "settings.ai.model",
                "settings.ai.model_hint",
                text_setting(
                    AI_MODEL_NAME,
                    "settings.ai.model",
                    "settings.ai.model_placeholder",
                ),
            ),
            RowItem::new(
                "settings.ai.api_key",
                "settings.ai.api_key_hint",
                api_key_control,
            ),
            RowItem::new(
                "settings.ai.redact",
                "settings.ai.redact_hint",
                on_off(
                    "settings.ai.redact",
                    move || {
                        live.read(|s| s.text(AI_REDACTION_MODE).unwrap_or("redact") == "redact")
                    },
                    move |on| {
                        live.change(|s| {
                            s.set_text(AI_REDACTION_MODE, Some(if on { "redact" } else { "raw" }));
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.ai.budget",
                "settings.ai.budget_hint",
                number_field(
                    live,
                    "settings.ai.budget",
                    AI_SESSION_BUDGET,
                    0.0,
                    (0.0, 2_000_000.0),
                    5_000.0,
                    "settings.ai.budget_unit",
                ),
            ),
            RowItem::new(
                "settings.lens.online",
                "settings.lens.online_hint",
                on_off(
                    "settings.lens.online",
                    move || live.read(|s| s.flag(LENS_ONLINE_ENABLED).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(LENS_ONLINE_ENABLED, Some(on))),
                ),
            ),
            RowItem::new("settings.cad.mode", "settings.cad.mode_hint", cad_picker),
            RowItem::new(
                "settings.cad.background",
                "settings.cad.background_hint",
                cad_bg_picker,
            ),
            RowItem::new(
                "settings.cad.weights",
                "settings.cad.weights_hint",
                on_off(
                    "settings.cad.weights",
                    move || {
                        live.read(|s| s.text(CAD_LINE_WEIGHTS).unwrap_or("respect") == "uniform")
                    },
                    move |on| {
                        live.change(|s| {
                            s.set_text(
                                CAD_LINE_WEIGHTS,
                                Some(if on { "uniform" } else { "respect" }),
                            );
                        });
                    },
                ),
            ),
            RowItem::new(
                "settings.tsa.consent",
                "settings.tsa.consent_hint",
                on_off(
                    "settings.tsa.consent",
                    move || live.read(|s| s.flag(TSA_REMOTE_CONSENT).unwrap_or(false)),
                    move |on| live.change(|s| s.set_flag(TSA_REMOTE_CONSENT, Some(on))),
                ),
            ),
            RowItem::new(
                "settings.tsa.url",
                "settings.tsa.url_hint",
                text_setting(
                    TSA_REMOTE_URL,
                    "settings.tsa.url",
                    "settings.tsa.url_placeholder",
                ),
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// Advanced Card 1: Low-Level Link & Reference Preview Controls
// ---------------------------------------------------------------------------

/// Allowed external link protocols and reference hover preview limits.
fn security_card(live: Live, query: Option<&str>) -> Option<View> {
    let saved_protocols = move || {
        live.read(|s| s.text(PROTOCOLS_KEY).map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_PROTOCOLS.to_owned())
    };
    let typed_protocols = signal(None::<String>);
    let keep_protocols = move || {
        let Some(text) = typed_protocols.get_untracked() else {
            return;
        };
        typed_protocols.set(None);
        let tidy = tidy_protocols(&text);
        live.change(|s| {
            s.set_text(
                PROTOCOLS_KEY,
                (tidy != DEFAULT_PROTOCOLS).then_some(tidy.as_str()),
            );
        });
    };

    let effective_query =
        query.filter(|q| !matches_query(&t!("settings.section.links_security"), q));
    card_from_rows(
        "settings.section.links_security",
        effective_query,
        vec![
            RowItem::new(
                "settings.link_protocols",
                "settings.link_protocols_hint",
                input()
                    .value(move || typed_protocols.get().unwrap_or_else(saved_protocols))
                    .on_change(move |text: &str| typed_protocols.set(Some(text.to_owned())))
                    .on_submit(move |_: &str| keep_protocols())
                    .on_blur(keep_protocols)
                    .label(t!("settings.link_protocols"))
                    .w(px(200.0))
                    .h(px(32.0))
                    .px_3()
                    .rounded(px(CONTROL_RADIUS))
                    .border_1()
                    .border_color(move || theme().input)
                    .focus(|s| s.border_color(move || theme().ring))
                    .text_size(px(13.0))
                    .text_color(move || theme().popover_foreground),
            ),
            RowItem::new(
                "settings.ref_preview_delay",
                "settings.ref_preview_delay_hint",
                number_field(
                    live,
                    "settings.ref_preview_delay",
                    REF_PREVIEW_DELAY,
                    DEFAULT_PREVIEW_DELAY,
                    (0.0, MAX_PREVIEW_DELAY),
                    50.0,
                    "settings.unit.milliseconds",
                ),
            ),
            RowItem::new(
                "settings.ref_preview_max_width",
                "settings.ref_preview_max_width_hint",
                number_field(
                    live,
                    "settings.ref_preview_max_width",
                    REF_PREVIEW_MAX_WIDTH,
                    DEFAULT_PREVIEW_MAX_WIDTH,
                    (MIN_PREVIEW_MAX_WIDTH, MAX_PREVIEW_MAX_WIDTH),
                    5.0,
                    "settings.unit.percent",
                ),
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// Advanced Card 3: settings.toml Override Inspector
// ---------------------------------------------------------------------------

/// Redacts sensitive credential values before rendering them in the `settings.toml` inspector.
fn redacted_toml_inspector_value(key: &str, value: String) -> String {
    if key == crate::shell::ai_ui::AI_API_KEY {
        "******** (stored securely)".to_owned()
    } else {
        value
    }
}

/// Live inspector listing every non-default key currently stored in `settings.toml` with a
/// one-click Reset button and direct access to open `settings.toml`.
fn toml_inspector_card(live: Live, query: Option<&str>) -> Option<View> {
    let matches = match query {
        None => true,
        Some(needle) => {
            matches_query(&t!("settings.group.toml_inspector"), needle)
                || matches_query(&t!("settings.toml_inspector"), needle)
                || matches_query(&t!("settings.toml_inspector_hint"), needle)
        }
    };
    if !matches {
        return None;
    }

    let open_btn = button()
        .accessibility_label(t!("settings.open_file"))
        .on_press(open_settings_file)
        .h(px(30.0))
        .px_3()
        .rounded(px(CONTROL_RADIUS))
        .items_center()
        .justify_center()
        .border_1()
        .border_color(move || theme().border)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(
            text(move || t!("settings.open_file"))
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        );

    let header_row = card_row(
        RowDivider::First,
        "settings.toml_inspector",
        "settings.toml_inspector_hint",
        open_btn,
    );

    let overrides_list = dynamic(move || {
        let entries = live.read(settings::Settings::entries);
        if entries.is_empty() {
            return view()
                .px(px(16.0))
                .py(px(14.0))
                .border_t_1()
                .border_t_color(move || theme().border)
                .child(
                    text(move || t!("settings.toml_inspector_empty"))
                        .text_size(px(12.5))
                        .text_color(move || theme().muted_foreground),
                )
                .into_element();
        }
        entries
            .into_iter()
            .fold(view(), |list, (key, value)| {
                let display_value = redacted_toml_inspector_value(&key, value);
                let reset_key = key.clone();
                let reset_label = t!("settings.toml_inspector_reset_key", key = key.as_str());
                list.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .px(px(16.0))
                        .py(px(10.0))
                        .border_t_1()
                        .border_t_color(move || theme().border)
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(2.0))
                                .child(
                                    text(key)
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().foreground),
                                )
                                .child(
                                    text(display_value)
                                        .number_of_lines(1u32)
                                        .text_size(px(12.0))
                                        .tabular_nums()
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(
                            button()
                                .accessibility_label(reset_label)
                                .on_press(move || {
                                    live.change(|s| s.set_value(&reset_key, None));
                                })
                                .h(px(28.0))
                                .px(px(10.0))
                                .flex_shrink_0()
                                .rounded(px(CONTROL_RADIUS))
                                .items_center()
                                .justify_center()
                                .border_1()
                                .border_color(move || theme().border)
                                .hover(|s| s.bg(move || theme().accent))
                                .focus_visible(|s| s.border_color(move || theme().ring))
                                .child(
                                    text(move || t!("settings.toml_inspector_reset"))
                                        .text_size(px(12.0))
                                        .text_color(move || theme().popover_foreground),
                                ),
                        ),
                )
            })
            .into_element()
    });

    Some(settings_card(
        "settings.group.toml_inspector",
        vec![header_row, view().child(overrides_list)],
    ))
}

// ---------------------------------------------------------------------------
// Section 9: Shortcuts
// ---------------------------------------------------------------------------

/// Settings key remembering whether the Shortcuts page displays 2 columns (`true`, default) or 1 column.
const SHORTCUTS_TWO_COLUMNS: &str = "shortcuts_two_columns";

/// Returns whether any command's label, canonical name, or active keybinding matches `needle`.
fn any_shortcut_matches(km: &keymap::Keymap, needle: &str) -> bool {
    COMMANDS.iter().any(|cmd| {
        matches_query(&t!(cmd.label), needle)
            || matches_query(cmd.name, needle)
            || km.bindings().iter().any(|b| {
                b.id == cmd.id
                    && (matches_query(&b.keys, needle)
                        || matches_query(&key_label(&b.keys), needle))
            })
    })
}

fn shortcuts_cards(live: Live, query: Option<&str>, shortcut_capture: Signal<bool>) -> Vec<View> {
    let keymap = move || {
        live.read(|_| ());
        keymap::current()
    };
    let problems = move || {
        keymap()
            .problems()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };

    let header_matches = match query {
        None => true,
        Some(needle) => {
            matches_query(&t!("settings.shortcuts"), needle)
                || matches_query(&t!("settings.shortcuts_hint"), needle)
        }
    };
    let global_needle = query.filter(|_| !header_matches).map(str::to_owned);

    if let Some(ref needle) = global_needle
        && !any_shortcut_matches(&keymap::current(), needle)
    {
        return Vec::new();
    }

    let local_search = signal(String::new());
    let editing_cmd: Signal<Option<&'static crate::commands::Command>> = signal(None);
    let captured_key: Signal<Option<String>> = signal(None);
    let capture_error: Signal<Option<String>> = signal(None);
    let capture_ref = element_ref();

    // If Escape cleared `shortcut_capture` from the window handler, close the recorder cleanly.
    effect(move || {
        if !shortcut_capture.get() && untracked(|| editing_cmd.with(Option::is_some)) {
            editing_cmd.set(None);
            captured_key.set(None);
            capture_error.set(None);
        }
    });

    let two_cols = move || live.read(|s| s.flag(SHORTCUTS_TWO_COLUMNS)).unwrap_or(true);

    let start_edit = move |cmd: &'static crate::commands::Command| {
        editing_cmd.set(Some(cmd));
        captured_key.set(None);
        capture_error.set(None);
        shortcut_capture.set(true);
        spawn(async move {
            next_frame().await;
            capture_ref.focus();
        });
    };

    let cancel_edit = move || {
        editing_cmd.set(None);
        captured_key.set(None);
        capture_error.set(None);
        shortcut_capture.set(false);
    };

    let commit_captured = move || {
        let Some(cmd) = untracked(|| editing_cmd.get()) else {
            return;
        };
        let Some(stroke) = untracked(|| captured_key.get()) else {
            return;
        };
        if let Err(why) = keymap::validate_shortcut(&stroke) {
            capture_error.set(Some(why));
            return;
        }
        let scope = keymap::preferred_scope(&stroke);
        live.change(|s| keymap::assign_command_shortcut(s, cmd.name, scope, &stroke));
        cancel_edit();
    };

    let has_local_query = move || local_search.with(|q| !q.is_empty());
    let search_bar = view()
        .flex_1()
        .min_w(px(180.0))
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(shell_icon(ShellIcon::RailSearch, 14.0, move || {
            if crate::toolbar_icons::active_color_mode(live).is_luminous() {
                crate::toolbar_icons::semantic_shell_icon_color(
                    ShellIcon::RailSearch,
                    crate::toolbar_icons::IconColorState::Normal,
                )
            } else {
                theme().muted_foreground
            }
        }))
        .child(
            input()
                .flex_1()
                .min_w(px(0.0))
                .placeholder(t!("settings.shortcuts.search_placeholder"))
                .label(t!("settings.shortcuts.search_placeholder"))
                .text_size(px(12.5))
                .text_color(move || theme().foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().foreground))
                .value(move || local_search.get())
                .on_change(move |v: &str| local_search.set(v.to_owned())),
        )
        .child(when(has_local_query, move || {
            crate::shell::app_menu::close_x_button(
                t!("settings.search_clear"),
                18.0,
                10.0,
                9.0,
                move || local_search.set(String::new()),
            )
        }));

    let layout_toggle = segmented()
        .child(segment(
            "settings.shortcuts.two_columns",
            two_cols,
            move || live.change(|s| s.set_flag(SHORTCUTS_TWO_COLUMNS, None)),
        ))
        .child(segment(
            "settings.shortcuts.one_column",
            move || !two_cols(),
            move || live.change(|s| s.set_flag(SHORTCUTS_TWO_COLUMNS, Some(false))),
        ));

    let edit_toml = button()
        .accessibility_label(t!("settings.shortcuts_edit"))
        .on_press(open_settings_file)
        .h(px(32.0))
        .px_2p5()
        .rounded(px(CONTROL_RADIUS))
        .items_center()
        .justify_center()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(
            text(move || t!("settings.shortcuts_edit"))
                .text_size(px(12.0))
                .text_color(move || theme().popover_foreground),
        );

    let toolbar = view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(16.0))
        .py(px(12.0))
        .child(search_bar)
        .child(layout_toggle)
        .child(edit_toml);

    // Interactive VS Code-style key-capture panel shown when the user clicks any command row.
    let recorder_panel = when(
        move || editing_cmd.with(Option::is_some),
        move || {
            let active_cmd = move || editing_cmd.get();
            let is_custom = move || {
                active_cmd()
                    .is_some_and(|cmd| live.read(|s| keymap::is_user_customized(s, cmd.name)))
            };
            let conflict_msg = move || {
                let cmd = active_cmd()?;
                let stroke = captured_key.get()?;
                let other_label = keymap::conflict_for(&keymap(), cmd.id, &stroke)?;
                Some(t!("settings.shortcuts.conflict", action = t!(other_label)))
            };

            let capture_box = view()
                .flex_1()
                .min_w(px(200.0))
                .h(px(34.0))
                .px(px(12.0))
                .flex_row()
                .items_center()
                .justify_between()
                .rounded(px(CONTROL_RADIUS))
                .border_2()
                .border_color(move || theme().primary)
                .bg(move || theme().background)
                .focusable(true)
                .element_ref(&capture_ref)
                .capture_keys(KeyCapture::All)
                .on_key_down(move |ev: &KeyEvent| {
                    if ev.repeat {
                        return;
                    }
                    let unmodified = !ev.modifiers.ctrl
                        && !ev.modifiers.alt
                        && !ev.modifiers.shift
                        && !ev.modifiers.cmd;
                    if unmodified && ev.key.eq_ignore_ascii_case("escape") {
                        cancel_edit();
                        return;
                    }
                    if unmodified
                        && ev.key.eq_ignore_ascii_case("enter")
                        && untracked(|| captured_key.with(Option::is_some))
                    {
                        commit_captured();
                        return;
                    }
                    if let Some(stroke) = keymap::key_event_to_shortcut(ev) {
                        match keymap::validate_shortcut(&stroke) {
                            Ok(()) => {
                                capture_error.set(None);
                                captured_key.set(Some(stroke));
                            }
                            Err(why) => {
                                captured_key.set(None);
                                capture_error.set(Some(why));
                            }
                        }
                    }
                })
                .child(dynamic(move || {
                    if let Some(stroke) = captured_key.get() {
                        keycaps(move || vec![key_label(&stroke)], KeycapScope::Window)
                            .into_element()
                    } else {
                        text(move || t!("settings.shortcuts.press_keys"))
                            .text_size(px(12.5))
                            .text_color(move || theme().muted_foreground)
                            .into_element()
                    }
                }));

            let action_btn = |label_key: &'static str, primary: bool, press: Box<dyn Fn()>| {
                button()
                    .accessibility_label(t!(label_key))
                    .on_press(press)
                    .h(px(32.0))
                    .px_2p5()
                    .rounded(px(CONTROL_RADIUS))
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(move || {
                        if primary {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if primary {
                            theme().primary
                        } else {
                            theme().background
                        }
                    })
                    .hover(move |s| {
                        s.bg(move || {
                            if primary {
                                theme().primary
                            } else {
                                theme().accent
                            }
                        })
                    })
                    .child(
                        text(move || t!(label_key))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || {
                                if primary {
                                    theme().primary_foreground
                                } else {
                                    theme().popover_foreground
                                }
                            }),
                    )
            };

            view()
                .mx(px(16.0))
                .mb(px(12.0))
                .p(px(12.0))
                .gap(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().primary)
                .bg(move || theme().accent)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            text(move || {
                                active_cmd().map_or_else(String::new, |cmd| {
                                    t!("settings.shortcuts.editing_for", action = t!(cmd.label))
                                })
                            })
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().foreground),
                        )
                        .child(
                            text(move || {
                                active_cmd().map_or_else(String::new, |cmd| cmd.name.to_owned())
                            })
                            .text_size(px(12.5))
                            .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(capture_box)
                        .child(when(
                            move || captured_key.with(Option::is_some),
                            move || {
                                action_btn(
                                    "settings.shortcuts.assign",
                                    true,
                                    Box::new(commit_captured),
                                )
                            },
                        ))
                        .child(action_btn(
                            "settings.shortcuts.unbind",
                            false,
                            Box::new(move || {
                                if let Some(cmd) = untracked(|| editing_cmd.get()) {
                                    live.change(|s| {
                                        keymap::set_command_shortcut(
                                            s,
                                            cmd.name,
                                            Scope::Window,
                                            None,
                                        );
                                    });
                                    cancel_edit();
                                }
                            }),
                        ))
                        .child(when(is_custom, move || {
                            action_btn(
                                "settings.shortcuts.reset",
                                false,
                                Box::new(move || {
                                    if let Some(cmd) = untracked(|| editing_cmd.get()) {
                                        live.change(|s| {
                                            keymap::reset_command_shortcut(s, cmd.name);
                                        });
                                        cancel_edit();
                                    }
                                }),
                            )
                        }))
                        .child(action_btn(
                            "settings.shortcuts.cancel",
                            false,
                            Box::new(cancel_edit),
                        )),
                )
                .child(when(
                    move || capture_error.with(Option::is_some),
                    move || {
                        text(move || capture_error.get().unwrap_or_default())
                            .text_size(px(12.5))
                            .text_color(move || theme().destructive)
                    },
                ))
                .child(when(
                    move || conflict_msg().is_some(),
                    move || {
                        text(move || conflict_msg().unwrap_or_default())
                            .text_size(px(12.5))
                            .text_color(move || theme().destructive)
                    },
                ))
        },
    );

    let list_view = dynamic(move || {
        let km = keymap();
        let is_two_col = two_cols();
        let local_needle = local_search.with(|q| q.trim().to_lowercase());
        let effective_needle = if !local_needle.is_empty() {
            Some(local_needle)
        } else {
            global_needle.clone()
        };

        let matching: Vec<&'static crate::commands::Command> = COMMANDS
            .iter()
            .filter(|cmd| {
                let Some(ref needle) = effective_needle else {
                    return true;
                };
                if matches_query(&t!(cmd.label), needle) || matches_query(cmd.name, needle) {
                    return true;
                }
                let has_key_match = km.bindings().iter().any(|b| {
                    b.id == cmd.id
                        && (matches_query(&b.keys, needle)
                            || matches_query(&key_label(&b.keys), needle))
                });
                if has_key_match {
                    return true;
                }
                let custom = live.read(|s| keymap::is_user_customized(s, cmd.name));
                let source_lbl = if custom {
                    t!("settings.shortcuts.source_user")
                } else {
                    t!("settings.shortcuts.source_system")
                };
                matches_query(&source_lbl, needle)
            })
            .collect();

        if matching.is_empty() {
            return view()
                .px(px(16.0))
                .py(px(20.0))
                .border_t_1()
                .border_t_color(move || theme().border)
                .child(
                    text(move || t!("settings.shortcuts.no_matches"))
                        .text_size(px(12.5))
                        .text_color(move || theme().muted_foreground),
                )
                .into_element();
        }

        let render_cell = |cmd: &'static crate::commands::Command, compact: bool| {
            let id = cmd.id;
            let name = cmd.name;
            let is_editing = move || editing_cmd.with(|e| e.is_some_and(|c| c.id == id));
            let is_custom = move || live.read(|s| keymap::is_user_customized(s, name));
            let win_keys: Vec<String> = km
                .bindings()
                .iter()
                .filter(|b| b.id == id && b.scope == Scope::Window)
                .map(|b| key_label(&b.keys))
                .collect();
            let page_keys: Vec<String> = km
                .bindings()
                .iter()
                .filter(|b| b.id == id && b.scope == Scope::Page)
                .map(|b| key_label(&b.keys))
                .collect();
            let unbound = win_keys.is_empty() && page_keys.is_empty();
            let scope_text = if !win_keys.is_empty() && !page_keys.is_empty() {
                t!("settings.shortcuts.scope_both")
            } else if !page_keys.is_empty() {
                t!("settings.shortcuts.scope_page")
            } else {
                t!("settings.shortcuts.scope_window")
            };

            let keys_view = if unbound {
                view().child(
                    text(move || t!("settings.shortcuts.unbound"))
                        .text_size(px(12.5))
                        .text_color(move || theme().muted_foreground),
                )
            } else {
                let mut strip = view().flex_row().items_center().gap_1().flex_shrink_0();
                if !win_keys.is_empty() {
                    let wk = win_keys.clone();
                    strip = strip.child(keycaps(move || wk.clone(), KeycapScope::Window));
                }
                if !page_keys.is_empty() {
                    let pk = page_keys.clone();
                    strip = strip.child(keycaps(move || pk.clone(), KeycapScope::Page));
                }
                strip
            };

            if compact {
                button()
                    .accessibility_label(t!(cmd.label))
                    .on_press(move || start_edit(cmd))
                    .cursor(Cursor::Pointer)
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(36.0))
                    .px(px(12.0))
                    .py(px(6.0))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .style_when(is_editing, |s| s.bg(move || theme().accent))
                    .hover(|s| s.bg(move || theme().accent))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                text(move || t!(cmd.label))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(move || theme().popover_foreground),
                            )
                            .child(when(is_custom, move || {
                                text(move || t!("settings.shortcuts.source_user"))
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(move || theme().muted)
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().primary)
                            })),
                    )
                    .child(keys_view)
                    .into_element()
            } else {
                button()
                    .accessibility_label(t!(cmd.label))
                    .on_press(move || start_edit(cmd))
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .min_h(px(36.0))
                    .px(px(16.0))
                    .py(px(6.0))
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .border_t_1()
                    .border_t_color(move || theme().border)
                    .style_when(is_editing, |s| s.bg(move || theme().accent))
                    .hover(|s| s.bg(move || theme().accent))
                    .child(
                        text(move || t!(cmd.label))
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(move || theme().popover_foreground),
                    )
                    .child(
                        view()
                            .w(px(180.0))
                            .flex_shrink_0()
                            .flex_row()
                            .items_center()
                            .child(keys_view),
                    )
                    .child(
                        text(scope_text)
                            .w(px(84.0))
                            .flex_shrink_0()
                            .text_size(px(12.5))
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(
                        text(move || {
                            if is_custom() {
                                t!("settings.shortcuts.source_user")
                            } else {
                                t!("settings.shortcuts.source_system")
                            }
                        })
                        .w(px(58.0))
                        .flex_shrink_0()
                        .text_size(px(12.5))
                        .style_when(is_custom, |s| {
                            s.font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().primary)
                        })
                        .text_color(move || theme().muted_foreground),
                    )
                    .into_element()
            }
        };

        if is_two_col {
            let mut col = view().w_full();
            for pair in matching.chunks(2) {
                let mut row = view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .border_t_1()
                    .border_t_color(move || theme().border)
                    .child(render_cell(pair[0], true));
                row = row.child(view().w(px(1.0)).self_stretch().bg(move || theme().border));
                if let Some(&right_cmd) = pair.get(1) {
                    row = row.child(render_cell(right_cmd, true));
                } else {
                    row = row.child(view().flex_1().min_w(px(0.0)));
                }
                col = col.child(row);
            }
            col.into_element()
        } else {
            let header = view()
                .w_full()
                .h(px(30.0))
                .px(px(16.0))
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .border_t_1()
                .border_t_color(move || theme().border)
                .bg(move || theme().muted)
                .child(
                    text(move || t!("settings.shortcuts.col_command"))
                        .flex_1()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    text(move || t!("settings.shortcuts.col_keybinding"))
                        .w(px(180.0))
                        .flex_shrink_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    text(move || t!("settings.shortcuts.col_when"))
                        .w(px(84.0))
                        .flex_shrink_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    text(move || t!("settings.shortcuts.col_source"))
                        .w(px(58.0))
                        .flex_shrink_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().muted_foreground),
                );

            let mut col = view().w_full().child(header);
            for cmd in matching {
                col = col.child(render_cell(cmd, false));
            }
            col.into_element()
        }
    });

    let rows = vec![
        toolbar,
        view().w_full().child(recorder_panel),
        view()
            .px(px(16.0))
            .child(each(problems, String::clone, |problem, _| {
                text(move || problem.get())
                    .py_1()
                    .text_size(px(12.0))
                    .text_color(move || theme().destructive)
            })),
        view().w_full().child(list_view),
    ];

    vec![settings_card("settings.section.shortcuts", rows)]
}

// ---------------------------------------------------------------------------
// Section 10: Help / Getting Started
// ---------------------------------------------------------------------------

fn help_cards(
    live: Live,
    hand_over: impl Fn(CommandId) + Copy + 'static,
    query: Option<&str>,
) -> Vec<View> {
    card_from_rows(
        "settings.section.help",
        query,
        vec![
            RowItem::new(
                "settings.show_tips",
                "settings.show_tips_hint",
                on_off(
                    "settings.show_tips",
                    move || live.read(|s| s.flag(SHOW_TIPS).unwrap_or(true)),
                    move |on| live.change(|s| s.set_flag(SHOW_TIPS, (!on).then_some(false))),
                ),
            ),
            RowItem::new(
                "settings.guide",
                "settings.guide_hint",
                picker_button(
                    move || t!("settings.guide_show"),
                    move || hand_over(CommandId::ReplayGuide),
                ),
            ),
        ],
    )
    .into_iter()
    .collect()
}

// ---------------------------------------------------------------------------
// Section 11: About & Software Updates
// ---------------------------------------------------------------------------

/// Builds a sanitized, privacy-safe diagnostics report (no document paths or personal data).
fn about_diagnostics_summary(live: Live) -> String {
    let theme_choice = live.read(ThemeChoice::from_settings);
    let icon_pack = crate::toolbar_icons::active_pack(live).id();
    let offline = if live.read(crate::updater::is_offline_mode) {
        "On (default)"
    } else {
        "Off"
    };
    let auto_check = if live.read(crate::updater::update_notifications_enabled) {
        "On"
    } else {
        "Off"
    };
    let data_dir = settings::folder()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "Unknown".to_owned());
    format!(
        "Ecclesia PDF v{}\nPlatform: {}\nRuntime: NSH {} | nsh-ui {} | MuPDF {}\nInstall: {}\nData folder: {}\nTheme: {}\nIcon pack: {}\nOffline mode: {}\nAuto-check updates: {}\nRepository: {}",
        crate::updater::CURRENT_VERSION,
        crate::updater::current_platform(),
        crate::updater::NSH_VERSION,
        crate::updater::NSH_UI_VERSION,
        crate::updater::MUPDF_VERSION,
        crate::updater::install_location_summary(),
        data_dir,
        theme_choice.family.name(),
        icon_pack,
        offline,
        auto_check,
        crate::updater::REPO_URL,
    )
}

/// Renders one metric cell inside the Build & Diagnostics 4-tile grid.
fn about_diag_tile(label_key: &'static str, value: impl IntoReactive<SharedString>) -> View {
    view()
        .flex_1()
        .min_w(px(220.0))
        .p(px(12.0))
        .gap(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(
            text(move || t!(label_key))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
        .child(
            text(value)
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .tabular_nums()
                .text_color(move || theme().foreground),
        )
}

/// An action chip `(label_key, callback)` rendered inside an About resource card.
type AboutResourceChip = (&'static str, std::rc::Rc<dyn Fn()>);

/// Renders one paired resource card in the Project & Source Repository section.
fn about_resource_card(
    title_key: &'static str,
    desc_key: &'static str,
    primary_url: &'static str,
    chips: Vec<AboutResourceChip>,
) -> View {
    let mut chip_row = view().w_full().flex_row().flex_wrap().gap(px(6.0));
    for (chip_key, on_click) in chips {
        chip_row = chip_row.child(
            ui_button()
                .variant(ButtonVariant::Outline)
                .size(UiSize::Xs)
                .accessibility_label(move || Some(SharedString::from(t!(chip_key))))
                .on_press(move |_: &UiPressEvent| on_click())
                .child(text(move || t!(chip_key))),
        );
    }

    view()
        .flex_1()
        .min_w(px(240.0))
        .p(px(14.0))
        .gap(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(
            view()
                .w(px(28.0))
                .h(px(3.0))
                .rounded_full()
                .bg(move || theme().primary),
        )
        .child(
            button()
                .accessibility_label(move || Some(SharedString::from(t!(title_key))))
                .cursor(Cursor::Pointer)
                .on_press(move || crate::updater::open_url_in_browser(primary_url))
                .w_full()
                .gap(px(3.0))
                .rounded(px(6.0))
                .hover(|s| s.opacity(0.82))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(
                    text(move || t!(title_key))
                        .text_size(px(14.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!(desc_key))
                        .text_size(px(12.5))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(chip_row)
}

fn about_cards(
    live: Live,
    updater: crate::updater::UpdaterState,
    query: Option<&str>,
) -> Vec<View> {
    use crate::updater::UpdatePhase;

    let mut cards = Vec::new();

    // 1. Hero card
    let show_app_card = query.is_none_or(|needle| {
        matches_query(&t!("about.card.application"), needle)
            || matches_query(&t!("about.version_label"), needle)
            || matches_query(&t!("about.version_hint"), needle)
            || matches_query(&t!("about.action.whats_new"), needle)
            || matches_query("ecclesia pdf", needle)
            || matches_query(crate::updater::CURRENT_VERSION, needle)
    });

    if show_app_card {
        let smart_update_btn = dynamic(move || match updater.phase() {
            UpdatePhase::Checking => ui_button()
                .variant(ButtonVariant::Default)
                .size(UiSize::Sm)
                .disabled(true)
                .accessibility_label(move || Some(SharedString::from(t!("about.action.checking"))))
                .child(
                    ui_spinner()
                        .size(Some(UiSize::Xs))
                        .accessibility_label(move || {
                            Some(SharedString::from(t!("about.action.checking")))
                        }),
                )
                .child(text(move || t!("about.action.checking")))
                .into_element(),
            UpdatePhase::Available(info) => {
                let ver = crate::updater::normalize_version(&info.version).to_owned();
                let ver_a11y = ver.clone();
                ui_button()
                    .variant(ButtonVariant::Default)
                    .size(UiSize::Sm)
                    .icon(Some(IconName::Download))
                    .accessibility_label(move || {
                        Some(SharedString::from(t!(
                            "about.action.view_update",
                            version = ver_a11y.clone()
                        )))
                    })
                    .on_press(move |_: &UiPressEvent| updater.open_window())
                    .child(text(move || {
                        t!("about.action.view_update", version = ver.clone())
                    }))
                    .into_element()
            }
            UpdatePhase::Downloading { update, .. } => {
                let ver = crate::updater::normalize_version(&update.version).to_owned();
                let ver_a11y = ver.clone();
                ui_button()
                    .variant(ButtonVariant::Outline)
                    .size(UiSize::Sm)
                    .accessibility_label(move || {
                        Some(SharedString::from(t!(
                            "about.action.downloading_update",
                            version = ver_a11y.clone()
                        )))
                    })
                    .on_press(move |_: &UiPressEvent| updater.open_window())
                    .child(
                        ui_spinner()
                            .size(Some(UiSize::Xs))
                            .accessibility_label(move || {
                                Some(SharedString::from(t!("updater.progress_a11y")))
                            }),
                    )
                    .child(text(move || {
                        t!("about.action.downloading_update", version = ver.clone())
                    }))
                    .into_element()
            }
            UpdatePhase::Staging { version } => {
                let ver = crate::updater::normalize_version(&version).to_owned();
                let ver_a11y = ver.clone();
                ui_button()
                    .variant(ButtonVariant::Outline)
                    .size(UiSize::Sm)
                    .accessibility_label(move || {
                        Some(SharedString::from(t!(
                            "about.action.staging_update",
                            version = ver_a11y.clone()
                        )))
                    })
                    .on_press(move |_: &UiPressEvent| updater.open_window())
                    .child(
                        ui_spinner()
                            .size(Some(UiSize::Xs))
                            .accessibility_label(move || {
                                Some(SharedString::from(t!("updater.progress_a11y")))
                            }),
                    )
                    .child(text(move || {
                        t!("about.action.staging_update", version = ver.clone())
                    }))
                    .into_element()
            }
            UpdatePhase::ReadyToRestart { version, .. }
            | UpdatePhase::ScheduledOnQuit { version } => {
                let ver = crate::updater::normalize_version(&version).to_owned();
                let ver_a11y = ver.clone();
                ui_button()
                    .variant(ButtonVariant::Default)
                    .size(UiSize::Sm)
                    .icon(Some(IconName::Check))
                    .accessibility_label(move || {
                        Some(SharedString::from(t!(
                            "about.action.restart_update",
                            version = ver_a11y.clone()
                        )))
                    })
                    .on_press(move |_: &UiPressEvent| updater.open_window())
                    .child(text(move || {
                        t!("about.action.restart_update", version = ver.clone())
                    }))
                    .into_element()
            }
            UpdatePhase::Idle
            | UpdatePhase::UpToDate
            | UpdatePhase::NoReleaseYet
            | UpdatePhase::Failed(_) => ui_button()
                .variant(ButtonVariant::Default)
                .size(UiSize::Sm)
                .icon(Some(IconName::Download))
                .accessibility_label(move || {
                    Some(SharedString::from(t!("updater.action.check_now")))
                })
                .on_press(move |_: &UiPressEvent| updater.check_only())
                .child(text(move || t!("updater.action.check_now")))
                .into_element(),
        });

        let hero = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(16.0))
            .px(px(18.0))
            .py(px(18.0))
            .child(
                image(move || crate::app_icon::current_data_uri(live))
                    .w(px(52.0))
                    .h(px(52.0))
                    .flex_shrink(0.0)
                    .rounded(px(12.0))
                    .object_fit(ResizeMode::Contain)
                    .accessibility_elements_hidden(true),
            )
            .child(
                view()
                    .flex_1()
                    .min_w(px(210.0))
                    .gap(px(4.0))
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                text(move || t!("app.name"))
                                    .text_size(px(19.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                ui_badge().variant(BadgeVariant::Secondary).child(
                                    text(format!("v{}", crate::updater::CURRENT_VERSION))
                                        .tabular_nums(),
                                ),
                            ),
                    )
                    .child(
                        text(move || t!("about.tagline"))
                            .text_size(px(13.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        ui_button()
                            .variant(ButtonVariant::Outline)
                            .size(UiSize::Sm)
                            .accessibility_label(move || {
                                Some(SharedString::from(t!("about.action.whats_new")))
                            })
                            .on_press(move |_: &UiPressEvent| {
                                crate::release_notes::open_whats_new_window(None);
                            })
                            .child(text(move || t!("about.action.whats_new"))),
                    )
                    .child(smart_update_btn),
            );

        cards.push(settings_card("about.card.application", vec![hero]));
    }

    // 2. Update Preferences & Status card (preserves auto-check, offline mode, skipped reset, inline status)
    let show_updates_card = query.is_none_or(|needle| {
        matches_query(&t!("about.card.updates"), needle)
            || matches_query(&t!("about.card.privacy"), needle)
            || matches_query(&t!("settings.update_notifications"), needle)
            || matches_query(&t!("settings.update_notifications_hint"), needle)
            || matches_query(&t!("settings.offline_mode"), needle)
            || matches_query(&t!("settings.offline_mode_hint"), needle)
            || matches_query(&t!("about.updates_title"), needle)
            || matches_query(&t!("about.updates_hint"), needle)
    });

    if show_updates_card {
        let notifications_row = card_row(
            RowDivider::First,
            "settings.update_notifications",
            "settings.update_notifications_hint",
            on_off(
                "settings.update_notifications",
                move || live.read(crate::updater::update_notifications_enabled),
                move |on| {
                    live.change(|s| {
                        // Persist explicit `Some(false)` so disabling in Settings is never
                        // overwritten by the installer preference on subsequent launches.
                        s.set_flag(crate::updater::UPDATE_NOTIFICATIONS, Some(on));
                    });
                },
            ),
        );

        let offline_row = card_row(
            RowDivider::Divided,
            "settings.offline_mode",
            "settings.offline_mode_hint",
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(crate::updater::network_status_pill(updater))
                .child(on_off(
                    "settings.offline_mode",
                    move || live.read(crate::updater::is_offline_mode),
                    move |on| {
                        live.change(|s| {
                            s.set_flag(crate::updater::OFFLINE_MODE, (!on).then_some(false));
                        });
                    },
                )),
        );

        let skipped_row = view().child(when(
            move || live.read(crate::updater::skipped_update_version).is_some(),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .px(px(16.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_t_color(move || theme().border)
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(180.0))
                            .gap(px(2.0))
                            .child(
                                text(move || t!("about.skipped_version_label"))
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                text(move || {
                                    let skipped = live
                                        .read(crate::updater::skipped_update_version)
                                        .unwrap_or_default();
                                    let ver = crate::updater::normalize_version(&skipped);
                                    t!("about.skipped_version_hint", version = ver)
                                })
                                .text_size(px(13.0))
                                .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(
                        ui_button()
                            .variant(ButtonVariant::Outline)
                            .size(UiSize::Sm)
                            .accessibility_label(move || {
                                Some(SharedString::from(t!("about.action.reset_skipped")))
                            })
                            .on_press(move |_: &UiPressEvent| {
                                live.change(|s| {
                                    s.set_text(crate::updater::SKIPPED_UPDATE_VERSION, None);
                                });
                            })
                            .child(text(move || t!("about.action.reset_skipped"))),
                    )
            },
        ));

        let status_row = view()
            .border_t_1()
            .border_t_color(move || theme().border)
            .px(px(16.0))
            .py(px(14.0))
            .gap(px(10.0))
            .child(
                view()
                    .gap(px(2.0))
                    .child(
                        text(move || t!("about.updates_title"))
                            .text_size(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        text(move || t!("about.updates_hint"))
                            .text_size(px(13.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            )
            .child(dynamic(move || {
                let phase = updater.phase();
                untracked(move || crate::updater::updater_status_view(updater, phase, None::<fn()>))
                    .into_element()
            }));

        cards.push(settings_card(
            "about.card.updates",
            vec![notifications_row, offline_row, skipped_row, status_row],
        ));
    }

    // 3. Build & Diagnostics card
    let show_diagnostics_card = query.is_none_or(|needle| {
        matches_query(&t!("about.card.diagnostics"), needle)
            || matches_query(&t!("about.diag.subtitle"), needle)
            || matches_query(&t!("about.diag.install_scope"), needle)
            || matches_query(&t!("about.diag.data_folder"), needle)
            || matches_query(&t!("about.action.copy_diagnostics"), needle)
    });

    if show_diagnostics_card {
        let copied = signal(false);
        let copy_gen = signal(0_u64);
        let data_folder_path = settings::folder();
        let data_folder_label = data_folder_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| t!("about.install_unknown"));

        let diag_header = view()
            .w_full()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                text(move || t!("about.diag.subtitle"))
                    .flex_1()
                    .min_w(px(220.0))
                    .text_size(px(12.5))
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        ui_button()
                            .variant(ButtonVariant::Outline)
                            .size(UiSize::Sm)
                            .icon(move || {
                                Some(if copied.get() {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                            })
                            .accessibility_label(move || {
                                Some(SharedString::from(t!("about.action.copy_diagnostics")))
                            })
                            .on_press(move |_: &UiPressEvent| {
                                let summary = about_diagnostics_summary(live);
                                let next_gen = copy_gen.get_untracked().wrapping_add(1);
                                copy_gen.set(next_gen);
                                copied.set(true);
                                spawn(async move {
                                    let _ = set_clipboard_text(summary).await;
                                });
                                drop(set_timeout(
                                    std::time::Duration::from_millis(2400),
                                    move || {
                                        if untracked(|| copy_gen.try_get()) == Some(next_gen) {
                                            let _ = copied.try_set(false);
                                        }
                                    },
                                ));
                            })
                            .child(text(move || {
                                if copied.get() {
                                    t!("about.action.copied")
                                } else {
                                    t!("about.action.copy_diagnostics")
                                }
                            })),
                    )
                    .child(
                        ui_button()
                            .variant(ButtonVariant::Outline)
                            .size(UiSize::Sm)
                            .icon(Some(IconName::Folder))
                            .disabled(data_folder_path.is_none())
                            .accessibility_label(move || {
                                Some(SharedString::from(t!("about.action.open_data_folder")))
                            })
                            .on_press(move |_: &UiPressEvent| {
                                if let Some(dir) = data_folder_path.clone() {
                                    spawn(async move {
                                        let _ = std::fs::create_dir_all(&dir);
                                        if open_path(dir.clone()).await.is_err() {
                                            let _ = reveal_path(dir).await;
                                        }
                                    });
                                }
                            })
                            .child(text(move || t!("about.action.open_data_folder"))),
                    ),
            );

        let tiles_top = view()
            .w_full()
            .flex_row()
            .flex_wrap()
            .gap(px(10.0))
            .child(about_diag_tile(
                "about.diag.app_version",
                format!("v{}", crate::updater::CURRENT_VERSION),
            ))
            .child(about_diag_tile(
                "about.diag.platform_nsh",
                format!(
                    "{} \u{00B7} NSH {}",
                    crate::updater::current_platform(),
                    crate::updater::NSH_VERSION
                ),
            ));

        let tiles_bottom = view()
            .w_full()
            .flex_row()
            .flex_wrap()
            .gap(px(10.0))
            .child(about_diag_tile(
                "about.diag.install_scope",
                crate::updater::install_scope_summary(),
            ))
            .child(about_diag_tile("about.diag.data_folder", data_folder_label));

        let diag_body = view()
            .w_full()
            .p(px(16.0))
            .gap(px(12.0))
            .child(diag_header)
            .child(tiles_top)
            .child(tiles_bottom);

        cards.push(settings_card("about.card.diagnostics", vec![diag_body]));
    }

    // 4. Project & Source Repository paired link cards + Built With badges
    let show_resources_card = query.is_none_or(|needle| {
        matches_query(&t!("about.card.resources"), needle)
            || matches_query(&t!("about.resource.repo_title"), needle)
            || matches_query(&t!("about.resource.releases_title"), needle)
            || matches_query(&t!("about.built_with"), needle)
            || matches_query("github", needle)
            || matches_query("agpl", needle)
    });

    if show_resources_card {
        let paired_links = view()
            .w_full()
            .flex_row()
            .flex_wrap()
            .gap(px(12.0))
            .child(about_resource_card(
                "about.resource.repo_title",
                "about.resource.repo_desc",
                crate::updater::REPO_URL,
                vec![
                    (
                        "about.resource.issues",
                        std::rc::Rc::new(|| {
                            crate::updater::open_url_in_browser(crate::updater::ISSUES_URL);
                        }),
                    ),
                    (
                        "about.resource.discussions",
                        std::rc::Rc::new(|| {
                            crate::updater::open_url_in_browser(crate::updater::DISCUSSIONS_URL);
                        }),
                    ),
                ],
            ))
            .child(about_resource_card(
                "about.resource.releases_title",
                "about.resource.releases_desc",
                crate::updater::RELEASES_URL,
                vec![
                    (
                        "about.link.releases",
                        std::rc::Rc::new(|| {
                            crate::updater::open_url_in_browser(crate::updater::RELEASES_URL);
                        }),
                    ),
                    (
                        "about.action.whats_new",
                        std::rc::Rc::new(|| {
                            crate::release_notes::open_whats_new_window(None);
                        }),
                    ),
                ],
            ));

        let built_with_items = [
            "Rust".to_owned(),
            format!("NSH {}", crate::updater::NSH_VERSION),
            format!("nsh-ui {}", crate::updater::NSH_UI_VERSION),
            format!("MuPDF {}", crate::updater::MUPDF_VERSION),
            "Kubai Icons".to_owned(),
            "AGPL-3.0-only".to_owned(),
        ];
        let mut badges_row = view().w_full().flex_row().flex_wrap().gap(px(8.0));
        for item in built_with_items {
            badges_row = badges_row.child(
                ui_badge()
                    .variant(BadgeVariant::Outline)
                    .child(text(item).text_size(px(12.0))),
            );
        }

        let resources_body = view()
            .w_full()
            .p(px(16.0))
            .gap(px(14.0))
            .child(paired_links)
            .child(ui_separator())
            .child(
                view()
                    .w_full()
                    .gap(px(8.0))
                    .child(
                        text(move || t!("about.built_with"))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().foreground),
                    )
                    .child(badges_row),
            );

        cards.push(settings_card("about.card.resources", vec![resources_body]));
    }

    cards
}

// ---------------------------------------------------------------------------
// Reusable Controls & Public Exports
// ---------------------------------------------------------------------------

/// The keys of one scope as keycaps; page keys are drawn quieter (the section's hint says why).
fn keycaps(keys: impl Fn() -> Vec<String> + 'static, scope: KeycapScope) -> impl IntoElement {
    let caps = each(keys, String::clone, move |label, _| {
        text(move || label.get())
            .px_2()
            .h(px(22.0))
            .rounded(px(5.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || match scope {
                KeycapScope::Page => theme().popover,
                KeycapScope::Window => theme().muted,
            })
            .text_size(px(12.0))
            .tabular_nums()
            .text_color(move || match scope {
                KeycapScope::Page => theme().muted_foreground,
                KeycapScope::Window => theme().popover_foreground,
            })
    });
    view().flex_row().gap_1().child(caps)
}

/// A button showing a choice made in a picker; pressing it opens the picker.
fn picker_button(
    shown: impl Fn() -> String + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    let shown = std::rc::Rc::new(shown);
    let label = shown.clone();
    button()
        .accessibility_label(move || Some(SharedString::from(label())))
        .on_press(press)
        .h(px(32.0))
        .px_3()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_color(move || theme().ring))
        .child(
            text(move || shown())
                .text_size(px(13.0))
                .text_color(move || theme().popover_foreground),
        )
}

/// The language segments: the system's, then each language the app has, named in its own language (U.7).
fn language_choice(live: Live) -> View {
    use crate::l10n::{LANGUAGE_KEY, LANGUAGES};
    let chosen = move || live.read(|s| s.text(LANGUAGE_KEY).map(str::to_owned));
    let system = segment(
        "settings.language.system",
        move || chosen().is_none(),
        move || live.change(|s| s.set_text(LANGUAGE_KEY, None)),
    );
    LANGUAGES
        .iter()
        .fold(segmented().child(system), |group, &(tag, name)| {
            group.child(named_segment(
                name,
                move || chosen().as_deref() == Some(tag),
                move || live.change(|s| s.set_text(LANGUAGE_KEY, Some(tag))),
            ))
        })
}

/// A yes-or-no setting's switch.
pub(crate) fn on_off(
    label: &'static str,
    on: impl Fn() -> bool + Copy + 'static,
    set: impl Fn(bool) + 'static,
) -> impl IntoElement {
    switch()
        .checked(on)
        .accessibility_label(t!(label))
        .on_change(move |checked: &bool| set(*checked))
        .track_class(SWITCH_TRACK)
        .thumb_class(SWITCH_THUMB)
}

/// The frame of a row of segments, one of which is chosen; they wrap when they don't fit.
pub(crate) fn segmented() -> View {
    view()
        .flex_row()
        .flex_wrap()
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(8.0))
        .bg(move || theme().muted)
}

/// One segment: `chosen` says whether it is the one; pressing it chooses it.
pub(crate) fn segment(
    label: &'static str,
    chosen: impl Fn() -> bool + Copy + 'static,
    choose: impl Fn() + 'static,
) -> impl IntoElement {
    segment_of(move || t!(label), chosen, choose)
}

/// A segment whose label is already in the reader's words (a language's own name, U.7).
fn named_segment(
    name: &'static str,
    chosen: impl Fn() -> bool + Copy + 'static,
    choose: impl Fn() + 'static,
) -> impl IntoElement {
    segment_of(move || name.to_owned(), chosen, choose)
}

/// One segment with a dynamic label closure; pressing it selects it.
pub(crate) fn segment_of(
    label: impl Fn() -> String + Copy + 'static,
    chosen: impl Fn() -> bool + Copy + 'static,
    choose: impl Fn() + 'static,
) -> impl IntoElement {
    toggle()
        .pressed(chosen)
        .accessibility_label(label())
        .on_change(move |_: &bool| choose())
        .h(px(28.0))
        .px_3()
        .rounded(px(CONTROL_RADIUS))
        .items_center()
        .justify_center()
        .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(text(label).text_size(px(13.0)).text_color(move || {
            if chosen() {
                theme().popover_foreground
            } else {
                theme().muted_foreground
            }
        }))
}

/// Segment control for a dynamic `String` label that cannot be `Copy`-captured.
pub(crate) fn segment_owned(
    label: String,
    chosen: impl Fn() -> bool + Copy + 'static,
    choose: impl Fn() + 'static,
) -> impl IntoElement {
    toggle()
        .pressed(chosen)
        .accessibility_label(label.clone())
        .on_change(move |_: &bool| choose())
        .h(px(28.0))
        .px_3()
        .rounded(px(CONTROL_RADIUS))
        .items_center()
        .justify_center()
        .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(text(label).text_size(px(13.0)).text_color(move || {
            if chosen() {
                theme().popover_foreground
            } else {
                theme().muted_foreground
            }
        }))
}

/// Which Custom reading theme slot currently has its inline color picker open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CustomColorSlot {
    Paper,
    Ink,
}

/// Curated quick presets for Paper (day/background) and Ink (night/text) custom reading themes.
const CUSTOM_PAPER_PRESETS: [Rgb; 8] = [
    [0xff, 0xff, 0xff],
    [0xf8, 0xf5, 0xee],
    [0xf4, 0xec, 0xd8],
    [0xea, 0xdf, 0xc8],
    [0xee, 0xf2, 0xf5],
    [0x1e, 0x1e, 0x1e],
    [0x14, 0x18, 0x20],
    [0x1b, 0x17, 0x14],
];

const CUSTOM_INK_PRESETS: [Rgb; 8] = [
    [0x1a, 0x1a, 0x1a],
    [0x00, 0x00, 0x00],
    [0x3b, 0x2f, 0x24],
    [0x1f, 0x29, 0x37],
    [0xe5, 0xe7, 0xeb],
    [0xf3, 0xe9, 0xd2],
    [0xd8, 0xde, 0xe9],
    [0xff, 0xff, 0xff],
];

fn rgb_to_hsla([r, g, b]: Rgb) -> Hsla {
    Hsla::from(nsh_core::color::rgb(
        u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b),
    ))
}

fn hsla_to_rgb(color: Hsla) -> Rgb {
    let rgba = Rgba::from(color);
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [ch(rgba.r), ch(rgba.g), ch(rgba.b)]
}

/// Custom reading theme control: Paper (day/background) & Ink (night/text) hex inputs paired with
/// clickable color picker icons (matching the selection popup's chosen picker icon) and an inline
/// interactive color picker panel that inserts the chosen `#rrggbb` code directly into the box.
fn custom_reading_theme_control(
    live: Live,
    reading: Reading,
    contrast: impl Fn() -> String + Copy + 'static,
) -> impl IntoElement {
    let active_picker = signal(None::<CustomColorSlot>);
    let typed_paper = signal(None::<String>);
    let typed_ink = signal(None::<String>);

    let toggle_slot = move |slot: CustomColorSlot| {
        active_picker.update(|cur| {
            *cur = if *cur == Some(slot) { None } else { Some(slot) };
        });
    };

    view()
        .items_end()
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap_3()
                .child(color_field(
                    live,
                    reading,
                    READING_PAPER,
                    "settings.reading_paper",
                    |p| p.paper,
                    typed_paper,
                    move || active_picker.get() == Some(CustomColorSlot::Paper),
                    move || toggle_slot(CustomColorSlot::Paper),
                ))
                .child(color_field(
                    live,
                    reading,
                    READING_INK,
                    "settings.reading_ink",
                    |p| p.ink,
                    typed_ink,
                    move || active_picker.get() == Some(CustomColorSlot::Ink),
                    move || toggle_slot(CustomColorSlot::Ink),
                )),
        )
        // Said in words as well as colour.
        .child(text(contrast).text_size(px(12.0)).text_color(move || {
            if reading.custom_palette().passes_aa() {
                theme().muted_foreground
            } else {
                theme().destructive
            }
        }))
        .child(when(
            move || active_picker.get().is_some(),
            move || {
                let is_paper = move || active_picker.get() == Some(CustomColorSlot::Paper);
                let current_rgb = move || {
                    let palette = reading.custom_palette();
                    if is_paper() {
                        palette.paper
                    } else {
                        palette.ink
                    }
                };
                let apply_rgb = move |color: Rgb| {
                    let slot = active_picker
                        .get_untracked()
                        .unwrap_or(CustomColorSlot::Paper);
                    match slot {
                        CustomColorSlot::Paper => {
                            typed_paper.set(None);
                            reading.set_custom_color(READING_PAPER, Some(color));
                        }
                        CustomColorSlot::Ink => {
                            typed_ink.set(None);
                            reading.set_custom_color(READING_INK, Some(color));
                        }
                    }
                };
                let presets = dynamic(move || {
                    let list = if is_paper() {
                        CUSTOM_PAPER_PRESETS
                    } else {
                        CUSTOM_INK_PRESETS
                    };
                    list.into_iter()
                        .fold(view().flex_row().flex_wrap().gap_2(), |row, preset| {
                            let hex_code = hex(preset);
                            row.child(
                                color_swatch()
                                    .color(move || Some(rgb_to_hsla(preset)))
                                    .accessibility_label(hex_code)
                                    .size(px(22.0))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(move || theme().border)
                                    .selected_style(|s| {
                                        s.border_2().border_color(move || theme().foreground)
                                    }),
                            )
                        })
                });
                view()
                    .w(px(300.0))
                    .p(px(12.0))
                    .gap_2p5()
                    .rounded(px(10.0))
                    .bg(move || theme().popover)
                    .border_1()
                    .border_color(move || theme().border)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(move || {
                                    if is_paper() {
                                        t!("settings.reading_picker_paper")
                                    } else {
                                        t!("settings.reading_picker_ink")
                                    }
                                })
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().popover_foreground),
                            )
                            .child(
                                button()
                                    .accessibility_label(t!("settings.reading_picker_done"))
                                    .on_press(move || active_picker.set(None))
                                    .h(px(24.0))
                                    .px_2()
                                    .rounded(px(6.0))
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(move || theme().accent))
                                    .child(
                                        text(move || t!("settings.reading_picker_done"))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(move || theme().muted_foreground),
                                    ),
                            ),
                    )
                    .child(nsh_full_picker(
                        FullPickerConfig {
                            area_height: 132.0,
                            show_alpha: false,
                        },
                        move || rgb_to_hsla(current_rgb()),
                        move |value| apply_rgb(hsla_to_rgb(value)),
                        move || {
                            view()
                                .gap_1p5()
                                .child(
                                    text(move || t!("settings.reading_picker_presets"))
                                        .text_size(px(12.5))
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(presets)
                                .into_element()
                        },
                    ))
            },
        ))
}

/// A custom reading-theme colour (`key`): a clickable swatch, `#rrggbb` / `rgb(...)` input, and
/// color picker icon button matching the text-selection popup.
#[allow(clippy::too_many_arguments)]
fn color_field(
    live: Live,
    reading: Reading,
    key: &'static str,
    label: &'static str,
    of: fn(Palette) -> Rgb,
    typed: Signal<Option<String>>,
    picker_open: impl Fn() -> bool + Copy + 'static,
    on_toggle_picker: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let kept = move || of(reading.custom_palette());
    let keep = move || {
        let Some(text) = typed.get_untracked() else {
            return;
        };
        typed.set(None);
        if let Some(color) = parse_hex(&text) {
            reading.set_custom_color(key, Some(color));
        }
    };
    view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(
            button()
                .accessibility_label(t!("settings.reading_pick_color", name = t!(label)))
                .on_press(on_toggle_picker)
                .w(px(24.0))
                .h(px(24.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(move || {
                    if picker_open() {
                        theme().ring
                    } else {
                        theme().border
                    }
                })
                .bg(move || Hsla::parse_hex(&hex(kept())).expect("hex() writes #rrggbb"))
                .hover(|s| s.opacity(0.9)),
        )
        .child(
            input()
                .value(move || typed.get().unwrap_or_else(|| hex(kept())))
                .on_change(move |text: &str| typed.set(Some(text.to_owned())))
                .on_submit(move |_: &str| keep())
                .on_blur(keep)
                .label(t!(label))
                .w(px(88.0))
                .h(px(32.0))
                .px_2()
                .rounded(px(CONTROL_RADIUS))
                .border_1()
                .border_color(move || theme().input)
                .focus(|s| s.border_color(move || theme().ring))
                .text_size(px(13.0))
                .tabular_nums()
                .text_color(move || theme().popover_foreground),
        )
        .child(
            button()
                .accessibility_label(t!("settings.reading_pick_color", name = t!(label)))
                .on_press(on_toggle_picker)
                .w(px(32.0))
                .h(px(32.0))
                .rounded(px(CONTROL_RADIUS))
                .border_1()
                .border_color(move || {
                    if picker_open() {
                        theme().ring
                    } else {
                        theme().input
                    }
                })
                .bg(move || {
                    if picker_open() {
                        theme().accent
                    } else {
                        theme().background
                    }
                })
                .items_center()
                .justify_center()
                .hover(|s| s.bg(move || theme().accent))
                .child(dynamic(move || {
                    picker_icon_glyph(live.read(selected_picker_icon), 18.0)
                })),
        )
}

/// Selectable comment icon pack cards with live 5-icon full-color previews.
fn comment_icon_pack_picker(live: Live) -> impl IntoElement {
    use crate::annotate::callout::{
        COMMENT_ICON_PACK, CommentIconPack, CommentKind, comment_icon_pack,
    };

    const PREVIEW_KINDS: [CommentKind; 5] = [
        CommentKind::Warning,
        CommentKind::Tip,
        CommentKind::Note,
        CommentKind::Question,
        CommentKind::Verified,
    ];

    CommentIconPack::ALL
        .iter()
        .copied()
        .fold(view().w(px(330.0)).gap(px(6.0)), |col, pack| {
            let selected = move || comment_icon_pack(live) == pack;
            let preview_strip = PREVIEW_KINDS.into_iter().fold(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink(0.0),
                |strip, kind| strip.child(kind.icon_view_for(pack, 18.0)),
            );
            col.child(
                button()
                    .accessibility_label(move || Some(SharedString::from(t!(pack.label_key()))))
                    .on_press(move || {
                        live.change(|s| {
                            s.set_text(
                                COMMENT_ICON_PACK,
                                (pack != CommentIconPack::ClassicGloss).then_some(pack.id()),
                            );
                        });
                    })
                    .w_full()
                    .h(px(36.0))
                    .px_2p5()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .rounded(px(CONTROL_RADIUS))
                    .border_1()
                    .border_color(move || {
                        if selected() {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if selected() {
                            theme().accent
                        } else {
                            theme().background
                        }
                    })
                    .hover(|s| s.bg(move || theme().accent))
                    .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(preview_strip)
                            .child(
                                text(move || t!(pack.label_key()))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || {
                                        if selected() {
                                            theme().foreground
                                        } else {
                                            theme().muted_foreground
                                        }
                                    }),
                            ),
                    )
                    .child(
                        view()
                            .w(px(14.0))
                            .h(px(14.0))
                            .flex_shrink(0.0)
                            .items_center()
                            .justify_center()
                            .child(when(selected, move || {
                                check_mark(13.0, move || theme().primary)
                            })),
                    ),
            )
        })
}

/// Selectable Main App Icon dropdown picker (all 12 app icon styles): persists `app_icon_style`
/// and live-swaps taskbar/window/UI icons without restarting the app.
fn app_icon_picker(live: Live) -> impl IntoElement {
    use ecclesia_platform::app_icon::AppIconStyle;

    let open = signal(false);

    let trigger = button()
        .accessibility_label(move || Some(SharedString::from(t!("settings.app_icon"))))
        .cursor(Cursor::Pointer)
        .w(px(330.0))
        .h(px(38.0))
        .px_2p5()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .flex_1()
                .min_w(px(0.0))
                .child(
                    image(move || crate::app_icon::current_data_uri(live))
                        .w(px(26.0))
                        .h(px(26.0))
                        .flex_shrink(0.0)
                        .rounded(px(5.0))
                        .object_fit(ResizeMode::Contain)
                        .accessibility_elements_hidden(true),
                )
                .child(
                    text(move || t!(crate::app_icon::label_key(crate::app_icon::current(live))))
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().popover_foreground),
                ),
        )
        .child(view().flex_shrink(0.0).child(dropdown_arrow()));

    popover()
        .open(move || Some(open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child({
            let list = AppIconStyle::ALL
                .into_iter()
                .fold(view().gap(px(2.0)), |col, style| {
                    let label_key = crate::app_icon::label_key(style);
                    let selected = move || crate::app_icon::current(live) == style;
                    col.child(
                        button()
                            .accessibility_label(move || Some(SharedString::from(t!(label_key))))
                            .on_press(move || {
                                crate::app_icon::set(live, style);
                                open.set(false);
                            })
                            .cursor(Cursor::Pointer)
                            .w_full()
                            .h(px(36.0))
                            .px_2p5()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .rounded(px(6.0))
                            .bg(move || {
                                if selected() {
                                    theme().accent
                                } else {
                                    Hsla::transparent_black().into()
                                }
                            })
                            .hover(|s| s.bg(move || theme().accent))
                            .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(10.0))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        image(crate::app_icon::data_uri(style))
                                            .w(px(26.0))
                                            .h(px(26.0))
                                            .flex_shrink(0.0)
                                            .rounded(px(5.0))
                                            .object_fit(ResizeMode::Contain)
                                            .accessibility_elements_hidden(true),
                                    )
                                    .child(
                                        text(move || t!(label_key))
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(move || {
                                                if selected() {
                                                    theme().foreground
                                                } else {
                                                    theme().popover_foreground
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                view()
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex_shrink(0.0)
                                    .items_center()
                                    .justify_center()
                                    .child(when(selected, move || {
                                        check_mark(13.0, move || theme().primary)
                                    })),
                            ),
                    )
                });

            view()
                .w(px(330.0))
                .p(px(4.0))
                .rounded(px(CONTROL_RADIUS))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(crate::scroll_bar::popup_scroll(list).max_h(px(280.0)))
        })
}

/// Selectable Windows Explorer per-filetype icon packs (`T3: Flush Badge` default, `T1: Glossy Pill`,
/// `T4: Clean Ink`, `G1: Disc Chip`, and `G2: Desktop Tile`) with live 3-icon full-color previews
/// (PDF, Blue Markdown, DjVu). Switching updates `settings.toml` and refreshes Windows Explorer's
/// `DefaultIcon` registry entries immediately.
fn file_type_icon_pack_picker(live: Live) -> impl IntoElement {
    use std::sync::OnceLock;

    use base64::Engine as _;
    use ecclesia_platform::associations::FileTypeIconStyle;

    type PreviewSlot = (usize, &'static [u8]);

    const T3_PDF: &[u8] = include_bytes!("../assets/icons/filetypes/t3-pdf.png");
    const T3_MD: &[u8] = include_bytes!("../assets/icons/filetypes/t3-md.png");
    const T3_DJVU: &[u8] = include_bytes!("../assets/icons/filetypes/t3-djvu.png");
    const T1_PDF: &[u8] = include_bytes!("../assets/icons/filetypes/t1-pdf.png");
    const T1_MD: &[u8] = include_bytes!("../assets/icons/filetypes/t1-md.png");
    const T1_DJVU: &[u8] = include_bytes!("../assets/icons/filetypes/t1-djvu.png");
    const T4_PDF: &[u8] = include_bytes!("../assets/icons/filetypes/t4-pdf.png");
    const T4_MD: &[u8] = include_bytes!("../assets/icons/filetypes/t4-md.png");
    const T4_DJVU: &[u8] = include_bytes!("../assets/icons/filetypes/t4-djvu.png");
    const G1_PDF: &[u8] = include_bytes!("../assets/icons/filetypes/g1-pdf.png");
    const G1_MD: &[u8] = include_bytes!("../assets/icons/filetypes/g1-md.png");
    const G1_DJVU: &[u8] = include_bytes!("../assets/icons/filetypes/g1-djvu.png");
    const G2_PDF: &[u8] = include_bytes!("../assets/icons/filetypes/g2-pdf.png");
    const G2_MD: &[u8] = include_bytes!("../assets/icons/filetypes/g2-md.png");
    const G2_DJVU: &[u8] = include_bytes!("../assets/icons/filetypes/g2-djvu.png");

    const STYLES: [FileTypeIconStyle; 5] = [
        FileTypeIconStyle::FlushT3,
        FileTypeIconStyle::PillT1,
        FileTypeIconStyle::InkT4,
        FileTypeIconStyle::DiscG1,
        FileTypeIconStyle::TileG2,
    ];

    fn png_data_uri(slot: usize, bytes: &'static [u8]) -> String {
        static CACHE: [OnceLock<String>; 15] = [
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
        CACHE[slot]
            .get_or_init(|| {
                format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                )
            })
            .clone()
    }

    const fn label_for(style: FileTypeIconStyle) -> &'static str {
        match style {
            FileTypeIconStyle::FlushT3 => "settings.file_type_icons.t3",
            FileTypeIconStyle::PillT1 => "settings.file_type_icons.t1",
            FileTypeIconStyle::InkT4 => "settings.file_type_icons.t4",
            FileTypeIconStyle::DiscG1 => "settings.file_type_icons.g1",
            FileTypeIconStyle::TileG2 => "settings.file_type_icons.g2",
        }
    }

    const fn previews_for(style: FileTypeIconStyle) -> [PreviewSlot; 3] {
        match style {
            FileTypeIconStyle::FlushT3 => [(0, T3_PDF), (1, T3_MD), (2, T3_DJVU)],
            FileTypeIconStyle::PillT1 => [(3, T1_PDF), (4, T1_MD), (5, T1_DJVU)],
            FileTypeIconStyle::InkT4 => [(6, T4_PDF), (7, T4_MD), (8, T4_DJVU)],
            FileTypeIconStyle::DiscG1 => [(9, G1_PDF), (10, G1_MD), (11, G1_DJVU)],
            FileTypeIconStyle::TileG2 => [(12, G2_PDF), (13, G2_MD), (14, G2_DJVU)],
        }
    }

    let open = signal(false);

    let active_previews = (0..3).fold(
        view()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .flex_shrink(0.0),
        |strip, idx| {
            strip.child(
                image(move || {
                    let (slot, bytes) = previews_for(crate::open::file_type_icon_style(live))[idx];
                    png_data_uri(slot, bytes)
                })
                .w(px(22.0))
                .h(px(22.0))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
                .accessibility_elements_hidden(true),
            )
        },
    );

    let trigger = button()
        .accessibility_label(move || Some(SharedString::from(t!("settings.file_type_icons"))))
        .cursor(Cursor::Pointer)
        .w(px(330.0))
        .h(px(38.0))
        .px_2p5()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .flex_1()
                .min_w(px(0.0))
                .child(active_previews)
                .child(
                    text(move || t!(label_for(crate::open::file_type_icon_style(live))))
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().popover_foreground),
                ),
        )
        .child(view().flex_shrink(0.0).child(dropdown_arrow()));

    popover()
        .open(move || Some(open.get()))
        .on_open_change(move |ev: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(next, _) = *ev {
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child({
            let list = STYLES.into_iter().fold(view().gap(px(2.0)), |col, style| {
                let label_key = label_for(style);
                let selected = move || crate::open::file_type_icon_style(live) == style;
                let preview_strip = previews_for(style).into_iter().fold(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink(0.0),
                    |strip, (slot, bytes)| {
                        strip.child(
                            image(png_data_uri(slot, bytes))
                                .w(px(22.0))
                                .h(px(22.0))
                                .flex_shrink(0.0)
                                .object_fit(ResizeMode::Contain)
                                .accessibility_elements_hidden(true),
                        )
                    },
                );
                col.child(
                    button()
                        .accessibility_label(move || Some(SharedString::from(t!(label_key))))
                        .on_press(move || {
                            crate::open::set_file_type_icon_style(live, style);
                            open.set(false);
                        })
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .h(px(36.0))
                        .px_2p5()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            if selected() {
                                theme().accent
                            } else {
                                Hsla::transparent_black().into()
                            }
                        })
                        .hover(|s| s.bg(move || theme().accent))
                        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .flex_1()
                                .min_w(px(0.0))
                                .child(preview_strip)
                                .child(
                                    text(move || t!(label_key))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || {
                                            if selected() {
                                                theme().foreground
                                            } else {
                                                theme().popover_foreground
                                            }
                                        }),
                                ),
                        )
                        .child(
                            view()
                                .w(px(14.0))
                                .h(px(14.0))
                                .flex_shrink(0.0)
                                .items_center()
                                .justify_center()
                                .child(when(selected, move || {
                                    check_mark(13.0, move || theme().primary)
                                })),
                        ),
                )
            });

            view()
                .w(px(330.0))
                .p(px(4.0))
                .rounded(px(CONTROL_RADIUS))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_lg()
                .child(list)
        })
}

/// Formats a numeric setting cleanly: integers without `.0`, decimals trimmed to at most 2 places.
fn format_setting_number(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let rounded = (v * 100.0).round() / 100.0;
    let normalized = if rounded.abs() < 1e-9 { 0.0 } else { rounded };
    if (normalized - normalized.round()).abs() < 1e-6 {
        format!("{:.0}", normalized.round())
    } else {
        let s = format!("{normalized:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Parses a user-typed numeric setting, rejects non-finite inputs, clamps to `[min, max]`,
/// and rounds to at most 2 decimal places.
fn parse_and_clamp_setting_number(raw: &str, min: f64, max: f64) -> Option<f64> {
    let parsed = raw.trim().parse::<f64>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    let clamped = parsed.clamp(min, max);
    let rounded = ((clamped * 100.0).round() / 100.0).clamp(min, max);
    let normalized = if rounded.abs() < 1e-9 { 0.0 } else { rounded };
    Some(normalized)
}

/// A number setting's field, `default` when unset; a value equal to the default is kept as unset.
fn number_field(
    live: Live,
    label: &'static str,
    key: &'static str,
    default: f64,
    bounds: (f64, f64),
    step: f64,
    unit: &'static str,
) -> impl IntoElement {
    number_field_with_default(live, label, key, move || default, bounds, step, unit)
}

/// A number setting's field whose default follows a reactive closure `default_fn` (e.g. monospace
/// font size matching the main Markdown/e-book font size unless customized separately).
fn number_field_with_default(
    live: Live,
    label: &'static str,
    key: &'static str,
    default_fn: impl Fn() -> f64 + Copy + 'static,
    (min, max): (f64, f64),
    step: f64,
    unit: &'static str,
) -> impl IntoElement {
    let current_val = move || {
        live.read(|s| s.number(key))
            .filter(|v| v.is_finite())
            .unwrap_or_else(default_fn)
            .clamp(min, max)
    };
    let draft = signal(format_setting_number(untracked(current_val)));
    let focused = signal(false);
    let input_ref = element_ref();

    effect(move || {
        let v = current_val();
        if !focused.get() {
            let formatted = format_setting_number(v);
            if untracked(|| draft.get()) != formatted {
                draft.set(formatted);
            }
        }
    });

    let commit = move || {
        let raw = untracked(|| draft.get());
        let default = untracked(default_fn);
        if let Some(v) = parse_and_clamp_setting_number(&raw, min, max) {
            live.change(|s| {
                let is_def = (v - default).abs() < 1e-6;
                s.set_number(key, (!is_def).then_some(v));
            });
            draft.set(format_setting_number(v));
        } else {
            draft.set(format_setting_number(untracked(current_val)));
        }
    };

    input_ref.on_focus_in(move || focused.set(true));
    input_ref.on_focus_out(move || {
        focused.set(false);
        commit();
    });

    let step_by = move |delta: f64| {
        let base = parse_and_clamp_setting_number(&untracked(|| draft.get()), min, max)
            .unwrap_or_else(|| untracked(current_val));
        let next = ((base + delta).clamp(min, max) * 100.0).round() / 100.0;
        let next = next.clamp(min, max);
        let default = untracked(default_fn);
        live.change(|s| {
            let is_def = (next - default).abs() < 1e-6;
            s.set_number(key, (!is_def).then_some(next));
        });
        draft.set(format_setting_number(next));
    };

    view()
        .flex_row()
        .items_center()
        .h(px(32.0))
        .rounded(px(CONTROL_RADIUS))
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
                .accessibility_label(t!("settings.number.decrease", name = t!(label)))
                .on_press(move || step_by(-step))
                .w(px(24.0))
                .h_full()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .border_r_1()
                .border_r_color(move || theme().border)
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.bg(move || theme().accent))
                .child(
                    text("−")
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            input()
                .value(move || draft.get())
                .element_ref(&input_ref)
                .on_change(move |s: &str| draft.set(s.to_owned()))
                .on_submit(move |_: &str| commit())
                .label(t!(label))
                .text_color(move || theme().foreground)
                .text_size(px(13.0))
                .tabular_nums()
                .w(px(54.0))
                .px_2(),
        )
        .child(
            text(move || t!(unit))
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground)
                .pr_1(),
        )
        .child(
            button()
                .accessibility_label(t!("settings.number.increase", name = t!(label)))
                .on_press(move || step_by(step))
                .w(px(24.0))
                .h_full()
                .flex_shrink(0.0)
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
        )
}

/// Segmented selector for the top-left and top-right sidebar toggle icon style with live vector
/// icon previews (`Crisp Split` default vs `Classic Chevron`).
fn sidebar_icon_style_selector(live: Live) -> impl IntoElement {
    use crate::shell::app_menu::{SIDEBAR_ICON_STYLE, SidebarIconStyle};
    use crate::toolbar_icons::{IconColorState, active_color_mode, semantic_shell_icon_color};

    SidebarIconStyle::ALL
        .into_iter()
        .fold(segmented(), |row, choice| {
            let label_key = choice.label_key();
            let chosen = move || live.read(SidebarIconStyle::from_settings) == choice;
            let left_icon = ShellIcon::sidebar_left(choice);
            let right_icon = ShellIcon::sidebar_right(choice);
            let icon_tint = move || {
                if active_color_mode(live).is_luminous() {
                    let state = if chosen() {
                        IconColorState::Normal
                    } else {
                        IconColorState::Subtle
                    };
                    semantic_shell_icon_color(left_icon, state)
                } else if chosen() {
                    theme().popover_foreground
                } else {
                    theme().muted_foreground
                }
            };
            row.child(
                toggle()
                    .pressed(chosen)
                    .accessibility_label(t!(label_key))
                    .on_change(move |_: &bool| {
                        live.change(|s| s.set_text(SIDEBAR_ICON_STYLE, choice.setting_value()));
                    })
                    .h(px(34.0))
                    .px_2p5()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .rounded(px(CONTROL_RADIUS))
                    .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(3.0))
                            .accessibility_elements_hidden(true)
                            .child(shell_icon(left_icon, 16.0, icon_tint))
                            .child(shell_icon(right_icon, 16.0, icon_tint)),
                    )
                    .child(
                        text(move || t!(label_key))
                            .text_size(px(12.5))
                            .text_color(move || {
                                if chosen() {
                                    theme().popover_foreground
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                    ),
            )
        })
}

/// Segmented selector for the top-right tab-list & boxed window-control keycap style with live
/// `24 x 21 DIP` previews (Option A: Precision Miter, Option B: Bold Precision, Option C: Atelier Keycap).
fn title_bar_keycap_style_selector(live: Live) -> impl IntoElement {
    use crate::shell::app_menu::{
        TITLE_BAR_KEYCAP_STYLE, TitleBarKeycapStyle, title_bar_keycap_preview,
    };

    TitleBarKeycapStyle::ALL
        .into_iter()
        .fold(segmented(), |row, choice| {
            let label_key = choice.label_key();
            let chosen = move || {
                live.read(|s| TitleBarKeycapStyle::parse(s.text(TITLE_BAR_KEYCAP_STYLE))) == choice
            };
            row.child(
                toggle()
                    .pressed(chosen)
                    .accessibility_label(t!(label_key))
                    .on_change(move |_: &bool| {
                        live.change(|s| s.set_text(TITLE_BAR_KEYCAP_STYLE, choice.setting_value()));
                    })
                    .h(px(34.0))
                    .px_2p5()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .rounded(px(CONTROL_RADIUS))
                    .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(title_bar_keycap_preview(choice))
                    .child(
                        text(move || t!(label_key))
                            .text_size(px(12.5))
                            .text_color(move || {
                                if chosen() {
                                    theme().popover_foreground
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                    ),
            )
        })
}

/// Segmented selector for the Windows title-bar caption button layout (`Windows 11` default,
/// `Compact Boxed`, or `Wide Boxed`).
fn window_caption_layout_selector(live: Live) -> impl IntoElement {
    use crate::shell::app_menu::{WINDOW_CAPTION_LAYOUT, WindowCaptionLayout};

    let current = move || live.read(|s| WindowCaptionLayout::parse(s.text(WINDOW_CAPTION_LAYOUT)));
    WindowCaptionLayout::ALL
        .into_iter()
        .fold(segmented(), |bar, choice| {
            bar.child(segment(
                choice.label_key(),
                move || current() == choice,
                move || {
                    live.change(|s| s.set_text(WINDOW_CAPTION_LAYOUT, choice.setting_value()));
                },
            ))
        })
}

/// Segmented selector for the top-right tab-list dropdown & Windows caption color policy
/// (`Close Hover Only` default, `Color on Hover`, `Always On`, `Luminous Outlined`,
/// `Pure Linework`, or `Frosted Tinted`).
fn window_caption_colors_selector(live: Live) -> impl IntoElement {
    use crate::shell::app_menu::{WINDOW_CAPTION_COLORS, WindowCaptionColors};

    let current = move || live.read(|s| WindowCaptionColors::parse(s.text(WINDOW_CAPTION_COLORS)));
    WindowCaptionColors::ALL
        .into_iter()
        .fold(segmented().max_w(px(400.0)), |bar, choice| {
            bar.child(segment(
                choice.label_key(),
                move || current() == choice,
                move || {
                    live.change(|s| s.set_text(WINDOW_CAPTION_COLORS, choice.setting_value()));
                },
            ))
        })
}

/// Segmented selector for the Writing-mode pen pointer cursor style (`Live Nib Dot` default,
/// `Drafting Reticle`, `Stylus Nib`, or `True-Width Ring`).
fn pen_pointer_style_selector(live: Live) -> impl IntoElement {
    let current = move || live.read(PenPointerStyle::from_settings);
    PenPointerStyle::ALL
        .into_iter()
        .fold(segmented().max_w(px(400.0)), |bar, choice| {
            bar.child(segment(
                choice.label_key(),
                move || current() == choice,
                move || {
                    live.change(|s| s.set_text(PEN_POINTER_STYLE, choice.setting_value()));
                },
            ))
        })
}

/// Segmented selector for the Write-mode pen icon style with live fountain-pen previews.
fn pen_icon_style_selector(live: Live) -> impl IntoElement {
    use crate::annotate::pen_icons::{self, PenIconStyle};
    use ecclesia_ink::pens::{InkEffect, PenKind};

    const PREVIEW_INK: u32 = 0x2563eb;

    PenIconStyle::ALL
        .into_iter()
        .fold(segmented(), |row, choice| {
            let label_key = choice.label_key();
            let chosen = move || PenIconStyle::from_live(live) == choice;
            row.child(
                toggle()
                    .pressed(chosen)
                    .accessibility_label(t!(label_key))
                    .on_change(move |_: &bool| PenIconStyle::set(live, choice))
                    .h(px(34.0))
                    .px_2p5()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .rounded(px(CONTROL_RADIUS))
                    .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(pen_icons::pen_icon_element(
                        choice,
                        PenKind::Fountain,
                        PREVIEW_INK,
                        InkEffect::Solid,
                        pen_icons::PenIconLength::Full,
                        16.0,
                        24.0,
                    ))
                    .child(
                        text(move || t!(label_key))
                            .text_size(px(12.5))
                            .text_color(move || {
                                if chosen() {
                                    theme().popover_foreground
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                    ),
            )
        })
}

/// A custom-backed numeric setting field with `-` / `+` step buttons, editable decimal input,
/// and unit suffix, reading reactively from `read_val` and committing through `write_val`.
fn custom_number_field(
    label: &'static str,
    read_val: impl Fn() -> f64 + Copy + 'static,
    read_bounds: impl Fn() -> (f64, f64) + Copy + 'static,
    write_val: impl Fn(f64) + Copy + 'static,
    step: f64,
    unit: &'static str,
) -> impl IntoElement {
    let draft = signal(format_setting_number(untracked(read_val)));
    let focused = signal(false);
    let input_ref = element_ref();

    effect(move || {
        let v = read_val();
        if !focused.get() {
            let formatted = format_setting_number(v);
            if untracked(|| draft.get()) != formatted {
                draft.set(formatted);
            }
        }
    });

    let commit = move || {
        let raw = untracked(|| draft.get());
        let (min, max) = untracked(read_bounds);
        if let Some(v) = parse_and_clamp_setting_number(&raw, min, max) {
            write_val(v);
        }
        draft.set(format_setting_number(untracked(read_val)));
    };

    input_ref.on_focus_in(move || focused.set(true));
    input_ref.on_focus_out(move || {
        focused.set(false);
        commit();
    });

    let step_by = move |delta: f64| {
        let (min, max) = untracked(read_bounds);
        let base = parse_and_clamp_setting_number(&untracked(|| draft.get()), min, max)
            .unwrap_or_else(|| untracked(read_val));
        let next = ((base + delta).clamp(min, max) * 100.0).round() / 100.0;
        let next = next.clamp(min, max);
        write_val(next);
        draft.set(format_setting_number(untracked(read_val)));
    };

    view()
        .flex_row()
        .items_center()
        .h(px(32.0))
        .rounded(px(CONTROL_RADIUS))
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
                .accessibility_label(t!("settings.number.decrease", name = t!(label)))
                .on_press(move || step_by(-step))
                .w(px(24.0))
                .h_full()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .border_r_1()
                .border_r_color(move || theme().border)
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.bg(move || theme().accent))
                .child(
                    text("−")
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            input()
                .value(move || draft.get())
                .element_ref(&input_ref)
                .on_change(move |s: &str| draft.set(s.to_owned()))
                .on_submit(move |_: &str| commit())
                .label(t!(label))
                .text_color(move || theme().foreground)
                .text_size(px(13.0))
                .tabular_nums()
                .w(px(54.0))
                .px_2(),
        )
        .child(
            text(move || t!(unit))
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground)
                .pr_1(),
        )
        .child(
            button()
                .accessibility_label(t!("settings.number.increase", name = t!(label)))
                .on_press(move || step_by(step))
                .w(px(24.0))
                .h_full()
                .flex_shrink(0.0)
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
        )
}

/// An optional numeric setting field: stays empty when unset so `placeholder` shows the default
/// visibly in the background; typing a valid number updates the setting live and clearing it
/// resets the setting to `None`.
fn optional_number_field(
    live: Live,
    label_key: &'static str,
    key: &'static str,
    placeholder: String,
    (min, max): (f64, f64),
    unit_key: &'static str,
) -> impl IntoElement {
    let current_val = move || {
        live.read(|s| s.number(key))
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.clamp(min, max))
    };
    let draft = signal(
        untracked(current_val)
            .map(format_setting_number)
            .unwrap_or_default(),
    );
    let focused = signal(false);
    let input_ref = element_ref();

    effect(move || {
        let saved = current_val();
        if !focused.get() {
            let formatted = saved.map(format_setting_number).unwrap_or_default();
            if untracked(|| draft.get()) != formatted {
                draft.set(formatted);
            }
        }
    });

    let commit = move || {
        let raw = untracked(|| draft.get());
        if raw.trim().is_empty() {
            live.change(|s| s.set_number(key, None));
            draft.set(String::new());
        } else if let Some(v) = parse_and_clamp_setting_number(&raw, min, max) {
            live.change(|s| s.set_number(key, Some(v)));
            draft.set(format_setting_number(v));
        } else {
            draft.set(
                untracked(current_val)
                    .map(format_setting_number)
                    .unwrap_or_default(),
            );
        }
    };

    input_ref.on_focus_in(move || focused.set(true));
    input_ref.on_focus_out(move || {
        focused.set(false);
        commit();
    });

    view()
        .flex_row()
        .items_center()
        .h(px(32.0))
        .rounded(px(CONTROL_RADIUS))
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
            input()
                .value(move || draft.get())
                .element_ref(&input_ref)
                .placeholder(placeholder)
                .label(t!(label_key))
                .on_change(move |raw: &str| {
                    draft.set(raw.to_owned());
                    if raw.trim().is_empty() {
                        live.change(|s| s.set_number(key, None));
                    } else if let Some(val) = parse_and_clamp_setting_number(raw, min, max) {
                        live.change(|s| s.set_number(key, Some(val)));
                    }
                })
                .on_submit(move |_: &str| commit())
                .text_color(move || theme().foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().foreground))
                .text_size(px(13.0))
                .tabular_nums()
                .w(px(118.0))
                .px(px(10.0)),
        )
        .child(
            text(move || t!(unit_key))
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground)
                .pr(px(10.0)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_class_of_the_controls_is_known() {
        let mut theme = nsh_core::tailwind::Theme::default();
        theme.set_tokens(&crate::theme::tokens(crate::theme::ThemeChoice::default()));
        for classes in [
            SLIDER_TRACK,
            SLIDER_RANGE,
            SLIDER_THUMB,
            SWITCH_TRACK,
            SWITCH_THUMB,
        ] {
            let parsed = nsh_core::tailwind::parse(&theme, classes);
            assert!(
                parsed.unknown().is_empty(),
                "{classes:?}: {:?}",
                parsed.unknown()
            );
        }
    }

    #[test]
    fn protocols_are_kept_tidy() {
        assert_eq!(
            tidy_protocols(" HTTPS, http,,mailto: https "),
            "https,http,mailto"
        );
        assert_eq!(tidy_protocols(""), "");
    }

    #[test]
    fn format_setting_number_trims_trailing_zeros() {
        assert_eq!(format_setting_number(12.0), "12");
        assert_eq!(format_setting_number(14.0), "14");
        assert_eq!(format_setting_number(12.5), "12.5");
        assert_eq!(format_setting_number(12.25), "12.25");
        assert_eq!(format_setting_number(12.50), "12.5");
        assert_eq!(format_setting_number(12.346), "12.35");
        assert_eq!(format_setting_number(0.0), "0");
        assert_eq!(format_setting_number(-0.0), "0");
        assert_eq!(format_setting_number(-3.5), "-3.5");
        assert_eq!(format_setting_number(f64::NAN), "");
    }

    #[test]
    fn parse_and_clamp_setting_number_validates_and_clamps() {
        assert_eq!(parse_and_clamp_setting_number("14", 10.0, 20.0), Some(14.0));
        assert_eq!(
            parse_and_clamp_setting_number("  16.5  ", 10.0, 20.0),
            Some(16.5)
        );
        assert_eq!(parse_and_clamp_setting_number("5", 10.0, 20.0), Some(10.0));
        assert_eq!(parse_and_clamp_setting_number("99", 10.0, 20.0), Some(20.0));
        assert_eq!(
            parse_and_clamp_setting_number("12.346", 0.0, 100.0),
            Some(12.35)
        );
        assert_eq!(parse_and_clamp_setting_number("", 10.0, 20.0), None);
        assert_eq!(parse_and_clamp_setting_number("   ", 10.0, 20.0), None);
        assert_eq!(parse_and_clamp_setting_number("abc", 10.0, 20.0), None);
        assert_eq!(parse_and_clamp_setting_number("NaN", 10.0, 20.0), None);
        assert_eq!(parse_and_clamp_setting_number("inf", 10.0, 20.0), None);
        assert_eq!(parse_and_clamp_setting_number("-inf", 10.0, 20.0), None);
    }

    #[test]
    fn pen_pointer_style_defaults_and_round_trips() {
        assert_eq!(PenPointerStyle::default(), PenPointerStyle::NibDotHalo);
        assert_eq!(PenPointerStyle::NibDotHalo.setting_value(), None);
        assert_eq!(PenPointerStyle::parse(None), PenPointerStyle::NibDotHalo);
        assert_eq!(
            PenPointerStyle::parse(Some("unknown_cursor")),
            PenPointerStyle::NibDotHalo
        );
        assert_eq!(
            PenPointerStyle::parse(Some("  DRAFTING_RETICLE  ")),
            PenPointerStyle::DraftingReticle
        );

        let mut cfg = settings::Settings::default();
        assert_eq!(
            PenPointerStyle::from_settings(&cfg),
            PenPointerStyle::NibDotHalo
        );

        for style in PenPointerStyle::ALL {
            assert_eq!(
                PenPointerStyle::parse(style.setting_value()),
                style,
                "setting_value round-trip for {style:?}"
            );
            assert_eq!(
                PenPointerStyle::parse(Some(style.wire_token())),
                style,
                "wire_token round-trip for {style:?}"
            );
            assert!(
                style.label_key().starts_with("settings.pen_pointer_style."),
                "unexpected label_key for {style:?}: {}",
                style.label_key()
            );

            cfg.set_text(PEN_POINTER_STYLE, style.setting_value());
            assert_eq!(
                PenPointerStyle::from_settings(&cfg),
                style,
                "from_settings round-trip for {style:?}"
            );
        }
    }

    #[test]
    fn pen_pointer_prop_schema_and_size_clamping() {
        let mut cfg = settings::Settings::default();
        assert_eq!(
            pen_pointer_prop_from_settings(&cfg),
            serde_json::json!({
                "style": "nib_dot_halo",
                "sizePx": DEFAULT_PEN_POINTER_SIZE_PX,
            })
        );

        cfg.set_text(
            PEN_POINTER_STYLE,
            PenPointerStyle::StylusNib.setting_value(),
        );
        cfg.set_number(PEN_POINTER_SIZE_PX, Some(2.0));
        assert_eq!(
            pen_pointer_prop_from_settings(&cfg),
            serde_json::json!({
                "style": "stylus_nib",
                "sizePx": MIN_PEN_POINTER_SIZE_PX,
            })
        );

        cfg.set_text(
            PEN_POINTER_STYLE,
            PenPointerStyle::TrueWidthRing.setting_value(),
        );
        cfg.set_number(PEN_POINTER_SIZE_PX, Some(20.0));
        assert_eq!(
            pen_pointer_prop_from_settings(&cfg),
            serde_json::json!({
                "style": "true_width_ring",
                "sizePx": 20.0,
            })
        );

        cfg.set_text(
            PEN_POINTER_STYLE,
            PenPointerStyle::DraftingReticle.setting_value(),
        );
        cfg.set_number(PEN_POINTER_SIZE_PX, Some(96.0));
        assert_eq!(
            pen_pointer_prop_from_settings(&cfg),
            serde_json::json!({
                "style": "drafting_reticle",
                "sizePx": MAX_PEN_POINTER_SIZE_PX,
            })
        );

        cfg.set_number(PEN_POINTER_SIZE_PX, Some(f64::NAN));
        assert_eq!(
            pen_pointer_prop_from_settings(&cfg)["sizePx"],
            serde_json::json!(DEFAULT_PEN_POINTER_SIZE_PX)
        );
        cfg.set_number(PEN_POINTER_SIZE_PX, Some(f64::INFINITY));
        assert_eq!(
            pen_pointer_prop_from_settings(&cfg)["sizePx"],
            serde_json::json!(DEFAULT_PEN_POINTER_SIZE_PX)
        );
    }

    #[test]
    fn toml_inspector_redacts_legacy_ai_api_key() {
        assert_eq!(
            redacted_toml_inspector_value(
                crate::shell::ai_ui::AI_API_KEY,
                "\"sk-live\"".to_owned()
            ),
            "******** (stored securely)"
        );
        assert_eq!(
            redacted_toml_inspector_value("theme", "\"aurora\"".to_owned()),
            "\"aurora\""
        );
    }

    #[test]
    fn settings_search_index_includes_control_channel_mode_and_pen_pointer_rows() {
        assert!(SettingsSection::Advanced.row_keys().contains(&(
            "settings.control_channel_mode",
            "settings.control_channel_mode_hint",
        )));
        assert!(SettingsSection::Annotations.row_keys().contains(&(
            "settings.pen_pointer_style",
            "settings.pen_pointer_style_hint",
        )));
        assert!(SettingsSection::Annotations.row_keys().contains(&(
            "settings.pen_pointer_size",
            "settings.pen_pointer_size_hint",
        )));
        for pair in [
            ("settings.laser_mode", "settings.laser_mode_hint"),
            ("settings.laser_color", "settings.laser_color_hint"),
            ("settings.laser_width", "settings.laser_width_hint"),
            ("settings.laser_disappear", "settings.laser_disappear_hint"),
        ] {
            assert!(
                SettingsSection::Annotations.row_keys().contains(&pair),
                "missing laser search row {pair:?}"
            );
        }
        assert!(SettingsSection::About.row_keys().contains(&(
            "settings.update_notifications",
            "settings.update_notifications_hint",
        )));
        assert!(
            SettingsSection::About
                .row_keys()
                .contains(&("settings.offline_mode", "settings.offline_mode_hint",))
        );
        assert!(
            SettingsSection::About
                .row_keys()
                .contains(&("about.updates_title", "about.updates_hint",))
        );
    }
}
