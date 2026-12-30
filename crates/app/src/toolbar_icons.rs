//! Switchable icon packs (8 classic SVG packs: `Default`, `DuoTone`, `Crisp`, `Clean`,
//! `Classic`, `Modern`, `Minimal Line`, `Minimal Filled`, plus 3 Kubai vector packs:
//! `Kubai Layered`, `Kubai Duotone`, `Kubai Line`), toolbar display style (`Icons only`,
//! `Icons and text`, `Text only`), and styled hover tooltips for the mode bar and toolbar
//! customizer.

#[path = "toolbar_icons_data.rs"]
mod data;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use base64::Engine as _;
use ecclesia_features::modes::Mode;
use nsh_base::{TooltipElement, theme, tooltip};
use nsh_core::element::AdaptiveColor;
use nsh_core::prelude::*;

use crate::kubai_icons::KubaiStyle;
use crate::settings::Live;

/// `toolbar_icon_pack` in `settings.toml`: which of the 11 icon packs the toolbar and shell use (absent: Default).
pub(crate) const TOOLBAR_ICON_PACK: &str = "toolbar_icon_pack";
/// `ui_icon_colors` in `settings.toml`: `monochrome` (default) or `luminous` semantic jewel colors.
pub(crate) const UI_ICON_COLORS: &str = "ui_icon_colors";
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

/// The 11 user-switchable toolbar and shell icon packs (8 classic SVG packs A-H plus 3 Kubai
/// vector packs with hover motion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum IconPack {
    #[default]
    Default,
    DuoTone,
    Crisp,
    Clean,
    Classic,
    Modern,
    MinimalLine,
    MinimalFilled,
    KubaiLayered,
    KubaiDuotone,
    KubaiLine,
}

impl IconPack {
    pub(crate) const ALL: [Self; 11] = [
        Self::Default,
        Self::DuoTone,
        Self::Crisp,
        Self::Clean,
        Self::Classic,
        Self::Modern,
        Self::MinimalLine,
        Self::MinimalFilled,
        Self::KubaiLayered,
        Self::KubaiDuotone,
        Self::KubaiLine,
    ];

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Default => 0,
            Self::DuoTone => 1,
            Self::Crisp => 2,
            Self::Clean => 3,
            Self::Classic => 4,
            Self::Modern => 5,
            Self::MinimalLine => 6,
            Self::MinimalFilled => 7,
            Self::KubaiLayered => 8,
            Self::KubaiDuotone => 9,
            Self::KubaiLine => 10,
        }
    }

    const fn from_index(index: u8) -> Self {
        match index {
            1 => Self::DuoTone,
            2 => Self::Crisp,
            3 => Self::Clean,
            4 => Self::Classic,
            5 => Self::Modern,
            6 => Self::MinimalLine,
            7 => Self::MinimalFilled,
            8 => Self::KubaiLayered,
            9 => Self::KubaiDuotone,
            10 => Self::KubaiLine,
            _ => Self::Default,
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
            Self::MinimalLine => "minimal_line",
            Self::MinimalFilled => "minimal_filled",
            Self::KubaiLayered => "kubai_layered",
            Self::KubaiDuotone => "kubai_duotone",
            Self::KubaiLine => "kubai_line",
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
            "minimal_line" | "minimal-line" | "g" => Some(Self::MinimalLine),
            "minimal_filled" | "minimal-filled" | "h" => Some(Self::MinimalFilled),
            "kubai_layered" | "kubai-layered" | "kubai" => Some(Self::KubaiLayered),
            "kubai_duotone" | "kubai-duotone" => Some(Self::KubaiDuotone),
            "kubai_line" | "kubai-line" => Some(Self::KubaiLine),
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
            Self::MinimalLine => "toolbar.pack.minimal_line",
            Self::MinimalFilled => "toolbar.pack.minimal_filled",
            Self::KubaiLayered => "toolbar.pack.kubai_layered",
            Self::KubaiDuotone => "toolbar.pack.kubai_duotone",
            Self::KubaiLine => "toolbar.pack.kubai_line",
        }
    }

    /// Returns the Kubai vector style for Kubai packs, or `None` for classic static SVG packs.
    #[must_use]
    pub(crate) const fn kubai_style(self) -> Option<KubaiStyle> {
        match self {
            Self::KubaiLayered => Some(KubaiStyle::Layered),
            Self::KubaiDuotone => Some(KubaiStyle::Duotone),
            Self::KubaiLine => Some(KubaiStyle::Line),
            Self::Default
            | Self::DuoTone
            | Self::Crisp
            | Self::Clean
            | Self::Classic
            | Self::Modern
            | Self::MinimalLine
            | Self::MinimalFilled => None,
        }
    }
}

static ACTIVE_ICON_PACK: AtomicU8 = AtomicU8::new(0);

/// Synchronizes the active [`IconPack`] mirror read by [`crate::shell::app_menu::shell_icon`].
pub(crate) fn sync_active_icon_pack(pack: IconPack) {
    ACTIVE_ICON_PACK.store(pack.index() as u8, Ordering::Relaxed);
}

/// Returns the active [`IconPack`] synchronized from settings (defaults to [`IconPack::Default`]).
#[must_use]
pub(crate) fn active_icon_pack() -> IconPack {
    IconPack::from_index(ACTIVE_ICON_PACK.load(Ordering::Relaxed))
}

/// Reads the configured [`IconPack`] from `settings` and synchronizes [`active_icon_pack`].
fn sync_pack_from_settings(settings: &crate::settings::Settings) -> IconPack {
    let pack = settings
        .text(TOOLBAR_ICON_PACK)
        .and_then(IconPack::from_id)
        .unwrap_or_default();
    sync_active_icon_pack(pack);
    pack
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

/// Color styling mode for toolbar icons, sidebar rail icons, and Settings navigation icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum IconColorMode {
    /// Default: icons inherit the active theme's monochrome foreground and muted tones.
    #[default]
    Monochrome,
    /// Semantic jewel-toned coloring applied across all toolbar icon packs and sidebar controls.
    Luminous,
}

impl IconColorMode {
    /// All selectable UI icon color modes in Settings display order.
    pub(crate) const ALL: [Self; 2] = [Self::Monochrome, Self::Luminous];

    /// Persisted `settings.toml` string identifier.
    #[must_use]
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Monochrome => "monochrome",
            Self::Luminous => "luminous",
        }
    }

    /// Parses a persisted `ui_icon_colors` value.
    #[must_use]
    pub(crate) fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "monochrome" | "mono" | "default" => Some(Self::Monochrome),
            "luminous" | "colored" | "color" | "jewel" => Some(Self::Luminous),
            _ => None,
        }
    }

    /// Localization key for this mode's selector label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Monochrome => "toolbar.icon_colors.monochrome",
            Self::Luminous => "toolbar.icon_colors.luminous",
        }
    }

    /// Whether semantic jewel coloring is enabled.
    #[must_use]
    pub(crate) const fn is_luminous(self) -> bool {
        matches!(self, Self::Luminous)
    }
}

/// Visual intensity state for a semantically colored UI icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum IconColorState {
    /// Full resting or active jewel saturation.
    #[default]
    Normal,
    /// Slightly softened jewel tint for secondary / inactive navigation entries.
    Subtle,
    /// Dimmed translucent tint for unavailable or disabled commands.
    Disabled,
}

/// Curated jewel-tone icon accents calibrated for both Day and Night themes.
///
/// The first five variants form the core five-color palette (`Blue`, `Coral`, `Emerald`,
/// `Violet`, `Amber`); the remaining three (`Teal`, `Rose`, `Indigo`) extend semantic coverage
/// across all 186 toolbar commands so adjacent tool groups stay visually distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum IconAccent {
    Blue,
    Coral,
    Emerald,
    Violet,
    Amber,
    Teal,
    Rose,
    Indigo,
}

impl IconAccent {
    /// All eight semantic accents in palette order.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 8] = [
        Self::Blue,
        Self::Coral,
        Self::Emerald,
        Self::Violet,
        Self::Amber,
        Self::Teal,
        Self::Rose,
        Self::Indigo,
    ];

    /// Core five reference swatches displayed in the Settings icon-color selector.
    pub(crate) const REFERENCE_SWATCHES: [Self; 5] = [
        Self::Blue,
        Self::Coral,
        Self::Emerald,
        Self::Violet,
        Self::Amber,
    ];

    /// Returns `(light_rgb, dark_rgb)` hex triplets calibrated for Day and Night contrast.
    #[must_use]
    const fn hex_pair(self) -> (u32, u32) {
        match self {
            Self::Blue => (0x25_63EB, 0x5B_8DEF),
            Self::Coral => (0xDC_3B30, 0xEC_6A5E),
            Self::Emerald => (0x16_8A4A, 0x54_B46A),
            Self::Violet => (0x7C_3AED, 0xA4_83DF),
            Self::Amber => (0xC2_7D0E, 0xE0_A43A),
            Self::Teal => (0x0D_8EA3, 0x38_B6C9),
            Self::Rose => (0xC8_3E7B, 0xE8_79A8),
            Self::Indigo => (0x4F_5F8A, 0x88_99C6),
        }
    }

    /// Resolves this jewel accent into an [`AdaptiveColor`] scaled for `state`.
    #[must_use]
    pub(crate) fn adaptive(self, state: IconColorState) -> AdaptiveColor {
        let (light_hex, dark_hex) = self.hex_pair();
        let alpha = match state {
            IconColorState::Normal => 1.0,
            IconColorState::Subtle => 0.86,
            IconColorState::Disabled => 0.36,
        };
        AdaptiveColor {
            light: Hsla::from(rgb(light_hex)).alpha(alpha),
            dark: Hsla::from(rgb(dark_hex)).alpha(alpha),
        }
    }
}

/// Reads the persisted UI icon color mode (`Monochrome` if unset).
#[must_use]
pub(crate) fn active_color_mode(live: Live) -> IconColorMode {
    live.read(|s| s.text(UI_ICON_COLORS).and_then(IconColorMode::from_id))
        .unwrap_or_default()
}

/// Persists `mode` to `settings.toml` (omits the key when set to default `Monochrome`).
pub(crate) fn set_color_mode(live: Live, mode: IconColorMode) {
    live.change(|s| {
        s.set_text(
            UI_ICON_COLORS,
            (mode != IconColorMode::Monochrome).then_some(mode.id()),
        );
    });
}

/// Explicit per-command jewel assignment covering all 186 canonical toolbar item IDs.
#[must_use]
fn explicit_toolbar_icon_accent(item_id: &str) -> Option<IconAccent> {
    let accent = match item_id {
        // Modes and toolbar utility
        "mode.read" => IconAccent::Blue,
        "mode.annotate" => IconAccent::Amber,
        "mode.write" => IconAccent::Violet,
        "mode.study" => IconAccent::Emerald,
        "mode.present" => IconAccent::Coral,
        "mode.markdown" => IconAccent::Teal,
        "toolbar.customize" => IconAccent::Emerald,

        // View, zoom, layout, and navigation
        "view.zoom_out" | "view.zoom_in" | "go.first_page" | "go.last_page" => IconAccent::Blue,
        "view.fit_width"
        | "view.fit_page"
        | "view.reflow_mode"
        | "view.bionic_reading"
        | "view.cad_mode"
        | "go.screen_up"
        | "go.screen_down" => IconAccent::Teal,
        "view.layout_single" | "view.layout_facing" | "view.toggle_continuous" => {
            IconAccent::Violet
        }
        "view.reading_theme" => IconAccent::Rose,
        "view.full_screen" => IconAccent::Indigo,
        "view.auto_scroll" => IconAccent::Emerald,
        "view.reading_ruler" => IconAccent::Amber,

        // Find, library, AI, forms, tools, and workspace
        "find.open" | "tools.visual_search" | "tools.plugins" => IconAccent::Amber,
        "library.open" | "tools.ocr" | "forms.fill" => IconAccent::Emerald,
        "library.knowledge_graph"
        | "ai.panel"
        | "ai.quiz"
        | "ai.study_materials"
        | "ai.extract" => IconAccent::Violet,
        "tools.snapshot" => IconAccent::Rose,
        "tools.screencast" | "workspace.live_relay" => IconAccent::Coral,
        "workspace.sync_share" => IconAccent::Blue,

        // Document, file, bookmark, outline, and history edits
        "document.attachments"
        | "document.page_organizer"
        | "document.edit_content"
        | "edit.redo" => IconAccent::Blue,
        "document.signatures" | "document.redact" | "document.security" => IconAccent::Coral,
        "document.compare" | "bookmark.add" | "edit.undo" => IconAccent::Amber,
        "document.extract_tables" | "file.export_convert" => IconAccent::Emerald,
        "document.print_production" | "document.bates_headers" => IconAccent::Indigo,
        "document.camera_scan" => IconAccent::Rose,
        "outline.add" | "outline.generate" | "outline.import_export" => IconAccent::Teal,

        // Text markup and annotations
        "markup.highlight" | "annotate.note" | "annotate.sticky" | "annotate.star"
        | "annotate.history" => IconAccent::Amber,
        "markup.underline"
        | "annotate.text_box"
        | "annotate.typewriter"
        | "annotate.line"
        | "annotate.arrow"
        | "annotate.transfer"
        | "annotate.export" => IconAccent::Blue,
        "markup.squiggly" | "annotate.polygon" | "annotate.polyline" | "annotate.margin_notes" => {
            IconAccent::Violet
        }
        "markup.strikeout" | "annotate.stamp" | "annotate.cut" | "annotate.delete" => {
            IconAccent::Coral
        }
        "markup.replace" | "annotate.callout" | "annotate.cloud" | "annotate.colors" => {
            IconAccent::Rose
        }
        "markup.insert"
        | "annotate.regular_polygon"
        | "annotate.import"
        | "annotate.grading"
        | "annotate.paste" => IconAccent::Emerald,
        "annotate.block_select"
        | "annotate.rectangle"
        | "annotate.ellipse"
        | "annotate.measure" => IconAccent::Teal,
        "annotate.list" | "annotate.flatten" | "annotate.report" => IconAccent::Indigo,

        // Ink studio and pens
        "ink.pen_fountain" | "ink.zoom_pad" | "ink.replay" => IconAccent::Blue,
        "ink.pen_ballpoint" => IconAccent::Indigo,
        "ink.pen_pencil"
        | "ink.pen_highlighter"
        | "ink.tape"
        | "ink.handwriting_search"
        | "ink.fill" => IconAccent::Amber,
        "ink.pen_brush" | "ink.lasso" | "ink.beautify" | "ink.restyle" => IconAccent::Violet,
        "ink.pen_calligraphy" | "ink.pattern_brush" | "ink.palettes" | "ink.eyedropper" => {
            IconAccent::Rose
        }
        "ink.pen_marker" | "ink.eraser_stroke" | "ink.eraser_area" | "ink.eraser_highlighter" => {
            IconAccent::Coral
        }
        "ink.ruler" | "ink.protractor" | "ink.compass" | "ink.straighten" | "ink.symmetry"
        | "ink.math_to_latex" => IconAccent::Teal,
        "ink.handwriting_to_text" | "ink.vectorize" => IconAccent::Emerald,

        // Notebooks
        "notebook.new" | "notebook.insert_page" | "notebook.export_pdf" => IconAccent::Emerald,
        "notebook.planner" | "notebook.quick_note" => IconAccent::Amber,
        "notebook.template_packs" | "notebook.insert_image" => IconAccent::Rose,
        "notebook.versions" => IconAccent::Indigo,
        "notebook.expand_margins" | "notebook.infinite" | "notebook.markdown" => IconAccent::Teal,
        "notebook.text_block" | "notebook.links" => IconAccent::Blue,
        "notebook.sections" | "notebook.condense_slides" => IconAccent::Violet,
        "notebook.audio" | "notebook.audio_transcript" => IconAccent::Coral,

        // Study tools
        "study.flashcard" | "study.vocabulary" | "study.import_anki" => IconAccent::Emerald,
        "study.daily_review" | "study.highlight_summary" => IconAccent::Amber,
        "study.cloze" | "study.dictionary" | "study.export" | "study.export_anki" => {
            IconAccent::Blue
        }
        "study.occlusion" | "study.translate_selection" => IconAccent::Violet,
        "study.language_learning" | "study.read_aloud" => IconAccent::Teal,
        "study.assignments" | "study.exam_mode" => IconAccent::Coral,
        "study.statistics" => IconAccent::Indigo,
        "study.excerpt_board" => IconAccent::Rose,

        // Presentation tools
        "present.classroom" => IconAccent::Emerald,
        "present.presenter_view" => IconAccent::Blue,
        "present.curtain" => IconAccent::Violet,
        "present.whiteboard" => IconAccent::Teal,
        "present.fading_ink" => IconAccent::Rose,
        "present.blank_black" | "present.blank_white" => IconAccent::Indigo,
        "present.magnifier" | "present.spotlight" => IconAccent::Amber,
        "present.laser" => IconAccent::Coral,

        // Markdown workspace
        "markdown.mode.read" | "markdown.format.heading" | "markdown.format.link" => {
            IconAccent::Blue
        }
        "markdown.mode.split" | "markdown.format.code" | "markdown.format.code_block" => {
            IconAccent::Violet
        }
        "markdown.mode.edit" | "markdown.format.list" | "markdown.save" | "markdown.save_as" => {
            IconAccent::Emerald
        }
        "markdown.font_decrease"
        | "markdown.font_increase"
        | "markdown.format.bold"
        | "markdown.format.italic" => IconAccent::Indigo,
        "markdown.format.quote" | "markdown.reload" => IconAccent::Amber,
        "markdown.format.math" => IconAccent::Teal,
        "markdown.format.table" => IconAccent::Rose,
        "markdown.export_pdf" => IconAccent::Coral,

        _ => return None,
    };
    Some(accent)
}

/// Resolves the semantic jewel color for any toolbar item ID (including future/custom prefixes).
#[must_use]
pub(crate) fn semantic_toolbar_icon_color(item_id: &str, state: IconColorState) -> AdaptiveColor {
    let accent = explicit_toolbar_icon_accent(item_id).unwrap_or_else(|| {
        if item_id.starts_with("find.") || item_id.starts_with("markup.") {
            IconAccent::Amber
        } else if item_id.starts_with("library.")
            || item_id.starts_with("study.")
            || item_id.starts_with("notebook.")
        {
            IconAccent::Emerald
        } else if item_id.starts_with("ai.")
            || item_id.starts_with("annotate.")
            || item_id.starts_with("ink.")
        {
            IconAccent::Violet
        } else if item_id.starts_with("present.") {
            IconAccent::Coral
        } else if item_id.starts_with("markdown.") || item_id.starts_with("outline.") {
            IconAccent::Teal
        } else if item_id.starts_with("tools.") {
            IconAccent::Rose
        } else {
            IconAccent::Blue
        }
    });
    accent.adaptive(state)
}

/// Resolves the semantic jewel color for a shell chrome icon (`SidebarLeft`, left rail, theme toggle).
#[must_use]
pub(crate) fn semantic_shell_icon_color(
    icon: crate::shell::app_menu::ShellIcon,
    state: IconColorState,
) -> AdaptiveColor {
    use crate::shell::app_menu::ShellIcon;
    let accent = match icon {
        ShellIcon::SidebarLeft
        | ShellIcon::SidebarRight
        | ShellIcon::SidebarLeftClassic
        | ShellIcon::SidebarRightClassic
        | ShellIcon::RailPages => IconAccent::Blue,
        ShellIcon::RailBookmarks
        | ShellIcon::BookmarkFilled
        | ShellIcon::CloseX
        | ShellIcon::Trash => IconAccent::Coral,
        ShellIcon::RailLibrary => IconAccent::Emerald,
        ShellIcon::RailAnnotations | ShellIcon::ThemeMoon => IconAccent::Violet,
        ShellIcon::RailFavorites | ShellIcon::ThemeSun => IconAccent::Amber,
        ShellIcon::RailOutline | ShellIcon::RailSearch | ShellIcon::RailUpdate => IconAccent::Teal,
        ShellIcon::RailSettings => IconAccent::Indigo,
    };
    accent.adaptive(state)
}

/// Reads the persisted toolbar icon pack (`Default` if unset) and keeps [`active_icon_pack`] synced.
pub(crate) fn active_pack(live: Live) -> IconPack {
    live.read(sync_pack_from_settings)
}

/// Persists `pack` to `settings.toml` (omits the key when set to `Default`) and updates
/// [`active_icon_pack`] immediately so reactive shell rails repaint with the new pack.
pub(crate) fn set_pack(live: Live, pack: IconPack) {
    sync_active_icon_pack(pack);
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

/// Reads the persisted toolbar icon size in points (`14.0..=36.0`, default `24.0`).
pub(crate) fn toolbar_icon_size(live: Live) -> f32 {
    let raw = live.read(|s| {
        let _ = sync_pack_from_settings(s);
        s.number(TOOLBAR_ICON_SIZE_PX)
    });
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

/// Reads the persisted sidebar icon size in points (`14.0..=36.0`, default `24.0`).
pub(crate) fn sidebar_icon_size(live: Live) -> f32 {
    let raw = live.read(|s| {
        let _ = sync_pack_from_settings(s);
        s.number(SIDEBAR_ICON_SIZE_PX)
    });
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

/// Returns the lazily cached `data:image/svg+xml;base64,...` URI for `(pack, item_id)` in classic SVG packs.
pub(crate) fn svg_data_uri(pack: IconPack, item_id: &str) -> Option<String> {
    if pack.kubai_style().is_some() {
        return None;
    }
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

/// Returns whether `pack` provides a toolbar icon for `item_id`.
#[must_use]
pub(crate) fn has_toolbar_icon(pack: IconPack, item_id: &str) -> bool {
    if pack.kubai_style().is_some() {
        crate::kubai_icons::has_toolbar_icon(item_id)
    } else {
        data::lookup(pack.index(), item_id).is_some()
    }
}

/// Renders a crisp, theme-tinted toolbar icon for `(pack, item_id)` at `size` px.
pub(crate) fn toolbar_icon(
    pack: IconPack,
    item_id: &str,
    size: f32,
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> Option<AnyElement> {
    if let Some(style) = pack.kubai_style() {
        return crate::kubai_icons::kubai_toolbar_icon(style, item_id, size, color);
    }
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
    fn all_packs_cover_every_toolbar_item_with_valid_icons() {
        assert_eq!(data::ALL_IDS.len(), 186);
        assert_eq!(IconPack::ALL.len(), 11);
        let svg_packs: Vec<IconPack> = IconPack::ALL
            .into_iter()
            .filter(|pack| pack.kubai_style().is_none())
            .collect();
        let kubai_packs: Vec<IconPack> = IconPack::ALL
            .into_iter()
            .filter(|pack| pack.kubai_style().is_some())
            .collect();
        assert_eq!(svg_packs.len(), 8);
        assert_eq!(kubai_packs.len(), 3);

        for pack in svg_packs {
            for &id in data::ALL_IDS {
                assert!(
                    has_toolbar_icon(pack, id),
                    "pack {pack:?} missing icon for {id}"
                );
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

        for &id in data::ALL_IDS {
            for pack in &kubai_packs {
                assert!(
                    has_toolbar_icon(*pack, id),
                    "Kubai pack {pack:?} missing icon for {id}"
                );
            }
            crate::kubai_icons::assert_toolbar_icon_renders(id);
        }
    }

    #[test]
    fn pack_and_style_ids_round_trip() {
        assert_eq!(IconPack::default(), IconPack::Default);
        for (expected_idx, pack) in IconPack::ALL.into_iter().enumerate() {
            assert_eq!(pack.index(), expected_idx);
            assert_eq!(IconPack::from_index(expected_idx as u8), pack);
            assert_eq!(IconPack::from_id(pack.id()), Some(pack));
        }
        assert_eq!(IconPack::from_id("A"), Some(IconPack::Default));
        assert_eq!(IconPack::from_id("f"), Some(IconPack::Modern));
        assert_eq!(
            IconPack::from_id("minimal_line"),
            Some(IconPack::MinimalLine)
        );
        assert_eq!(
            IconPack::from_id("minimal_filled"),
            Some(IconPack::MinimalFilled)
        );
        assert_eq!(IconPack::from_id("kubai"), Some(IconPack::KubaiLayered));
        assert_eq!(
            IconPack::from_id("kubai-layered"),
            Some(IconPack::KubaiLayered)
        );
        assert_eq!(
            IconPack::from_id("kubai-duotone"),
            Some(IconPack::KubaiDuotone)
        );
        assert_eq!(IconPack::from_id("kubai-line"), Some(IconPack::KubaiLine));
        assert_eq!(
            IconPack::KubaiLayered.kubai_style(),
            Some(KubaiStyle::Layered)
        );
        assert_eq!(
            IconPack::KubaiDuotone.kubai_style(),
            Some(KubaiStyle::Duotone)
        );
        assert_eq!(IconPack::KubaiLine.kubai_style(), Some(KubaiStyle::Line));
        assert_eq!(IconPack::Default.kubai_style(), None);
        assert_eq!(IconPack::from_index(255), IconPack::Default);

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

    #[test]
    fn icon_color_mode_ids_round_trip_and_default_to_monochrome() {
        assert_eq!(IconColorMode::default(), IconColorMode::Monochrome);
        assert!(!IconColorMode::Monochrome.is_luminous());
        assert!(IconColorMode::Luminous.is_luminous());
        for mode in IconColorMode::ALL {
            assert_eq!(IconColorMode::from_id(mode.id()), Some(mode));
        }
        assert_eq!(
            IconColorMode::from_id("mono"),
            Some(IconColorMode::Monochrome)
        );
        assert_eq!(
            IconColorMode::from_id("colored"),
            Some(IconColorMode::Luminous)
        );
        assert_eq!(IconColorMode::from_id("unknown"), None);
    }

    #[test]
    fn semantic_toolbar_colors_cover_every_canonical_id_with_saturated_accents() {
        let mut used_accents = std::collections::HashSet::new();
        for &id in data::ALL_IDS {
            let accent = explicit_toolbar_icon_accent(id)
                .unwrap_or_else(|| panic!("missing explicit jewel accent for toolbar ID {id}"));
            used_accents.insert(accent);

            let normal = semantic_toolbar_icon_color(id, IconColorState::Normal);
            assert!(
                normal.light.s >= 0.25 && normal.dark.s >= 0.25,
                "expected saturated jewel color for {id}: light={:?}, dark={:?}",
                normal.light,
                normal.dark
            );
            assert!(
                (normal.light.a - 1.0).abs() < f32::EPSILON
                    && (normal.dark.a - 1.0).abs() < f32::EPSILON,
                "normal state should be fully opaque for {id}"
            );

            let subtle = semantic_toolbar_icon_color(id, IconColorState::Subtle);
            assert!(
                subtle.light.a < normal.light.a && subtle.dark.a < normal.dark.a,
                "subtle state should soften opacity for {id}"
            );

            let disabled = semantic_toolbar_icon_color(id, IconColorState::Disabled);
            assert!(
                disabled.light.a < 0.45 && disabled.dark.a < 0.45,
                "disabled state should clearly dim opacity for {id}"
            );
        }
        assert_eq!(
            used_accents.len(),
            IconAccent::ALL.len(),
            "all eight jewel accents should be represented across the 186 toolbar IDs"
        );
    }

    #[test]
    fn semantic_shell_icon_colors_cover_all_shell_icons() {
        use crate::shell::app_menu::ShellIcon;
        let all_icons = [
            ShellIcon::SidebarLeft,
            ShellIcon::SidebarRight,
            ShellIcon::SidebarLeftClassic,
            ShellIcon::SidebarRightClassic,
            ShellIcon::RailPages,
            ShellIcon::RailOutline,
            ShellIcon::RailBookmarks,
            ShellIcon::BookmarkFilled,
            ShellIcon::RailFavorites,
            ShellIcon::RailAnnotations,
            ShellIcon::RailSearch,
            ShellIcon::RailLibrary,
            ShellIcon::RailUpdate,
            ShellIcon::RailSettings,
            ShellIcon::CloseX,
            ShellIcon::Trash,
            ShellIcon::ThemeSun,
            ShellIcon::ThemeMoon,
        ];
        for icon in all_icons {
            let color = semantic_shell_icon_color(icon, IconColorState::Normal);
            assert!(
                color.light.s >= 0.25 && color.dark.s >= 0.25,
                "expected saturated jewel color for shell icon {icon:?}"
            );
        }
    }
}
