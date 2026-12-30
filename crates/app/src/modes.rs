//! Modes and toolbars (plan K.18, §10.2), the view: the mode bar under the title bar (the mode switcher, then the
//! mode's toolbar), the customize dialog (reorder by dragging or with the arrow buttons, add, remove, reset), and
//! presets saved to and read from JSON files. The model is `ecclesia_features::modes`.
//!
//! The mode and any toolbar the reader changed live in `settings.toml` (`mode`, `toolbar_<mode>`); a toolbar left as it
//! came is not written, so a later version's defaults reach it. A mode is offered in the switcher once its toolbar has
//! a tool: Write and Study come with their tags' tools (H.*, S.*), or when the reader puts commands on them.

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;

use ecclesia_features::modes::{Item, Mode, Preset, PresetError, Toolbar, after_pen_contact};
use nsh_base::{
    MenuItemElement, button, input, menu, menu_item, menu_separator, resizable_panel, theme,
    toggle, toggle_group, toolbar, toolbar_separator, v_resizable,
};
use nsh_core::element::AdaptiveColor;
use nsh_core::element::desktop::{WindowRef, current_window};
use nsh_core::prelude::*;

use crate::commands::{self, COMMANDS, CommandId, MarkdownCommand};
use crate::find::FindAction;
use crate::links::{Tone, dialog_button};
use crate::list_dialog::{
    DialogPlacement, card, resizable_anchored_dialog, use_native_dialog_window,
};
use crate::pro_tool_icons::{ProToolIconPack, ProToolId};
use crate::settings::{self, Live};
use crate::shell::app_menu::{ShellIcon, SidebarIconStyle, shell_icon};
use crate::toolbar_icons::{
    DEFAULT_TOOLBAR_ICON_SIZE_PX, IconAccent, IconColorMode, IconColorState, IconPack,
    MAX_TOOLBAR_ICON_SIZE_PX, MIN_TOOLBAR_ICON_SIZE_PX, ToolbarDisplayStyle, active_color_mode,
    active_display_style, active_pack, mode_icon_key, semantic_shell_icon_color,
    semantic_toolbar_icon_color, set_color_mode, set_display_style, set_pack,
    set_toolbar_icon_size, toolbar_icon, toolbar_icon_size, with_tooltip,
};

/// `mode` in `settings.toml`: the mode the window is in (absent: Read).
pub(crate) const MODE_KEY: &str = "mode";
/// `pen_switches_to_write`: a pen touching a page switches to Write mode (default on).
pub(crate) const PEN_TO_WRITE: &str = "pen_switches_to_write";

/// The settings flag for "finger draws" (H.8): a finger that is not a resting hand draws ink rather than panning.
pub(crate) const FINGER_DRAWS: &str = "finger_draws";
/// The height of a row in the customize dialog's list: dragging a row moves it one place per row height.
const ROW_HEIGHT: f32 = 36.0;

/// Window width (in points) below which the `All Tools` bar button collapses to a crisp icon-only
/// button (preserving its tooltip and accessibility label) so more active-mode tools stay visible.
const COMPACT_ALL_TOOLS_WIDTH_PX: f32 = 860.0;

/// Minimum window width (in points) at which all mode tools render inline directly with no
/// overflow menu (preserving wide-screen and `2800 px` headless toolbar layouts).
const WIDE_INLINE_TOOLS_WIDTH_PX: f32 = 2400.0;

/// Horizontal gap between adjacent items inside the mode tools strip (`gap_1()` = 4 pt).
const TOOL_ITEM_GAP_PX: f32 = 4.0;

/// Horizontal footprint of a toolbar separator (`w(1)` + `mx_1()`).
const RULE_WIDTH_PX: f32 = 9.0;

/// Safety margin subtracted from measured host width so DPI rounding never clips the last button.
const OVERFLOW_SAFETY_PX: f32 = 4.0;

/// Monochrome horizontal three-dots SVG for the `"More"` toolbar overflow menu trigger.
const DOTS_THREE_SVG: &[u8] = include_bytes!("../assets/icons/dots-three.svg");

/// Monochrome expand-width SVG for the `"markdown.display_width"` toolbar command.
const MD_DISPLAY_WIDTH_SVG: &[u8] = include_bytes!("../assets/icons/md-display-width.svg");

/// Default logical content size for the standalone resizable Customize toolbar dialog.
const CUSTOMIZE_DIALOG_DEFAULT_SIZE: (f32, f32) = (640.0, 780.0);

/// Minimum logical content size for the standalone resizable Customize toolbar dialog.
const CUSTOMIZE_DIALOG_MIN_SIZE: (f32, f32) = (480.0, 540.0);

/// Concrete overlay card size used for the Customize toolbar dialog in headless / non-desktop runs.
const CUSTOMIZE_DIALOG_FALLBACK_SIZE: (f32, f32) = (580.0, 680.0);

/// Minimum height of the top `"On the <Mode> toolbar"` panel inside the Customize dialog split.
const CUSTOMIZE_TOP_PANEL_MIN_HEIGHT: f32 = 110.0;

/// Minimum height of the bottom `"Add a tool"` panel inside the Customize dialog split.
const CUSTOMIZE_BOTTOM_PANEL_MIN_HEIGHT: f32 = 130.0;

/// Minimum height of the resizable vertical split hosting both Customize dialog lists.
const CUSTOMIZE_SPLIT_MIN_HEIGHT: f32 = 220.0;

/// Cached base64 SVG data URI for the `"More"` toolbar overflow trigger icon.
#[must_use]
fn dots_more_icon_src() -> String {
    use base64::Engine as _;

    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(DOTS_THREE_SVG)
            )
        })
        .clone()
}

/// Cached base64 SVG data URI for the `"markdown.display_width"` toolbar icon.
#[must_use]
fn md_display_width_icon_src() -> String {
    use base64::Engine as _;

    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(MD_DISPLAY_WIDTH_SVG)
            )
        })
        .clone()
}

/// Returns whether a toolbar icon exists for `(pack, name)` in the pack atlas, Kubai packs, or local overrides.
#[must_use]
fn has_mode_toolbar_icon(pack: IconPack, name: &str) -> bool {
    crate::toolbar_icons::has_toolbar_icon(pack, name) || name == "markdown.display_width"
}

/// Renders the toolbar icon for `(pack, name)` at `size` px, checking the pack atlas first and
/// falling back to locally embedded command icons such as `"markdown.display_width"`.
fn mode_toolbar_icon(
    pack: IconPack,
    name: &str,
    size: f32,
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> Option<AnyElement> {
    if let Some(el) = toolbar_icon(pack, name, size, color) {
        return Some(el);
    }
    if name == "markdown.display_width" {
        return Some(
            image(md_display_width_icon_src())
                .w(px(size))
                .h(px(size))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
                .tint_color(color)
                .accessibility_elements_hidden(true)
                .into_element(),
        );
    }
    None
}

/// Visual density of the mode bar's `All Tools` button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllToolsDensity {
    /// Icon alongside the `"All Tools"` label (`>= 860 px` windows).
    IconAndLabel,
    /// Compact icon-only square button with tooltip and accessibility label (`< 860 px` windows).
    IconOnly,
}

/// Whether mode tools should render every item inline or partition overflow into a `"More"` menu.
#[derive(Debug, Clone, Copy, PartialEq)]
enum OverflowPolicy {
    /// Render all commands inline with no overflow button (wide `>= 2400 px` viewports).
    InlineAll,
    /// Partition into whole fitting tools plus a `"More"` menu using the measured host width.
    FitMeasured(Signal<f32>),
}

/// One atomic visual unit in a toolbar strip for overflow layout calculation.
#[derive(Debug, Clone, PartialEq)]
struct MeasuredUnit {
    /// Index range inside `toolbar.items()`.
    range: Range<usize>,
    /// Whether this unit is a visual separator rather than a command or control cluster.
    is_separator: bool,
    /// Conservative rendered width of this unit in logical points.
    width_px: f32,
}

/// Partition point returned by [`compute_visible_prefix`]: leading inline slice end and overflow
/// start inside `toolbar.items()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ToolbarPartition {
    /// Exclusive end index in `toolbar.items()` rendered inline (trailing separators trimmed).
    inline_end: usize,
    /// Start index in `toolbar.items()` placed in the `"More"` overflow menu (`== items.len()`
    /// when all commands fit inline).
    overflow_start: usize,
}

/// Reactive logical width of `win` in points, preferring desktop content bounds and falling back
/// to the ambient viewport size (used in headless tests) or a generous wide fallback before layout.
#[must_use]
fn effective_window_width(win: &WindowRef) -> f32 {
    if let Some(w) = win
        .state()
        .map(|s| {
            if s.content_bounds.size.width.0 > 1.0 {
                s.content_bounds.size.width.0
            } else {
                s.bounds.size.width.0
            }
        })
        .filter(|w| w.is_finite() && *w > 1.0)
    {
        return w;
    }
    let surface_w = window().width.0;
    if surface_w.is_finite() && surface_w > 1.0 {
        return surface_w;
    }
    WIDE_INLINE_TOOLS_WIDTH_PX + 400.0
}

fn toolbar_key(mode: Mode) -> String {
    format!("toolbar_{}", mode.id())
}

/// Each mode's toolbar as it comes: only that mode's tools, and only the ones built so far.
fn default_words(mode: Mode) -> &'static [&'static str] {
    match mode {
        Mode::Read => &[
            "view.zoom_out",
            "view.zoom_in",
            "view.fit_width",
            "view.fit_page",
            "|",
            "view.layout_single",
            "view.layout_facing",
            "view.toggle_continuous",
            "|",
            "find.open",
            "library.open",
            "view.reflow_mode",
            "view.bionic_reading",
            "view.reading_theme",
            "tools.snapshot",
            "tools.visual_search",
            "document.attachments",
            "tools.ocr",
            "|",
            "ai.panel",
            "forms.fill",
            "document.signatures",
            "document.page_organizer",
            "view.cad_mode",
            "document.compare",
            "document.extract_tables",
            "document.print_production",
            "document.camera_scan",
            "library.knowledge_graph",
            "workspace.sync_share",
            "view.full_screen",
        ],
        Mode::Annotate => &[
            "markup.highlight",
            "annotate.block_select",
            "markup.underline",
            "markup.squiggly",
            "markup.strikeout",
            "markup.replace",
            "markup.insert",
            "annotate.note",
            "annotate.sticky",
            "annotate.text_box",
            "annotate.typewriter",
            "annotate.callout",
            "annotate.line",
            "annotate.arrow",
            "annotate.rectangle",
            "annotate.ellipse",
            "annotate.polygon",
            "annotate.polyline",
            "annotate.cloud",
            "annotate.regular_polygon",
            "annotate.star",
            "annotate.stamp",
            "annotate.colors",
            "annotate.margin_notes",
            "annotate.list",
            "annotate.transfer",
            "annotate.import",
            "annotate.export",
            "annotate.report",
            "annotate.history",
            "annotate.flatten",
            "annotate.measure",
            "annotate.grading",
            "|",
            "document.redact",
            "document.edit_content",
            "document.bates_headers",
            "document.security",
            "file.export_convert",
            "|",
            "annotate.cut",
            "annotate.paste",
            "annotate.delete",
            "|",
            "bookmark.add",
            "outline.add",
            "outline.generate",
            "outline.import_export",
            "|",
            "edit.undo",
            "edit.redo",
        ],
        // The pens are the favourites bar before these (H.7); the pen kinds stay in the palette and on keys 1 to 7.
        Mode::Write => &[
            "ink.eraser_stroke",
            "ink.eraser_area",
            "ink.eraser_highlighter",
            "ink.lasso",
            "ink.tape",
            "ink.ruler",
            "ink.protractor",
            "ink.compass",
            "ink.zoom_pad",
            "|",
            "ink.straighten",
            "ink.beautify",
            "ink.pattern_brush",
            "ink.symmetry",
            "ink.handwriting_search",
            "ink.handwriting_to_text",
            "ink.math_to_latex",
            "ink.restyle",
            "ink.fill",
            "ink.eyedropper",
            "ink.palettes",
            "ink.replay",
            "ink.vectorize",
            "|",
            "notebook.new",
            "notebook.planner",
            "notebook.template_packs",
            "notebook.versions",
            "notebook.insert_page",
            "notebook.expand_margins",
            "notebook.infinite",
            "notebook.text_block",
            "notebook.insert_image",
            "notebook.sections",
            "notebook.links",
            "notebook.quick_note",
            "notebook.markdown",
            "notebook.audio",
            "notebook.audio_transcript",
            "notebook.condense_slides",
            "notebook.export_pdf",
            "|",
            "edit.undo",
            "edit.redo",
        ],
        Mode::Study => &[
            "study.flashcard",
            "study.occlusion",
            "study.cloze",
            "study.daily_review",
            "|",
            "study.dictionary",
            "study.vocabulary",
            "study.language_learning",
            "study.translate_selection",
            "study.highlight_summary",
            "study.assignments",
            "study.read_aloud",
            "|",
            "study.exam_mode",
            "ai.quiz",
            "ai.study_materials",
            "ai.extract",
            "study.excerpt_board",
            "study.export",
            "study.import_anki",
            "study.export_anki",
            "study.statistics",
        ],
        Mode::Present => &[
            "view.full_screen",
            "|",
            "go.first_page",
            "go.screen_up",
            "go.screen_down",
            "go.last_page",
            "|",
            "present.laser",
            "present.spotlight",
            "present.magnifier",
            "present.blank_black",
            "present.blank_white",
            "present.fading_ink",
            "present.whiteboard",
            "present.curtain",
            "present.presenter_view",
            "tools.screencast",
            "|",
            "view.reading_ruler",
            "view.auto_scroll",
        ],
        Mode::Markdown => &[
            "markdown.mode.read",
            "markdown.mode.split",
            "markdown.mode.edit",
            "|",
            "markdown.font_decrease",
            "markdown.font_increase",
            "markdown.display_width",
            "|",
            "markdown.format.bold",
            "markdown.format.italic",
            "markdown.format.heading",
            "markdown.format.code",
            "markdown.format.code_block",
            "markdown.format.list",
            "markdown.format.quote",
            "markdown.format.math",
            "markdown.format.link",
            "markdown.format.table",
            "|",
            "markdown.save",
            "markdown.save_as",
            "markdown.reload",
            "markdown.export_pdf",
        ],
    }
}

/// Whether a command named `name` exists, so it may stand on a toolbar.
fn known(name: &str) -> bool {
    commands::find(name).is_some()
}

/// `mode`'s toolbar as it comes.
pub(crate) fn default_toolbar(mode: Mode) -> Toolbar {
    Toolbar::from_words(default_words(mode).iter().copied(), known)
}

/// `mode`'s name in the reader's language.
pub(crate) fn mode_name(mode: Mode) -> String {
    t!(match mode {
        Mode::Read => "mode.read",
        Mode::Annotate => "mode.annotate",
        Mode::Write => "mode.write",
        Mode::Study => "mode.study",
        Mode::Present => "mode.present",
        Mode::Markdown => "mode.markdown",
    })
}

/// `mode`'s accent (`mode-<id>` in the theme, plan §10.2).
pub(crate) fn accent(mode: Mode) -> AdaptiveColor {
    let theme = theme();
    theme
        .color(&format!("mode-{}", mode.id()))
        .unwrap_or(theme.primary)
}

/// Text and marks drawn on `mode`'s accent.
fn on_accent(mode: Mode) -> AdaptiveColor {
    let theme = theme();
    theme
        .color(&format!("mode-{}-foreground", mode.id()))
        .unwrap_or(theme.primary_foreground)
}

/// A row being dragged in the customize dialog: where it was, where the pointer went down, where it would land.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    from: usize,
    start_y: f32,
    to: usize,
}

/// The window's mode and toolbars, and the customize dialog's state.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Modes {
    live: Live,
    /// The mode the customize dialog edits, while it is open.
    editing: Signal<Option<Mode>>,
    /// The dialog's last word on an export or import.
    notice: Signal<Option<String>>,
    drag: Signal<Option<Drag>>,
}

impl Modes {
    pub(crate) fn new(live: Live) -> Self {
        Self {
            live,
            editing: signal(None),
            notice: signal(None),
            drag: signal(None),
        }
    }

    /// The mode the window is in.
    pub(crate) fn current(self) -> Mode {
        self.live
            .read(|s| s.text(MODE_KEY).and_then(Mode::from_id))
            .unwrap_or_default()
    }

    /// How toolbar items render (`IconsOnly`, `IconsAndText`, `TextOnly`).
    pub(crate) fn display_style(self) -> ToolbarDisplayStyle {
        active_display_style(self.live)
    }

    /// Which of the 11 icon packs the toolbar and shell render.
    pub(crate) fn icon_pack(self) -> IconPack {
        active_pack(self.live)
    }

    /// Persisted toolbar icon glyph size in points (`14..=32`, default `18`).
    pub(crate) fn icon_size(self) -> f32 {
        toolbar_icon_size(self.live)
    }

    /// Whether toolbar and sidebar icons render monochrome or in semantic jewel colors.
    pub(crate) fn icon_color_mode(self) -> IconColorMode {
        active_color_mode(self.live)
    }

    /// Visual style for the top-left and top-right sidebar toggle icons.
    pub(crate) fn sidebar_icon_style(self) -> SidebarIconStyle {
        SidebarIconStyle::from_live(self.live)
    }

    /// `mode`'s toolbar: the reader's, else as it comes.
    pub(crate) fn toolbar(self, mode: Mode) -> Toolbar {
        self.live
            .read(|s| {
                s.text(&toolbar_key(mode))
                    .map(|text| Toolbar::parse(text, known))
            })
            .unwrap_or_else(|| default_toolbar(mode))
    }

    fn set_toolbar(self, mode: Mode, toolbar: &Toolbar) {
        let text = (*toolbar != default_toolbar(mode)).then(|| toolbar.to_text());
        self.live
            .change(|s| s.set_text(&toolbar_key(mode), text.as_deref()));
    }

    fn edit(self, mode: Mode, change: impl FnOnce(&mut Toolbar)) {
        let mut toolbar = untracked(|| self.toolbar(mode));
        change(&mut toolbar);
        self.set_toolbar(mode, &toolbar);
    }

    /// Whether the switcher offers `mode`: Read always, the current mode, and any whose toolbar has a tool.
    pub(crate) fn offered(self, mode: Mode) -> bool {
        mode == Mode::Read || mode == self.current() || !self.toolbar(mode).is_empty()
    }

    /// Switches to `mode`.
    pub(crate) fn set(self, mode: Mode) {
        self.live
            .change(|s| s.set_text(MODE_KEY, (mode != Mode::Read).then_some(mode.id())));
    }

    /// Switches to the next offered mode (`back`: the previous one).
    /// When `include_markdown` is `false`, `Mode::Markdown` is skipped during keyboard cycling.
    pub(crate) fn step(self, back: bool, include_markdown: bool) {
        untracked(|| {
            let next = self.current().step(back, |mode| {
                self.offered(mode) && (include_markdown || mode != Mode::Markdown)
            });
            self.set(next);
        });
    }

    /// A pen touched a page: Write mode, when the setting allows and Write has tools.
    pub(crate) fn pen_contact(self) {
        untracked(|| {
            let allowed = self.live.read(|s| s.flag(PEN_TO_WRITE).unwrap_or(true));
            let current = self.current();
            let next = after_pen_contact(current, allowed, self.offered(Mode::Write));
            if next != current {
                self.set(next);
            }
        });
    }

    /// Opens the customize dialog on the current mode's toolbar.
    pub(crate) fn customize(self) {
        self.notice.set(None);
        self.editing.set(Some(untracked(|| self.current())));
    }

    /// Whether the customize dialog is open.
    pub(crate) fn is_customizing(self) -> bool {
        self.editing.with(Option::is_some)
    }

    fn close(self) {
        self.drag.set(None);
        self.editing.set(None);
    }

    /// Asks where to save every mode's toolbar, and saves them there as a preset. The dialog opens to say how it
    /// went.
    pub(crate) fn export(self) {
        self.customize();
        let preset = Preset {
            toolbars: untracked(|| {
                Mode::ALL
                    .into_iter()
                    .map(|mode| (mode, self.toolbar(mode)))
                    .collect()
            }),
            unknown: 0,
        };
        let json = preset.to_json();
        let answer = file_dialog()
            .file_name(t!("toolbar.file_name"))
            .filter(FileFilter::new(t!("toolbar.filter"), ["json"]))
            .save_file();
        spawn(async move {
            let notice = match answer.await {
                Ok(Some(path)) => match settings::write_atomically(&path, &json) {
                    Ok(()) => t!("toolbar.exported", name = file_name(&path)),
                    Err(err) => {
                        log::warn!("toolbar export: {err}");
                        t!("toolbar.export_failed", name = file_name(&path))
                    }
                },
                Ok(None) => return,
                Err(err) => {
                    log::warn!("toolbar export: the dialog failed: {err}");
                    t!("toolbar.dialog_failed")
                }
            };
            self.notice.set(Some(notice));
        });
    }

    /// Asks for a preset file and takes the toolbars it has; modes it doesn't name keep theirs.
    pub(crate) fn import(self) {
        self.customize();
        let answer = file_dialog()
            .filter(FileFilter::new(t!("toolbar.filter"), ["json"]))
            .open_file();
        spawn(async move {
            let path = match answer.await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(err) => {
                    log::warn!("toolbar import: the dialog failed: {err}");
                    self.notice.set(Some(t!("toolbar.dialog_failed")));
                    return;
                }
            };
            let notice = match std::fs::read_to_string(&path) {
                Ok(json) => match Preset::from_json(&json, known) {
                    Ok(preset) => {
                        for (mode, toolbar) in &preset.toolbars {
                            self.set_toolbar(*mode, toolbar);
                        }
                        imported(&preset, &path)
                    }
                    Err(err) => refused(&err, &path),
                },
                Err(err) => {
                    log::warn!("toolbar import: {err}");
                    t!("toolbar.unreadable", name = file_name(&path))
                }
            };
            self.notice.set(Some(notice));
        });
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What the dialog says after `preset` came in from `path`.
fn imported(preset: &Preset, path: &Path) -> String {
    let modes = preset
        .toolbars
        .iter()
        .map(|(mode, _)| mode_name(*mode))
        .collect::<Vec<_>>()
        .join(", ");
    match preset.unknown {
        0 => t!("toolbar.imported", name = file_name(path), modes = modes),
        unknown => t!(
            "toolbar.imported_some",
            name = file_name(path),
            modes = modes,
            count = unknown
        ),
    }
}

/// What the dialog says when `path` is no preset this version reads.
fn refused(err: &PresetError, path: &Path) -> String {
    let name = file_name(path);
    match err {
        PresetError::NotJson | PresetError::NotPreset => t!("toolbar.not_preset", name = name),
        PresetError::Newer(_) => t!("toolbar.newer", name = name),
    }
}

/// The mode bar: the top-left sidebar toggle, the mode switcher and the mode's toolbar, one stop of Tab whose arrows
/// move along it, the customize button, and the top-right sidebar toggle. Its bottom edge and the chosen mode take the
/// mode's accent. `has_document` dims the tools that need one; `hidden` hides the bar (full screen); `sidebars` holds
/// `(left_rail_visible, right_open)`; `on` says which of the tools that choose one of several (the pens) is chosen.
/// Live zoom display and inline custom-zoom editor rendered between `view.zoom_out` and `view.zoom_in`.
#[derive(Clone, Copy)]
pub(crate) struct ZoomControl<F, G> {
    pub(crate) percent: F,
    pub(crate) set_percent: G,
    pub(crate) editing: Signal<bool>,
}

/// Bottom accent border thickness of the mode toolbar in logical pixels (`0.7 pt` at 96 DPI).
const MODE_BAR_BORDER_PX: f32 = 0.7 * (96.0 / 72.0);
/// Corner radius for compact mode toolbar buttons and toggles.
const TOOLBAR_BUTTON_RADIUS_PX: f32 = 5.0;

/// Total mode bar height (including the `0.7 pt` bottom accent line), trimming top and bottom
/// breathing room above and below icons by ~75% while preserving a crisp hairline around selected
/// pills.
#[must_use]
fn mode_bar_height_px(icon_px: f32) -> f32 {
    (icon_px + 5.0 + MODE_BAR_BORDER_PX).max(22.0)
}

/// Shared height of toolbar buttons and toggles (`1.75 px` top/bottom inset = 65% tighter than
/// the previous `5.0 px` inset).
#[must_use]
fn toolbar_button_height_px(icon_px: f32) -> f32 {
    (icon_px + 3.5).max(18.0)
}

/// Shared width of square icon-only toolbar buttons (`1.75 px` left/right inset = 65% tighter).
#[must_use]
fn toolbar_icon_button_width_px(icon_px: f32) -> f32 {
    (icon_px + 3.5).max(18.0)
}

/// Width of icon-only mode switcher pills (e.g., Reading, Annotate, Write), cutting the selected
/// accent background's horizontal inset by ~67% (`2.0 px` per side instead of `6.0 px`).
#[must_use]
fn mode_toggle_width_px(icon_px: f32) -> f32 {
    (icon_px + 4.0).max(18.5)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mode_bar<F, G>(
    modes: Modes,
    has_document: impl Fn() -> bool + Copy + 'static,
    hidden: impl Fn() -> bool + Copy + 'static,
    sidebars: (Signal<bool>, Signal<bool>),
    zoom: ZoomControl<F, G>,
    on: impl Fn(CommandId) -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
    toggle_day_night: impl Fn() + Copy + 'static,
    pens: impl Fn() -> AnyElement + Copy + 'static,
    trailing: impl Fn() -> AnyElement + Copy + 'static,
) -> impl IntoElement
where
    F: Fn() -> f32 + Copy + 'static,
    G: Fn(f32) + Copy + 'static,
{
    let (left_open, right_open) = sidebars;
    let win = current_window();
    let win_for_all_tools = win.clone();
    let all_tools_density = computed(move || {
        if effective_window_width(&win_for_all_tools) < COMPACT_ALL_TOOLS_WIDTH_PX {
            AllToolsDensity::IconOnly
        } else {
            AllToolsDensity::IconAndLabel
        }
    });
    let win_for_wide = win.clone();
    let wide_inline =
        computed(move || effective_window_width(&win_for_wide) >= WIDE_INLINE_TOOLS_WIDTH_PX);
    let tools_host_width = signal(0.0_f32);
    let write_tools_width = signal(0.0_f32);

    let shown_tools = dynamic(move || {
        let mode = modes.current();
        let is_wide = wide_inline.try_get().unwrap_or(true);
        let icon_px = modes.icon_size();
        untracked(move || {
            if mode == Mode::Write {
                if is_wide {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(pens())
                        .child(rule(icon_px))
                        .child(partitioned_tools_view(
                            modes,
                            Mode::Write,
                            OverflowPolicy::InlineAll,
                            has_document,
                            zoom,
                            on,
                            run,
                        ))
                        .into_element()
                } else {
                    let more_min_w = toolbar_icon_button_width_px(icon_px);
                    view()
                        .w_full()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .overflow_hidden()
                        .child(
                            scroll()
                                .horizontal()
                                .scrollbar(false)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .child(pens()),
                        )
                        .child(view().flex_shrink_0().child(rule(icon_px)))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(more_min_w))
                                .flex_row()
                                .items_center()
                                .overflow_hidden()
                                .on_layout(move |frame: &Bounds<Points>| {
                                    let w = frame.size.width.0;
                                    if w.is_finite()
                                        && w > 1.0
                                        && untracked(|| write_tools_width.try_get())
                                            .is_some_and(|prev| (prev - w).abs() > 1.0)
                                    {
                                        let _ = write_tools_width.try_set(w);
                                    }
                                })
                                .child(partitioned_tools_view(
                                    modes,
                                    Mode::Write,
                                    OverflowPolicy::FitMeasured(write_tools_width),
                                    has_document,
                                    zoom,
                                    on,
                                    run,
                                )),
                        )
                        .into_element()
                }
            } else {
                let policy = if is_wide {
                    OverflowPolicy::InlineAll
                } else {
                    OverflowPolicy::FitMeasured(tools_host_width)
                };
                partitioned_tools_view(modes, mode, policy, has_document, zoom, on, run)
                    .into_element()
            }
        })
    });
    view()
        .w_full()
        .min_w(px(0.0))
        .h(move || px(mode_bar_height_px(modes.icon_size())))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2()
        .overflow_hidden()
        .bg(move || theme().background)
        .border_b(px(MODE_BAR_BORDER_PX))
        .border_b_color(move || accent(modes.current()))
        .style_when(hidden, |s| s.hidden())
        .child(view().flex_shrink_0().child(sidebar_toggle_button(
            modes,
            SidebarSide::Left,
            "command.toggle_sidebar",
            CommandId::ToggleSidebar,
            move || left_open.get(),
            run,
        )))
        .child(
            toolbar()
                .accessibility_label(t!("modes.toolbar"))
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .overflow_hidden()
                .child(view().flex_shrink_0().child(switcher(modes, run)))
                .child(view().flex_shrink_0().child(all_tools_bar_button(
                    modes,
                    move || {
                        all_tools_density
                            .try_get()
                            .unwrap_or(AllToolsDensity::IconAndLabel)
                    },
                    on,
                    run,
                )))
                .child(
                    view()
                        .flex_shrink_0()
                        .child(dynamic(move || rule(modes.icon_size()).into_element())),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex_row()
                        .items_center()
                        .overflow_hidden()
                        .on_layout(move |frame: &Bounds<Points>| {
                            let w = frame.size.width.0;
                            if w.is_finite()
                                && w > 1.0
                                && untracked(|| tools_host_width.try_get())
                                    .is_some_and(|prev| (prev - w).abs() > 1.0)
                            {
                                let _ = tools_host_width.try_set(w);
                            }
                        })
                        .child(shown_tools),
                ),
        )
        .child(trailing())
        .child(
            view()
                .flex_shrink_0()
                .child(day_night_button(modes, toggle_day_night)),
        )
        .child(
            view()
                .flex_shrink_0()
                .child(customize_bar_button(modes, run)),
        )
        .child(view().flex_shrink_0().child(sidebar_toggle_button(
            modes,
            SidebarSide::Right,
            "command.toggle_inspector",
            CommandId::ToggleInspector,
            move || right_open.get(),
            run,
        )))
}

/// Quick button on the mode bar that opens the unified 34-tool All Tools Hub.
fn all_tools_bar_button(
    modes: Modes,
    density: impl Fn() -> AllToolsDensity + Copy + 'static,
    on: impl Fn(CommandId) -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    dynamic(move || {
        let raw_icon_px = modes.icon_size();
        let icon_px = (raw_icon_px * 0.82).clamp(14.0, 22.0);
        let btn_h = toolbar_button_height_px(raw_icon_px);
        let btn_w = toolbar_icon_button_width_px(raw_icon_px);
        let font_px = (btn_h * 0.52).clamp(10.5, 12.0);
        let current_density = density();
        let pro_pack = ProToolIconPack::from_live(modes.live);
        let label = t!("command.all_tools");
        let tip = commands::label_with_shortcut(CommandId::AllTools);
        untracked(move || {
            let mut btn = button()
                .accessibility_label(label.clone())
                .on_press(move || run(CommandId::AllTools))
                .h(px(btn_h))
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_center()
                .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
                .border_1()
                .border_color(move || {
                    if on(CommandId::AllTools) {
                        theme().primary
                    } else {
                        theme().border
                    }
                })
                .bg(move || {
                    if on(CommandId::AllTools) {
                        theme().primary
                    } else {
                        theme().secondary
                    }
                })
                .hover(|s| s.opacity(0.9))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring));
            match current_density {
                AllToolsDensity::IconOnly => {
                    btn = btn
                        .w(px(btn_w))
                        .child(ProToolId::OrganizePages.icon_element_for(pro_pack, icon_px));
                }
                AllToolsDensity::IconAndLabel => {
                    btn = btn
                        .px(px(7.0))
                        .gap(px(5.0))
                        .child(ProToolId::OrganizePages.icon_element_for(pro_pack, icon_px))
                        .child(
                            text(label)
                                .text_size(px(font_px))
                                .font_weight(FontWeight::SEMIBOLD)
                                .whitespace_nowrap()
                                .text_color(move || {
                                    if on(CommandId::AllTools) {
                                        theme().primary_foreground
                                    } else {
                                        theme().secondary_foreground
                                    }
                                }),
                        );
                }
            }
            with_tooltip(tip, btn).into_element()
        })
    })
}

/// Single-click Day / Night appearance toggle button immediately left of the Customize toolbar button.
fn day_night_button(
    modes: Modes,
    toggle_day_night: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    dynamic(move || {
        let is_dark = dark();
        let icon_px = modes.icon_size();
        let btn_h = toolbar_button_height_px(icon_px);
        let btn_w = toolbar_icon_button_width_px(icon_px);
        let icon = if is_dark {
            ShellIcon::ThemeSun
        } else {
            ShellIcon::ThemeMoon
        };
        let label = if is_dark {
            t!("toolbar.switch_to_day")
        } else {
            t!("toolbar.switch_to_night")
        };
        untracked(move || {
            with_tooltip(
                label.clone(),
                button()
                    .accessibility_label(label)
                    .on_press(toggle_day_night)
                    .w(px(btn_w))
                    .h(px(btn_h))
                    .flex_shrink_0()
                    .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(move || theme().accent))
                    .active(|s| s.opacity(0.7))
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(shell_icon(icon, icon_px, move || {
                        if modes.icon_color_mode().is_luminous() {
                            semantic_shell_icon_color(icon, IconColorState::Normal)
                        } else {
                            theme().muted_foreground
                        }
                    })),
            )
            .into_element()
        })
    })
}

/// Which side of the mode bar a sidebar toggle button controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarSide {
    Left,
    Right,
}

impl SidebarSide {
    const fn icon(self, style: SidebarIconStyle) -> ShellIcon {
        match self {
            Self::Left => ShellIcon::sidebar_left(style),
            Self::Right => ShellIcon::sidebar_right(style),
        }
    }
}

/// Top-left / top-right sidebar toggle icon button on the mode bar.
fn sidebar_toggle_button(
    modes: Modes,
    side: SidebarSide,
    label_key: &'static str,
    command_id: CommandId,
    active: impl Fn() -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    dynamic(move || {
        let icon_px = modes.icon_size();
        let icon = side.icon(modes.sidebar_icon_style());
        let btn_h = toolbar_button_height_px(icon_px);
        let btn_w = toolbar_icon_button_width_px(icon_px);
        untracked(move || {
            with_tooltip(
                commands::label_with_shortcut(command_id),
                button()
                    .accessibility_label(t!(label_key))
                    .on_press(move || run(command_id))
                    .w(px(btn_w))
                    .h(px(btn_h))
                    .flex_shrink_0()
                    .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
                    .items_center()
                    .justify_center()
                    .style_when(active, |s| s.bg(move || theme().sidebar_accent))
                    .hover(|s| s.bg(move || theme().accent))
                    .active(|s| s.opacity(0.7))
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(shell_icon(icon, icon_px, move || {
                        if modes.icon_color_mode().is_luminous() {
                            let state = if active() {
                                IconColorState::Normal
                            } else {
                                IconColorState::Subtle
                            };
                            semantic_shell_icon_color(icon, state)
                        } else if active() {
                            theme().foreground
                        } else {
                            theme().muted_foreground
                        }
                    })),
            )
            .into_element()
        })
    })
}

/// Customize toolbar button on the right of the mode bar, adapting to the active display style, icon pack, and size.
fn customize_bar_button(
    modes: Modes,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    dynamic(move || {
        let style = modes.display_style();
        let pack = modes.icon_pack();
        let icon_px = modes.icon_size();
        let btn_h = toolbar_button_height_px(icon_px);
        let btn_w = toolbar_icon_button_width_px(icon_px);
        let glyph_px = if style.shows_text() {
            (icon_px - 2.0).max(12.0)
        } else {
            icon_px
        };
        untracked(move || {
            let spoken = commands::label_with_shortcut(CommandId::CustomizeToolbar);
            let icon = style
                .shows_icons()
                .then(|| {
                    toolbar_icon(pack, "toolbar.customize", glyph_px, move || {
                        if modes.icon_color_mode().is_luminous() {
                            semantic_toolbar_icon_color("toolbar.customize", IconColorState::Normal)
                        } else {
                            theme().muted_foreground
                        }
                    })
                })
                .flatten();
            let mut btn = button()
                .accessibility_label(spoken.clone())
                .on_press(move || run(CommandId::CustomizeToolbar))
                .h(px(btn_h))
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_center()
                .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.7))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring));
            if style.shows_text() || icon.is_none() {
                btn = btn.px_2().gap(px(5.0));
            } else {
                btn = btn.w(px(btn_w));
            }
            if let Some(el) = icon {
                btn = btn.child(el);
            }
            if style.shows_text() || !style.shows_icons() {
                btn = btn.child(
                    text(t!("toolbar.customize"))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                );
            }
            with_tooltip(spoken, btn).into_element()
        })
    })
}

/// The modes offered, as one group of toggles: the chosen one filled with its accent, the others marked by their
/// accent icon or dot.
fn switcher(modes: Modes, run: impl Fn(CommandId) + Copy + 'static) -> impl IntoElement {
    dynamic(move || {
        let style = modes.display_style();
        let pack = modes.icon_pack();
        let icon_px = modes.icon_size();
        untracked(move || {
            Mode::ALL
                .into_iter()
                .fold(
                    toggle_group().flex_row().flex_shrink_0().gap_1(),
                    |group, mode| {
                        group.child(when(
                            move || modes.offered(mode),
                            move || mode_toggle(modes, mode, style, pack, icon_px, run),
                        ))
                    },
                )
                .into_element()
        })
    })
}

fn mode_toggle(
    modes: Modes,
    mode: Mode,
    style: ToolbarDisplayStyle,
    pack: IconPack,
    icon_px: f32,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let chosen = move || modes.current() == mode;
    let label = mode_name(mode);
    let btn_h = toolbar_button_height_px(icon_px);
    let mode_w = mode_toggle_width_px(icon_px);
    let glyph_px = if style.shows_text() {
        (icon_px - 2.0).max(12.0)
    } else {
        icon_px
    };
    let icon = style
        .shows_icons()
        .then(|| {
            toolbar_icon(pack, mode_icon_key(mode), glyph_px, move || {
                if chosen() {
                    on_accent(mode)
                } else {
                    accent(mode)
                }
            })
        })
        .flatten();
    let mut btn = toggle()
        .pressed(chosen)
        .accessibility_label(label.clone())
        .on_change(move |_: &bool| run(CommandId::Mode(mode)))
        .h(px(btn_h))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
        .hover(|s| s.bg(move || theme().accent))
        .pressed_style(move |s| s.bg(move || accent(mode)))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring));
    if let Some(el) = icon {
        if style.shows_text() {
            btn = btn.px_2().gap(px(5.0)).child(el).child(
                text(move || mode_name(mode))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(move || {
                        if chosen() {
                            on_accent(mode)
                        } else {
                            theme().foreground
                        }
                    }),
            );
        } else {
            btn = btn.w(px(mode_w)).child(el);
        }
    } else {
        btn = btn
            .px_3()
            .gap(px(6.0))
            .child(view().w(px(8.0)).h(px(8.0)).rounded_full().bg(move || {
                if chosen() {
                    on_accent(mode)
                } else {
                    accent(mode)
                }
            }))
            .child(
                text(move || mode_name(mode))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(move || {
                        if chosen() {
                            on_accent(mode)
                        } else {
                            theme().foreground
                        }
                    }),
            );
    }
    with_tooltip(label, btn)
}

/// A thin upright line between runs of tools.
fn rule(icon_px: f32) -> impl IntoElement {
    toolbar_separator()
        .w(px(1.0))
        .h(px((icon_px - 2.0).max(14.0)))
        .mx_1()
        .bg(move || theme().border)
}

/// Shared visual configuration for rendering buttons on a mode toolbar.
#[derive(Clone, Copy)]
struct ToolVisuals {
    live: Live,
    style: ToolbarDisplayStyle,
    pack: IconPack,
    icon_px: f32,
}

/// Whether `id` represents a stateful toggle / pointer-tool choice on the mode toolbar.
#[must_use]
fn is_choice_command(id: CommandId) -> bool {
    matches!(
        id,
        CommandId::Pen(_)
            | CommandId::Eraser(_)
            | CommandId::Lasso
            | CommandId::Tape
            | CommandId::Ruler
            | CommandId::Protractor
            | CommandId::Compass
            | CommandId::ZoomPad
            | CommandId::Eyedropper
            | CommandId::PresentLaser
            | CommandId::PresentSpotlight
            | CommandId::PresentMagnifier
            | CommandId::PresentBlankBlack
            | CommandId::PresentBlankWhite
            | CommandId::PresentFadingInk
            | CommandId::PresentWhiteboard
            | CommandId::PresentCurtain
            | CommandId::ExamMode
            | CommandId::ReadAloud
            | CommandId::ReflowMode
            | CommandId::BionicReading
            | CommandId::Snapshot
            | CommandId::BlockSelect
            | CommandId::Canvas(
                "highlight"
                    | "underline"
                    | "squiggly"
                    | "strikeOut"
                    | "replaceText"
                    | "insertText"
                    | "noteSelection"
                    | "toggleRuler"
                    | "toggleAutoScroll"
                    | "toggleContinuous"
                    | "toggleFocus",
            )
            | CommandId::ChooseReadingTheme
            | CommandId::AnnotationList
            | CommandId::Find(FindAction::Open)
            | CommandId::StickyNote
            | CommandId::TextBox
            | CommandId::Typewriter
            | CommandId::Callout
            | CommandId::Line
            | CommandId::Arrow
            | CommandId::Rectangle
            | CommandId::Ellipse
            | CommandId::Polygon
            | CommandId::PolyLine
            | CommandId::Cloud
            | CommandId::RegularPolygon
            | CommandId::Star
            | CommandId::Stamp
            | CommandId::MarginNotes
            | CommandId::CadView
            | CommandId::MeasureTool
            | CommandId::ScreencastRecord
            | CommandId::Markdown(
                MarkdownCommand::ModeRead
                    | MarkdownCommand::ModeSplit
                    | MarkdownCommand::ModeEdit
                    | MarkdownCommand::DisplayWidth,
            )
    )
}

/// Conservative rendered width in logical points of a single command button on the mode bar.
#[must_use]
fn estimate_command_button_width(
    id: CommandId,
    name: &str,
    visuals: ToolVisuals,
    scale: f32,
) -> f32 {
    let btn_w = toolbar_icon_button_width_px(visuals.icon_px);
    let has_icon = visuals.style.shows_icons() && has_mode_toolbar_icon(visuals.pack, name);
    let show_text = visuals.style.shows_text() || !has_icon;
    if !show_text {
        return btn_w;
    }
    let glyph_px = if visuals.style.shows_text() {
        (visuals.icon_px - 2.0).max(12.0)
    } else {
        visuals.icon_px
    };
    let label = short_label(name).map_or_else(|| commands::label(id), |key| t!(key));
    let icon_part = if has_icon { glyph_px + 5.0 } else { 0.0 };
    let text_part = (label.chars().count() as f32 * 7.8 * scale).ceil() + 6.0;
    (16.0 + icon_part + text_part).max(btn_w)
}

/// Computes `(box_h, font_px, pad_x, edit_w)` for the inline zoom `%` pill, trimming the top,
/// bottom, left, and right insets around the percentage label by 25% compared to the full toolbar
/// button height while staying vertically centered with neighboring zoom buttons.
#[must_use]
fn zoom_box_metrics(icon_px: f32) -> (f32, f32, f32, f32) {
    let btn_h = toolbar_button_height_px(icon_px);
    let font_px = (icon_px * 0.54).clamp(10.5, 13.5);
    let text_h = font_px * 1.15;
    let pad_y = ((btn_h - text_h) * 0.5).max(0.0) * 0.75;
    let box_h = (text_h + pad_y * 2.0).max(16.0);
    let pad_x = ((btn_h - text_h) * 0.5).clamp(4.0, 6.5) * 0.75;
    let edit_w = (font_px * 3.8 + pad_x * 2.0).clamp(40.0, 58.0);
    (box_h, font_px, pad_x, edit_w)
}

/// Conservative rendered width in logical points of the inline editable zoom percentage box.
#[must_use]
fn estimate_zoom_box_width(icon_px: f32, scale: f32) -> f32 {
    let (_, _, _, base_w) = zoom_box_metrics(icon_px);
    (base_w * scale + 4.0).ceil()
}

/// Conservative rendered width in logical points of the trailing `"More"` overflow button.
#[must_use]
fn estimate_more_button_width(visuals: ToolVisuals, scale: f32) -> f32 {
    let btn_w = toolbar_icon_button_width_px(visuals.icon_px);
    if !visuals.style.shows_text() {
        return btn_w;
    }
    let icon_side = (visuals.icon_px * 0.78).clamp(14.0, 20.0);
    let icon_part = if visuals.style.shows_icons() {
        icon_side + 5.0
    } else {
        0.0
    };
    let label = t!("toolbar.more_tools");
    let text_part = (label.chars().count() as f32 * 7.8 * scale).ceil() + 6.0;
    (16.0 + icon_part + text_part).max(btn_w)
}

/// Groups `items` into atomic visual units (keeping `view.zoom_out`, the inline zoom box, and
/// `view.zoom_in` together so the zoom cluster never splits across the overflow boundary).
#[must_use]
fn measure_toolbar_units(items: &[Item], visuals: ToolVisuals, scale: f32) -> Vec<MeasuredUnit> {
    let mut units = Vec::with_capacity(items.len());
    let mut idx = 0usize;
    while idx < items.len() {
        match &items[idx] {
            Item::Separator => {
                units.push(MeasuredUnit {
                    range: idx..(idx + 1),
                    is_separator: true,
                    width_px: RULE_WIDTH_PX,
                });
                idx += 1;
            }
            Item::Command(name) => {
                let Some(id) = commands::find(name) else {
                    idx += 1;
                    continue;
                };
                let next_is_zoom_in = name == "view.zoom_out"
                    && matches!(
                        items.get(idx + 1),
                        Some(Item::Command(next)) if next == "view.zoom_in"
                    );
                if next_is_zoom_in && let Some(zoom_in_id) = commands::find("view.zoom_in") {
                    let zoom_out_w = estimate_command_button_width(id, name, visuals, scale);
                    let box_w = estimate_zoom_box_width(visuals.icon_px, scale);
                    let zoom_in_w =
                        estimate_command_button_width(zoom_in_id, "view.zoom_in", visuals, scale);
                    units.push(MeasuredUnit {
                        range: idx..(idx + 2),
                        is_separator: false,
                        width_px: zoom_out_w
                            + TOOL_ITEM_GAP_PX
                            + box_w
                            + TOOL_ITEM_GAP_PX
                            + zoom_in_w,
                    });
                    idx += 2;
                } else {
                    units.push(MeasuredUnit {
                        range: idx..(idx + 1),
                        is_separator: false,
                        width_px: estimate_command_button_width(id, name, visuals, scale),
                    });
                    idx += 1;
                }
            }
        }
    }
    units
}

/// Total horizontal width in logical points of `units` separated by [`TOOL_ITEM_GAP_PX`].
#[must_use]
fn units_total_width(units: &[MeasuredUnit]) -> f32 {
    let sum: f32 = units.iter().map(|unit| unit.width_px).sum();
    let gaps = units.len().saturating_sub(1) as f32 * TOOL_ITEM_GAP_PX;
    sum + gaps
}

/// Computes how many leading whole units fit inside `available_px` without clipping any button.
///
/// When every command fits, returns `inline_end == overflow_start == total_items` (no `"More"`
/// button). Otherwise reserves space for the trailing `"More"` button, trims any trailing
/// separator right before `"More"`, and returns the overflow slice start index.
#[must_use]
fn compute_visible_prefix(
    units: &[MeasuredUnit],
    total_items: usize,
    available_px: f32,
    more_button_px: f32,
) -> ToolbarPartition {
    if units.is_empty() || !available_px.is_finite() {
        return ToolbarPartition {
            inline_end: total_items,
            overflow_start: total_items,
        };
    }

    let mut effective_len = units.len();
    while effective_len > 0 && units[effective_len - 1].is_separator {
        effective_len -= 1;
    }
    let effective = &units[..effective_len];
    if effective.is_empty() {
        return ToolbarPartition {
            inline_end: total_items,
            overflow_start: total_items,
        };
    }

    if units_total_width(effective) <= available_px {
        return ToolbarPartition {
            inline_end: total_items,
            overflow_start: total_items,
        };
    }

    let prefix_budget = (available_px - more_button_px - TOOL_ITEM_GAP_PX).max(0.0);
    let mut used_px = 0.0_f32;
    let mut fit_units = 0usize;
    for (idx, unit) in effective.iter().enumerate() {
        let next_w = if idx == 0 {
            unit.width_px
        } else {
            used_px + TOOL_ITEM_GAP_PX + unit.width_px
        };
        if next_w <= prefix_budget {
            used_px = next_w;
            fit_units = idx + 1;
        } else {
            break;
        }
    }

    // Never leave a trailing separator directly before the `"More"` overflow button.
    let mut inline_units = fit_units;
    while inline_units > 0 && effective[inline_units - 1].is_separator {
        inline_units -= 1;
    }

    let has_overflow_command = effective[fit_units..].iter().any(|unit| !unit.is_separator);
    let inline_end = if inline_units == 0 {
        0
    } else {
        effective[inline_units - 1].range.end
    };
    let overflow_start = if has_overflow_command {
        effective[fit_units].range.start
    } else {
        total_items
    };
    ToolbarPartition {
        inline_end,
        overflow_start,
    }
}

/// Reactive host rendering `mode`'s tools, memoizing the whole-item partition so smooth window
/// resizes only rebuild buttons when an icon actually crosses the `"More"` overflow boundary.
fn partitioned_tools_view<F, G>(
    modes: Modes,
    mode: Mode,
    policy: OverflowPolicy,
    has_document: impl Fn() -> bool + Copy + 'static,
    zoom: ZoomControl<F, G>,
    on: impl Fn(CommandId) -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement
where
    F: Fn() -> f32 + Copy + 'static,
    G: Fn(f32) + Copy + 'static,
{
    let partition = computed(move || {
        let OverflowPolicy::FitMeasured(avail_signal) = policy else {
            return None;
        };
        let avail = avail_signal.try_get().unwrap_or(0.0);
        if !avail.is_finite() || avail <= 1.0 {
            return None;
        }
        let toolbar = modes.toolbar(mode);
        let visuals = ToolVisuals {
            live: modes.live,
            style: modes.display_style(),
            pack: modes.icon_pack(),
            icon_px: modes.icon_size(),
        };
        let scale = font_scale().clamp(1.0, 2.0);
        let units = measure_toolbar_units(toolbar.items(), visuals, scale);
        let more_w = estimate_more_button_width(visuals, scale);
        Some(compute_visible_prefix(
            &units,
            toolbar.items().len(),
            (avail - OVERFLOW_SAFETY_PX).max(0.0),
            more_w,
        ))
    });

    dynamic(move || {
        let toolbar = modes.toolbar(mode);
        let visuals = ToolVisuals {
            live: modes.live,
            style: modes.display_style(),
            pack: modes.icon_pack(),
            icon_px: modes.icon_size(),
        };
        let part = partition.try_get().flatten();
        untracked(move || {
            tools_with_partition(&toolbar, part, visuals, has_document, zoom, on, run)
                .into_element()
        })
    })
}

/// Renders `toolbar`'s leading inline tools and, when `partition` overflows, appends a floating
/// `"More"` menu containing every remaining tool so zero icons are ever half-clipped.
fn tools_with_partition<F, G>(
    toolbar: &Toolbar,
    partition: Option<ToolbarPartition>,
    visuals: ToolVisuals,
    has_document: impl Fn() -> bool + Copy + 'static,
    zoom: ZoomControl<F, G>,
    on: impl Fn(CommandId) -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> View
where
    F: Fn() -> f32 + Copy + 'static,
    G: Fn(f32) + Copy + 'static,
{
    if toolbar.is_empty() {
        return view().child(
            text(t!("toolbar.empty"))
                .px_2()
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        );
    }
    let items = toolbar.items();
    let (inline_items, overflow_items): (&[Item], &[Item]) = match partition {
        None => (items, &[]),
        Some(part) => (
            &items[..part.inline_end.min(items.len())],
            &items[part.overflow_start.min(items.len())..],
        ),
    };
    let mut row = inline_items.iter().enumerate().fold(
        view().flex_row().items_center().gap_1(),
        |row, (idx, item)| match item {
            Item::Separator => row.child(rule(visuals.icon_px)),
            Item::Command(name) => {
                let row = match commands::find(name) {
                    Some(id) if is_choice_command(id) => row.child(choice_button(
                        id,
                        name,
                        short_label(name),
                        visuals,
                        has_document,
                        move || on(id),
                        run,
                    )),
                    Some(id) => row.child(tool_button(
                        id,
                        name,
                        short_label(name),
                        visuals,
                        has_document,
                        run,
                    )),
                    None => row,
                };
                let next_is_zoom_in = matches!(
                    inline_items.get(idx + 1),
                    Some(Item::Command(next)) if next == "view.zoom_in"
                );
                if name == "view.zoom_out" && next_is_zoom_in {
                    row.child(zoom_percent_box(visuals.icon_px, has_document, zoom))
                } else {
                    row
                }
            }
        },
    );
    let has_overflow_cmd = overflow_items
        .iter()
        .any(|item| matches!(item, Item::Command(name) if commands::find(name).is_some()));
    if has_overflow_cmd {
        row = row.child(overflow_tools_menu(
            overflow_items,
            visuals,
            has_document,
            on,
            run,
        ));
    }
    row
}

/// Floating `"More"` overflow menu hosting every toolbar command that does not fit cleanly inline.
fn overflow_tools_menu(
    items: &[Item],
    visuals: ToolVisuals,
    has_document: impl Fn() -> bool + Copy + 'static,
    on: impl Fn(CommandId) -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let btn_h = toolbar_button_height_px(visuals.icon_px);
    let btn_w = toolbar_icon_button_width_px(visuals.icon_px);
    let icon_side = (visuals.icon_px * 0.78).clamp(14.0, 20.0);
    let label = t!("toolbar.more_tools");
    let choice_ids: Rc<[CommandId]> = items
        .iter()
        .filter_map(|item| match item {
            Item::Command(name) => commands::find(name).filter(|&id| is_choice_command(id)),
            Item::Separator => None,
        })
        .collect();
    let make_active = || {
        let ids = Rc::clone(&choice_ids);
        move || {
            let doc = has_document();
            ids.iter().any(|&id| id.is_available(doc) && on(id))
        }
    };

    let mut trigger = view()
        .label(label.clone())
        .h(px(btn_h))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
        .style_when(make_active(), |s| s.bg(move || theme().sidebar_accent))
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring));
    if visuals.style.shows_text() {
        trigger = trigger.px_2().gap(px(5.0));
    } else {
        trigger = trigger.w(px(btn_w));
    }
    if visuals.style.shows_icons() || !visuals.style.shows_text() {
        let is_active = make_active();
        trigger = trigger.child(
            image(dots_more_icon_src())
                .w(px(icon_side))
                .h(px(icon_side))
                .flex_shrink_0()
                .object_fit(ResizeMode::Contain)
                .tint_color(move || {
                    if is_active() {
                        theme().primary
                    } else {
                        theme().foreground
                    }
                })
                .accessibility_elements_hidden(true),
        );
    }
    if visuals.style.shows_text() {
        let is_active = make_active();
        trigger = trigger.child(
            text(label.clone())
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .text_color(move || {
                    if is_active() {
                        theme().primary
                    } else {
                        theme().foreground
                    }
                }),
        );
    }

    let mut dropdown = menu()
        .align(Align::End)
        .offset(px(4.0))
        .popup_class(crate::shell::app_menu::MENU_POPUP_CLASS)
        .popup_style(crate::shell::app_menu::menu_popup_style(220.0, 360.0))
        .trigger(trigger);

    let mut pending_separator = false;
    let mut emitted_any = false;
    for item in items {
        match item {
            Item::Separator => {
                if emitted_any {
                    pending_separator = true;
                }
            }
            Item::Command(name) => {
                let Some(id) = commands::find(name) else {
                    continue;
                };
                if pending_separator {
                    dropdown = dropdown.child(
                        menu_separator()
                            .h(px(1.0))
                            .my_1()
                            .mx_1()
                            .bg(move || theme().border),
                    );
                    pending_separator = false;
                }
                dropdown =
                    dropdown.child(overflow_menu_item(id, name, visuals, has_document, on, run));
                emitted_any = true;
            }
        }
    }

    with_tooltip(label, dropdown)
}

/// One row inside [`overflow_tools_menu`], showing the tool icon, label, active check, and shortcut.
fn overflow_menu_item(
    id: CommandId,
    name: &str,
    visuals: ToolVisuals,
    has_document: impl Fn() -> bool + Copy + 'static,
    on: impl Fn(CommandId) -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> MenuItemElement {
    let is_choice = is_choice_command(id);
    let off = move || !id.is_available(has_document());
    let active = move || !off() && is_choice && on(id);
    let shortcut = commands::shortcut_label(id);
    let jewel_normal = semantic_toolbar_icon_color(name, IconColorState::Normal);
    let jewel_disabled = semantic_toolbar_icon_color(name, IconColorState::Disabled);
    let live = visuals.live;
    let icon = mode_toolbar_icon(visuals.pack, name, 15.0, move || {
        if off() {
            if active_color_mode(live).is_luminous() {
                jewel_disabled
            } else {
                theme().muted_foreground
            }
        } else if active() {
            theme().primary
        } else if active_color_mode(live).is_luminous() {
            jewel_normal
        } else {
            theme().popover_foreground
        }
    });
    let mut item = menu_item()
        .on_select(move || run(id))
        .disabled(off)
        .accessibility_label(commands::label_with_shortcut(id))
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(30.0))
        .py(px(5.0))
        .px_2()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .disabled_style(|s| s.opacity(0.45));
    if let Some(el) = icon {
        item = item.child(
            view()
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(el),
        );
    }
    item = item.child(
        text(commands::label(id))
            .flex_auto()
            .min_w(px(0.0))
            .text_size(px(13.0))
            .text_color(move || theme().popover_foreground),
    );
    if is_choice {
        item = item.child(
            view()
                .w(px(14.0))
                .h(px(14.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(when(active, move || {
                    crate::shell::app_menu::check_mark(13.0, move || theme().primary)
                })),
        );
    }
    if !shortcut.is_empty() {
        item = item.child(
            text(shortcut)
                .ml(px(8.0))
                .flex_shrink_0()
                .whitespace_nowrap()
                .number_of_lines(1u32)
                .text_size(px(12.0))
                .tabular_nums()
                .text_color(move || theme().muted_foreground),
        );
    }
    if is_choice {
        item.checked(move || Some(active()))
    } else {
        item
    }
}

/// Compact inline editable zoom percentage box rendered directly between Zoom Out and Zoom In.
/// Displays the live document zoom instantaneously (updating on Ctrl+mouse wheel, Ctrl++, Ctrl+-,
/// Fit Width/Page, Actual Size) and lets the reader click to type any custom zoom (`10%–6400%`).
fn zoom_percent_box<F, G>(
    icon_px: f32,
    has_document: impl Fn() -> bool + Copy + 'static,
    zoom: ZoomControl<F, G>,
) -> impl IntoElement
where
    F: Fn() -> f32 + Copy + 'static,
    G: Fn(f32) + Copy + 'static,
{
    let btn_h = toolbar_button_height_px(icon_px);
    let (box_h, font_px, pad_x, edit_w) = zoom_box_metrics(icon_px);
    // Tinted duotone-style fill matching the adjacent zoom-out/zoom-in lens fill in both
    // light and dark themes so the percentage pill stands out clearly against the toolbar.
    let pill_bg = move || AdaptiveColor::from(color(theme().foreground).alpha(0.16));
    let pill_bg_hover = move || AdaptiveColor::from(color(theme().foreground).alpha(0.24));
    let pill_border = move || AdaptiveColor::from(color(theme().foreground).alpha(0.28));
    let draft = signal(String::new());
    let last_pct = signal(untracked(zoom.percent));
    let input_ref = element_ref();
    let editing = zoom.editing;

    // Keep the box text synchronized instantaneously whenever zoom changes externally
    // (Ctrl+mouse wheel, Ctrl++, Ctrl+-, Fit width, Fit page, Actual size).
    effect(move || {
        let pct = (zoom.percent)();
        let prev = untracked(|| last_pct.get());
        if (pct - prev).abs() > 0.05 {
            last_pct.set(pct);
            if untracked(|| editing.get()) {
                draft.set(String::new());
            }
        }
    });

    let commit = move || {
        if !untracked(|| editing.get()) {
            return;
        }
        let raw = untracked(|| draft.get());
        editing.set(false);
        if let Some(pct) = crate::goto::parse_zoom_percent(&raw) {
            (zoom.set_percent)(pct);
        }
    };
    let cancel = move || {
        editing.set(false);
    };

    let disabled = move || !has_document();
    view()
        .h(px(btn_h))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .child(when(
            move || !editing.get(),
            move || {
                with_tooltip(
                    t!("toolbar.zoom_tooltip"),
                    button()
                        .test_id("toolbar.zoom_box")
                        .accessibility_label(t!("toolbar.zoom_box"))
                        .disabled(disabled)
                        .on_press(move || {
                            if !untracked(has_document) {
                                return;
                            }
                            draft.set(String::new());
                            editing.set(true);
                            drop(set_timeout(std::time::Duration::ZERO, move || {
                                input_ref.focus();
                            }));
                        })
                        .h(px(box_h))
                        .px(px(pad_x))
                        .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
                        .border_1()
                        .border_color(pill_border)
                        .bg(pill_bg)
                        .items_center()
                        .justify_center()
                        .hover(move |s| s.bg(pill_bg_hover))
                        .active(|s| s.opacity(0.8))
                        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                        .child(
                            text(move || crate::goto::format_zoom_badge((zoom.percent)()))
                                .text_size(px(font_px))
                                .font_weight(FontWeight::MEDIUM)
                                .tabular_nums()
                                .text_color(move || {
                                    if disabled() {
                                        theme().muted_foreground
                                    } else {
                                        theme().foreground
                                    }
                                }),
                        ),
                )
            },
        ))
        .child(when(
            move || editing.get(),
            move || {
                view()
                    .w(px(edit_w))
                    .h(px(box_h))
                    .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
                    .border_1()
                    .border_color(move || theme().ring)
                    .bg(pill_bg)
                    .px(px(pad_x))
                    .items_center()
                    .justify_center()
                    .on_key_down(move |ev: &KeyEvent| {
                        if ev.key.eq_ignore_ascii_case("escape") {
                            cancel();
                        }
                    })
                    .child(
                        input()
                            .test_id("toolbar.zoom_input")
                            .element_ref(&input_ref)
                            .label(t!("toolbar.zoom_box"))
                            .placeholder(move || crate::goto::format_zoom_badge((zoom.percent)()))
                            .value(move || draft.get())
                            .on_change(move |value: &str| draft.set(value.to_owned()))
                            .on_submit(move |_: &str| commit())
                            .on_blur(commit)
                            .auto_focus(true)
                            .w_full()
                            .text_size(px(font_px))
                            .text_color(move || theme().foreground)
                            .placeholder_color(move || color(theme().muted_foreground))
                            .caret_color(move || color(theme().foreground)),
                    )
            },
        ))
}

/// The bar's shorter word for a command whose palette label is long, so a full toolbar fits a laptop's width.
fn short_label(name: &str) -> Option<&'static str> {
    match name {
        "view.layout_single" => Some("toolbar.short.single"),
        "view.layout_facing" => Some("toolbar.short.facing"),
        "view.toggle_continuous" => Some("toolbar.short.continuous"),
        "find.open" => Some("toolbar.short.find"),
        "view.reading_theme" => Some("toolbar.short.theme"),
        "bookmark.add" => Some("toolbar.short.bookmark"),
        "outline.add" => Some("toolbar.short.outline"),
        "markup.highlight" => Some("markup.highlight"),
        "annotate.block_select" => Some("toolbar.short.block_select"),
        "markup.underline" => Some("markup.underline"),
        "markup.squiggly" => Some("markup.squiggly"),
        "markup.strikeout" => Some("markup.strikeout"),
        "markup.replace" => Some("markup.replace"),
        "markup.insert" => Some("markup.insert"),
        "annotate.note" => Some("toolbar.short.note"),
        "annotate.sticky" => Some("toolbar.short.sticky"),
        "annotate.text_box" => Some("toolbar.short.text_box"),
        "annotate.typewriter" => Some("toolbar.short.typewriter"),
        "annotate.callout" => Some("toolbar.short.callout"),
        "annotate.line" => Some("toolbar.short.line"),
        "annotate.arrow" => Some("toolbar.short.arrow"),
        "annotate.rectangle" => Some("toolbar.short.rectangle"),
        "annotate.ellipse" => Some("toolbar.short.ellipse"),
        "annotate.polygon" => Some("toolbar.short.polygon"),
        "annotate.polyline" => Some("toolbar.short.polyline"),
        "annotate.cloud" => Some("toolbar.short.cloud"),
        "annotate.regular_polygon" => Some("toolbar.short.regular_polygon"),
        "annotate.star" => Some("toolbar.short.star"),
        "annotate.stamp" => Some("toolbar.short.stamp"),
        "annotate.colors" => Some("toolbar.short.colors"),
        "annotate.margin_notes" => Some("toolbar.short.margin_notes"),
        "annotate.list" => Some("toolbar.short.annotation_list"),
        "annotate.transfer" => Some("toolbar.short.transfer"),
        "annotate.import" => Some("toolbar.short.import_annotations"),
        "annotate.export" => Some("toolbar.short.export_annotations"),
        "annotate.flatten" => Some("toolbar.short.flatten"),
        "annotate.cut" => Some("toolbar.short.cut"),
        "annotate.paste" => Some("toolbar.short.paste"),
        "annotate.delete" => Some("toolbar.short.delete"),
        "go.screen_up" => Some("toolbar.short.screen_up"),
        "ink.pen_fountain" => Some("toolbar.short.pen_fountain"),
        "ink.pen_ballpoint" => Some("toolbar.short.pen_ballpoint"),
        "ink.pen_pencil" => Some("toolbar.short.pen_pencil"),
        "ink.pen_brush" => Some("toolbar.short.pen_brush"),
        "ink.pen_calligraphy" => Some("toolbar.short.pen_calligraphy"),
        "ink.pen_marker" => Some("toolbar.short.pen_marker"),
        "ink.pen_highlighter" => Some("toolbar.short.pen_highlighter"),
        "ink.eraser_stroke" => Some("toolbar.short.eraser_stroke"),
        "ink.eraser_area" => Some("toolbar.short.eraser_area"),
        "ink.eraser_highlighter" => Some("toolbar.short.eraser_highlighter"),
        "go.screen_down" => Some("toolbar.short.screen_down"),
        "markdown.mode.read" => Some("markdown.mode.read"),
        "markdown.mode.split" => Some("markdown.mode.split"),
        "markdown.mode.edit" => Some("markdown.mode.edit"),
        "markdown.save" => Some("markdown.action.save"),
        "markdown.export_pdf" => Some("markdown.action.export_pdf"),
        _ => None,
    }
}

/// A tool: its icon and/or short label per `visuals`, with a hover tooltip and screen-reader name carrying its shortcut.
fn tool_button(
    id: CommandId,
    name: &str,
    short: Option<&'static str>,
    visuals: ToolVisuals,
    has_document: impl Fn() -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let off = move || !id.is_available(has_document());
    let spoken = commands::label_with_shortcut(id);
    let btn_h = toolbar_button_height_px(visuals.icon_px);
    let btn_w = toolbar_icon_button_width_px(visuals.icon_px);
    let glyph_px = if visuals.style.shows_text() {
        (visuals.icon_px - 2.0).max(12.0)
    } else {
        visuals.icon_px
    };
    let jewel_normal = semantic_toolbar_icon_color(name, IconColorState::Normal);
    let jewel_disabled = semantic_toolbar_icon_color(name, IconColorState::Disabled);
    let live = visuals.live;
    let icon = visuals
        .style
        .shows_icons()
        .then(|| {
            mode_toolbar_icon(visuals.pack, name, glyph_px, move || {
                if active_color_mode(live).is_luminous() {
                    if off() { jewel_disabled } else { jewel_normal }
                } else if off() {
                    theme().muted_foreground
                } else {
                    theme().foreground
                }
            })
        })
        .flatten();
    let show_text = visuals.style.shows_text() || icon.is_none();
    let mut btn = button()
        .accessibility_label(spoken.clone())
        .disabled(off)
        .on_press(move || run(id))
        .h(px(btn_h))
        .flex_shrink_0()
        .flex_row()
        .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring));
    if show_text {
        btn = btn.px_2().gap(px(5.0));
    } else {
        btn = btn.w(px(btn_w));
    }
    if let Some(el) = icon {
        btn = btn.child(el);
    }
    if show_text {
        btn = btn.child(
            text(move || short.map_or_else(|| commands::label(id), |key| t!(key)))
                .text_size(px(13.0))
                .text_color(move || {
                    if off() {
                        theme().muted_foreground
                    } else {
                        theme().foreground
                    }
                }),
        );
    }
    with_tooltip(spoken, btn).test_id(name)
}

/// A tool that chooses one of several (a pen, eraser, or mode toggle): pressed while chosen, with hover tooltip.
fn choice_button(
    id: CommandId,
    name: &str,
    short: Option<&'static str>,
    visuals: ToolVisuals,
    has_document: impl Fn() -> bool + Copy + 'static,
    chosen: impl Fn() -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let off = move || !id.is_available(has_document());
    let spoken = commands::label_with_shortcut(id);
    let btn_h = toolbar_button_height_px(visuals.icon_px);
    let btn_w = toolbar_icon_button_width_px(visuals.icon_px);
    let glyph_px = if visuals.style.shows_text() {
        (visuals.icon_px - 2.0).max(12.0)
    } else {
        visuals.icon_px
    };
    let jewel_normal = semantic_toolbar_icon_color(name, IconColorState::Normal);
    let jewel_disabled = semantic_toolbar_icon_color(name, IconColorState::Disabled);
    let live = visuals.live;
    let icon = visuals
        .style
        .shows_icons()
        .then(|| {
            mode_toolbar_icon(visuals.pack, name, glyph_px, move || {
                if off() {
                    if active_color_mode(live).is_luminous() {
                        jewel_disabled
                    } else {
                        theme().muted_foreground
                    }
                } else if chosen() {
                    theme().primary_foreground
                } else if active_color_mode(live).is_luminous() {
                    jewel_normal
                } else {
                    theme().foreground
                }
            })
        })
        .flatten();
    let show_text = visuals.style.shows_text() || icon.is_none();
    let mut btn = toggle()
        .pressed(move || !off() && chosen())
        .disabled(off)
        .accessibility_label(spoken.clone())
        .on_change(move |_: &bool| run(id))
        .h(px(btn_h))
        .flex_shrink_0()
        .flex_row()
        .rounded(px(TOOLBAR_BUTTON_RADIUS_PX))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .pressed_style(|s| s.bg(move || theme().primary))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring));
    if show_text {
        btn = btn.px_2().gap(px(5.0));
    } else {
        btn = btn.w(px(btn_w));
    }
    if let Some(el) = icon {
        btn = btn.child(el);
    }
    if show_text {
        btn = btn.child(
            text(move || short.map_or_else(|| commands::label(id), |key| t!(key)))
                .text_size(px(13.0))
                .text_color(move || {
                    if off() {
                        theme().muted_foreground
                    } else if chosen() {
                        theme().primary_foreground
                    } else {
                        theme().foreground
                    }
                }),
        );
    }
    with_tooltip(spoken, btn).test_id(name)
}

/// A quiet text button on the mode bar or in the dialog's lists, showing `label` and heard as `spoken`.
fn bar_text_button(label: String, spoken: String, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .accessibility_label(spoken)
        .on_press(press)
        .h(px(28.0))
        .px_2()
        .flex_shrink_0()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
}

const MINIMAL_ARROW_UP_SVG: &[u8] = include_bytes!("../assets/icons/minimal-arrow-up.svg");
const MINIMAL_ARROW_DOWN_SVG: &[u8] = include_bytes!("../assets/icons/minimal-arrow-down.svg");
const MINIMAL_XMARK_SVG: &[u8] = include_bytes!("../assets/icons/minimal-xmark.svg");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowActionIcon {
    MoveUp,
    MoveDown,
    Remove,
}

impl RowActionIcon {
    fn uri(self) -> String {
        use base64::Engine as _;
        use std::sync::OnceLock;

        static CACHE: [OnceLock<String>; 3] = [const { OnceLock::new() }; 3];
        let (slot, bytes): (usize, &[u8]) = match self {
            Self::MoveUp => (0, MINIMAL_ARROW_UP_SVG),
            Self::MoveDown => (1, MINIMAL_ARROW_DOWN_SVG),
            Self::Remove => (2, MINIMAL_XMARK_SVG),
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

/// A small square button with a crisp minimal vector icon (move up, move down, remove).
fn minimal_row_button(
    icon: RowActionIcon,
    label: String,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(label)
        .on_press(press)
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            image(icon.uri())
                .w(px(14.5))
                .h(px(14.5))
                .flex_shrink(0.0)
                .object_fit(ResizeMode::Contain)
                .tint_color(move || theme().popover_foreground)
                .accessibility_elements_hidden(true),
        )
}

/// A small square button with a glyph (icon-size stepper), named for screen readers.
fn glyph_button(
    glyph: &'static str,
    label: String,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(label)
        .on_press(press)
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(glyph)
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
}

/// Segmented picker for toolbar display style (`Icons only`, `Icons and text`, `Text only`).
pub(crate) fn toolbar_style_picker(live: Live) -> impl IntoElement {
    ToolbarDisplayStyle::ALL.into_iter().fold(
        toggle_group()
            .flex_row()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(8.0))
            .bg(move || theme().muted),
        |group, style| {
            let chosen = move || active_display_style(live) == style;
            group.child(
                toggle()
                    .pressed(chosen)
                    .accessibility_label(t!(style.label_key()))
                    .on_change(move |_: &bool| set_display_style(live, style))
                    .flex_1()
                    .h(px(28.0))
                    .px_2()
                    .rounded(px(6.0))
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(
                        text(t!(style.label_key()))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || {
                                if chosen() {
                                    theme().popover_foreground
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                    ),
            )
        },
    )
}

/// Eleven-pack icon style switcher (`Default`, `DuoTone`, `Crisp`, `Clean`, `Classic`, `Modern`,
/// `Minimal Line`, `Minimal Filled`, `Kubai Layered`, `Kubai Duotone`, `Kubai Line`), each button
/// showing a live preview icon from that pack.
pub(crate) fn toolbar_pack_picker(live: Live) -> impl IntoElement {
    IconPack::ALL.into_iter().fold(
        toggle_group()
            .flex_row()
            .flex_wrap()
            .p(px(3.0))
            .gap(px(3.0))
            .rounded(px(8.0))
            .bg(move || theme().muted),
        |group, pack| {
            let chosen = move || active_pack(live) == pack;
            let preview = toolbar_icon(pack, "mode.read", 14.0, move || {
                if active_color_mode(live).is_luminous() {
                    let state = if chosen() {
                        IconColorState::Normal
                    } else {
                        IconColorState::Subtle
                    };
                    semantic_toolbar_icon_color("mode.read", state)
                } else if chosen() {
                    theme().popover_foreground
                } else {
                    theme().muted_foreground
                }
            });
            let mut btn = toggle()
                .pressed(chosen)
                .accessibility_label(t!(pack.label_key()))
                .on_change(move |_: &bool| set_pack(live, pack))
                .h(px(28.0))
                .px_2()
                .gap(px(5.0))
                .rounded(px(6.0))
                .flex_row()
                .items_center()
                .justify_center()
                .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                .focus_visible(|s| s.border_1().border_color(move || theme().ring));
            if let Some(el) = preview {
                btn = btn.child(el);
            }
            group.child(
                btn.child(
                    text(t!(pack.label_key()))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            if chosen() {
                                theme().popover_foreground
                            } else {
                                theme().muted_foreground
                            }
                        }),
                ),
            )
        },
    )
}

/// Two-option UI icon color switcher (`Monochrome` default vs `Luminous Colors` semantic jewel palette).
pub(crate) fn toolbar_icon_color_picker(live: Live) -> impl IntoElement {
    IconColorMode::ALL.into_iter().fold(
        toggle_group()
            .flex_row()
            .flex_wrap()
            .p(px(3.0))
            .gap(px(3.0))
            .rounded(px(8.0))
            .bg(move || theme().muted),
        |group, mode| {
            let chosen = move || active_color_mode(live) == mode;
            let mut btn = toggle()
                .pressed(chosen)
                .accessibility_label(t!(mode.label_key()))
                .on_change(move |_: &bool| set_color_mode(live, mode))
                .h(px(28.0))
                .px_2p5()
                .gap(px(6.0))
                .rounded(px(6.0))
                .flex_row()
                .items_center()
                .justify_center()
                .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                .focus_visible(|s| s.border_1().border_color(move || theme().ring));
            if mode.is_luminous() {
                let swatches = IconAccent::REFERENCE_SWATCHES.into_iter().fold(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(3.0))
                        .accessibility_elements_hidden(true),
                    |row, accent| {
                        row.child(
                            view()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(accent.adaptive(IconColorState::Normal)),
                        )
                    },
                );
                btn = btn.child(swatches);
            }
            group.child(
                btn.child(
                    text(t!(mode.label_key()))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            if chosen() {
                                theme().popover_foreground
                            } else {
                                theme().muted_foreground
                            }
                        }),
                ),
            )
        },
    )
}

/// Display style + 8-pack icon selector + icon color mode + toolbar icon size stepper shared by the customize modal and inline Settings customizer.
fn appearance_controls(modes: Modes) -> impl IntoElement {
    let live = modes.live;
    view()
        .gap_2()
        .child(
            view()
                .flex_row()
                .items_end()
                .gap_3()
                .child(
                    view()
                        .flex_1()
                        .gap_1()
                        .child(
                            text(t!("toolbar.display_style"))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(toolbar_style_picker(live)),
                )
                .child(
                    view()
                        .gap_1()
                        .child(
                            text(t!("toolbar.icon_size"))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .p(px(2.0))
                                .rounded(px(8.0))
                                .bg(move || theme().muted)
                                .child(glyph_button(
                                    "−",
                                    t!("settings.toolbar_icon_size"),
                                    move || {
                                        let cur = f64::from(untracked(|| toolbar_icon_size(live)));
                                        set_toolbar_icon_size(
                                            live,
                                            (cur - 2.0).max(MIN_TOOLBAR_ICON_SIZE_PX),
                                        );
                                    },
                                ))
                                .child(
                                    text(move || format!("{:.0} px", toolbar_icon_size(live)))
                                        .min_w(px(44.0))
                                        .text_center()
                                        .tabular_nums()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(glyph_button(
                                    "+",
                                    t!("settings.toolbar_icon_size"),
                                    move || {
                                        let cur = f64::from(untracked(|| toolbar_icon_size(live)));
                                        set_toolbar_icon_size(
                                            live,
                                            (cur + 2.0).min(MAX_TOOLBAR_ICON_SIZE_PX),
                                        );
                                    },
                                ))
                                .child(when(
                                    move || {
                                        (f64::from(toolbar_icon_size(live))
                                            - DEFAULT_TOOLBAR_ICON_SIZE_PX)
                                            .abs()
                                            >= 0.5
                                    },
                                    move || {
                                        bar_text_button(
                                            t!("toolbar.reset"),
                                            t!("toolbar.reset"),
                                            move || {
                                                set_toolbar_icon_size(
                                                    live,
                                                    DEFAULT_TOOLBAR_ICON_SIZE_PX,
                                                );
                                            },
                                        )
                                    },
                                )),
                        ),
                ),
        )
        .child(
            view()
                .gap_1()
                .child(
                    text(t!("toolbar.icon_pack"))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                )
                .child(toolbar_pack_picker(live)),
        )
        .child(
            view()
                .gap_1()
                .child(
                    text(t!("toolbar.icon_colors"))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                )
                .child(toolbar_icon_color_picker(live)),
        )
}

/// Vertical sizing mode for the toolbar customizer's active-items and add-a-tool lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListSizing {
    /// Bounded height for embedding inside a scrolling parent container (Settings window).
    Bounded,
    /// Expands to fill a resizable split panel with no `max_h` cap (Customize toolbar dialog).
    FillPanel,
}

/// Inline toolbar customizer embedded inside the Settings window so users can configure every
/// mode's toolbar live without leaving Settings.
pub(crate) fn inline_customize_panel(live: Live) -> View {
    let modes = Modes::new(live);
    let initial = untracked(|| modes.current());
    modes.editing.set(Some(initial));
    let editing = move || modes.editing.get().unwrap_or_default();
    let search = signal(String::new());
    view()
        .w_full()
        .p(px(14.0))
        .gap_3()
        .rounded(px(10.0))
        .bg(move || theme().background)
        .border_1()
        .border_color(move || theme().border)
        .child(
            text(t!("toolbar.customize_hint"))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(appearance_controls(modes))
        .child(dialog_modes(modes))
        .child(dynamic(move || {
            let mode = editing();
            let toolbar = modes.toolbar(mode);
            let pack = modes.icon_pack();
            untracked(move || {
                on_toolbar(modes, mode, &toolbar, pack, ListSizing::Bounded).into_element()
            })
        }))
        .child(dynamic(move || {
            let mode = editing();
            let toolbar = modes.toolbar(mode);
            let pack = modes.icon_pack();
            untracked(move || {
                addable(modes, mode, &toolbar, pack, search, ListSizing::Bounded).into_element()
            })
        }))
        .child(when(
            move || modes.notice.with(Option::is_some),
            move || {
                text(move || modes.notice.get().unwrap_or_default())
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(move || theme().popover_foreground)
            },
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .pt_1()
                .child(dialog_button(t!("toolbar.reset"), Tone::Quiet, move || {
                    let mode = untracked(editing);
                    modes.set_toolbar(mode, &default_toolbar(mode));
                }))
                .child(dialog_button(
                    t!("toolbar.export"),
                    Tone::Quiet,
                    move || modes.export(),
                ))
                .child(dialog_button(
                    t!("toolbar.import"),
                    Tone::Quiet,
                    move || modes.import(),
                )),
        )
}

/// The customize dialog, while it is open.
pub(crate) fn customize_dialog(modes: Modes) -> impl IntoElement {
    when(
        move || modes.is_customizing(),
        move || {
            let close = move || modes.close();
            let editing = move || modes.editing.get().unwrap_or_default();
            resizable_anchored_dialog(
                t!("toolbar.customize_title"),
                size(
                    px(CUSTOMIZE_DIALOG_DEFAULT_SIZE.0),
                    px(CUSTOMIZE_DIALOG_DEFAULT_SIZE.1),
                ),
                size(
                    px(CUSTOMIZE_DIALOG_MIN_SIZE.0),
                    px(CUSTOMIZE_DIALOG_MIN_SIZE.1),
                ),
                None::<Size<Points>>,
                None,
                DialogPlacement::Centered { top: px(48.0) },
                close,
                move || {
                    let search = signal(String::new());
                    let split = v_resizable()
                        .flex_1()
                        .min_h(px(0.0))
                        .handle_class(
                            "bg-border group-hover:bg-ring group-active:bg-ring group-focus-visible:bg-ring",
                        )
                        .handle_thumb_class(
                            "h-9 w-[3px] rounded-full bg-muted-foreground opacity-55 \
                             group-hover:opacity-100 group-active:opacity-100 group-focus-visible:opacity-100",
                        )
                        .handle_accessibility_label(t!("toolbar.add_heading"))
                        .child(
                            resizable_panel()
                                .min_size(px(CUSTOMIZE_TOP_PANEL_MIN_HEIGHT))
                                .child(
                                    view()
                                        .flex_1()
                                        .size_full()
                                        .min_w(px(0.0))
                                        .min_h(px(0.0))
                                        .pb_2()
                                        .overflow_hidden()
                                        .child(dynamic(move || {
                                            let mode = editing();
                                            let toolbar = modes.toolbar(mode);
                                            let pack = modes.icon_pack();
                                            untracked(move || {
                                                on_toolbar(
                                                    modes,
                                                    mode,
                                                    &toolbar,
                                                    pack,
                                                    ListSizing::FillPanel,
                                                )
                                                .into_element()
                                            })
                                        })),
                                ),
                        )
                        .child(
                            resizable_panel()
                                .min_size(px(CUSTOMIZE_BOTTOM_PANEL_MIN_HEIGHT))
                                .child(
                                    view()
                                        .flex_1()
                                        .size_full()
                                        .min_w(px(0.0))
                                        .min_h(px(0.0))
                                        .pt_2()
                                        .overflow_hidden()
                                        .child(dynamic(move || {
                                            let mode = editing();
                                            let toolbar = modes.toolbar(mode);
                                            let pack = modes.icon_pack();
                                            untracked(move || {
                                                addable(
                                                    modes,
                                                    mode,
                                                    &toolbar,
                                                    pack,
                                                    search,
                                                    ListSizing::FillPanel,
                                                )
                                                .into_element()
                                            })
                                        })),
                                ),
                        );

                    let mut content = view()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .gap_3()
                        .p_5()
                        .child(
                            text(t!("toolbar.customize_title"))
                                .flex_shrink_0()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().popover_foreground),
                        )
                        .child(
                            text(t!("toolbar.customize_hint"))
                                .flex_shrink_0()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(view().flex_shrink_0().child(appearance_controls(modes)))
                        .child(view().flex_shrink_0().child(dialog_modes(modes)))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(CUSTOMIZE_SPLIT_MIN_HEIGHT))
                                .overflow_hidden()
                                .child(split),
                        )
                        .child(when(
                            move || modes.notice.with(Option::is_some),
                            move || {
                                text(move || modes.notice.get().unwrap_or_default())
                                    .flex_shrink_0()
                                    .text_size(px(12.0))
                                    .line_height(px(18.0))
                                    .text_color(move || theme().popover_foreground)
                            },
                        ))
                        .child(
                            view()
                                .flex_shrink_0()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .pt_1()
                                .child(dialog_button(t!("toolbar.reset"), Tone::Quiet, move || {
                                    let mode = untracked(editing);
                                    modes.set_toolbar(mode, &default_toolbar(mode));
                                }))
                                .child(dialog_button(
                                    t!("toolbar.export"),
                                    Tone::Quiet,
                                    move || modes.export(),
                                ))
                                .child(dialog_button(
                                    t!("toolbar.import"),
                                    Tone::Quiet,
                                    move || modes.import(),
                                ))
                                .child(view().flex_1())
                                .child(dialog_button(t!("toolbar.done"), Tone::Primary, close)),
                        );
                    if use_native_dialog_window() {
                        content = content.flex_1().size_full();
                    } else {
                        content = content
                            .w(px(CUSTOMIZE_DIALOG_FALLBACK_SIZE.0))
                            .h(px(CUSTOMIZE_DIALOG_FALLBACK_SIZE.1));
                    }
                    card(content)
                },
            )
        },
    )
}

/// Which mode's toolbar the dialog edits: every mode, Write and Study too, so the reader can fill them.
fn dialog_modes(modes: Modes) -> impl IntoElement {
    Mode::ALL.into_iter().fold(
        toggle_group()
            .flex_row()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(8.0))
            .bg(move || theme().muted),
        |group, mode| {
            let chosen = move || modes.editing.get() == Some(mode);
            group.child(
                toggle()
                    .pressed(chosen)
                    .accessibility_label(mode_name(mode))
                    .on_change(move |_: &bool| {
                        modes.drag.set(None);
                        modes.editing.set(Some(mode));
                    })
                    .flex_1()
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .pressed_style(|s| s.bg(move || theme().background).shadow_sm())
                    .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                    .child(
                        view()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded_full()
                            .bg(move || accent(mode)),
                    )
                    .child(
                        text(mode_name(mode))
                            .text_size(px(13.0))
                            .text_color(move || {
                                if chosen() {
                                    theme().popover_foreground
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                    ),
            )
        },
    )
}

/// What is on `mode`'s toolbar, a row each. A row's name can be dragged up or down to move it; its arrow buttons do
/// the same from the keyboard.
fn on_toolbar(
    modes: Modes,
    mode: Mode,
    toolbar: &Toolbar,
    pack: IconPack,
    sizing: ListSizing,
) -> impl IntoElement {
    let count = toolbar.items().len();
    let heading = text(t!("toolbar.on_toolbar", mode = mode_name(mode)))
        .flex_shrink_0()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().muted_foreground);
    let container = match sizing {
        ListSizing::Bounded => view().gap_1(),
        ListSizing::FillPanel => view()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .gap_1(),
    };
    if count == 0 {
        return container.child(heading).child(
            text(t!("toolbar.none_yet"))
                .py_2()
                .text_size(px(13.0))
                .text_color(move || theme().muted_foreground),
        );
    }
    let rows = toolbar
        .items()
        .iter()
        .enumerate()
        .fold(view().gap(px(0.0)), |rows, (at, item)| {
            rows.child(toolbar_row(modes, mode, at, count, item, pack))
        });
    let drag = modes.drag;
    let body = rows
        .on_mouse_move(move |event: &MouseEvent| {
            let Some(mut moving) = drag.get_untracked() else {
                return;
            };
            if event.pressed_button.is_none() {
                drag.set(None);
                return;
            }
            let rows = ((event.page_position.y.0 - moving.start_y) / ROW_HEIGHT).round() as isize;
            let to = (moving.from as isize + rows).clamp(0, count as isize - 1) as usize;
            if to != moving.to {
                moving.to = to;
                drag.set(Some(moving));
            }
        })
        .on_mouse_up(move |_: &MouseEvent| {
            if let Some(moving) = drag.get_untracked() {
                drag.set(None);
                if moving.to != moving.from {
                    modes.edit(mode, |toolbar| toolbar.move_item(moving.from, moving.to));
                }
            }
        });
    let list = match sizing {
        ListSizing::Bounded => scroll().max_h(px(ROW_HEIGHT * 6.0)).child(body),
        ListSizing::FillPanel => scroll().flex_1().min_h(px(0.0)).child(body),
    };
    container.child(heading).child(list)
}

fn toolbar_row(
    modes: Modes,
    mode: Mode,
    at: usize,
    count: usize,
    item: &Item,
    pack: IconPack,
) -> impl IntoElement {
    let (name, icon_key) = match item {
        Item::Command(name) => (
            commands::find(name)
                .map(commands::label)
                .unwrap_or_default(),
            Some(name.as_str()),
        ),
        Item::Separator => (t!("toolbar.separator"), None),
    };
    let separator = *item == Item::Separator;
    let drag = modes.drag;
    let lifted = move || drag.with(|d| d.is_some_and(|d| d.from == at));
    let landing = move || drag.with(|d| d.is_some_and(|d| d.to == at && d.from != at));
    let mut handle = view()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .flex_row()
        .items_center()
        .gap_2()
        .on_press_down(move |event: &PressEvent| {
            drag.set(Some(Drag {
                from: at,
                start_y: event.page_position.y.0,
                to: at,
            }));
        })
        // A grip: the row's name is where it is picked up.
        .child(
            text("⠿")
                .text_size(px(13.0))
                .text_color(move || theme().muted_foreground),
        );
    if let Some(el) = icon_key.and_then(|key| {
        let jewel = semantic_toolbar_icon_color(key, IconColorState::Normal);
        let live = modes.live;
        mode_toolbar_icon(pack, key, 15.0, move || {
            if active_color_mode(live).is_luminous() {
                jewel
            } else {
                theme().popover_foreground
            }
        })
    }) {
        handle = handle.child(el);
    }
    handle = handle.child(
        text(name.clone())
            .flex_1()
            .min_w(px(0.0))
            .truncate()
            .text_size(px(13.0))
            .text_color(move || {
                if separator {
                    theme().muted_foreground
                } else {
                    theme().popover_foreground
                }
            }),
    );
    let mut row = view()
        .h(px(ROW_HEIGHT))
        .flex_row()
        .items_center()
        .gap_2()
        .px_2()
        .rounded(px(6.0))
        .border_t(px(2.0))
        .border_t_color(move || {
            if landing() {
                accent(mode)
            } else {
                theme().popover
            }
        })
        .bg(move || {
            if lifted() {
                theme().accent
            } else {
                theme().popover
            }
        })
        .child(handle);
    if at > 0 {
        row = row.child(minimal_row_button(
            RowActionIcon::MoveUp,
            t!("toolbar.move_up", name = name.clone()),
            move || modes.edit(mode, |toolbar| toolbar.move_item(at, at - 1)),
        ));
    }
    if at + 1 < count {
        row = row.child(minimal_row_button(
            RowActionIcon::MoveDown,
            t!("toolbar.move_down", name = name.clone()),
            move || modes.edit(mode, |toolbar| toolbar.move_item(at, at + 1)),
        ));
    }
    row.child(minimal_row_button(
        RowActionIcon::Remove,
        t!("toolbar.remove", name = name),
        move || modes.edit(mode, |toolbar| toolbar.remove(at)),
    ))
}

/// The commands that could go on `mode`'s toolbar, filtered by what the reader types, and a separator.
fn addable(
    modes: Modes,
    mode: Mode,
    toolbar: &Toolbar,
    pack: IconPack,
    typed: Signal<String>,
    sizing: ListSizing,
) -> impl IntoElement {
    let missing: Vec<CommandId> = COMMANDS
        .iter()
        .filter(|command| !command.id.is_hidden_unfinished() && !toolbar.contains(command.name))
        .map(|command| command.id)
        .collect();
    let rows = missing.into_iter().fold(view(), |rows, id| {
        let label = commands::label(id);
        let matches = {
            let label = label.to_lowercase();
            move || typed.with(|typed| label.contains(typed.trim().to_lowercase().as_str()))
        };
        let name = COMMANDS
            .iter()
            .find(|command| command.id == id)
            .map_or("", |command| command.name);
        rows.child(when(matches, move || {
            let mut row = view().h(px(32.0)).flex_row().items_center().gap_2().px_2();
            let jewel = semantic_toolbar_icon_color(name, IconColorState::Normal);
            let live = modes.live;
            if let Some(el) = mode_toolbar_icon(pack, name, 15.0, move || {
                if active_color_mode(live).is_luminous() {
                    jewel
                } else {
                    theme().popover_foreground
                }
            }) {
                row = row.child(el);
            }
            row.child(
                text(label.clone())
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(move || theme().popover_foreground),
            )
            .child(bar_text_button(
                t!("toolbar.add"),
                t!("toolbar.add_named", name = label.clone()),
                move || modes.edit(mode, |toolbar| toolbar.add(name)),
            ))
        }))
    });
    let container = match sizing {
        ListSizing::Bounded => view().gap_1(),
        ListSizing::FillPanel => view()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .gap_1(),
    };
    let list = match sizing {
        ListSizing::Bounded => scroll().max_h(px(160.0)).child(rows),
        ListSizing::FillPanel => scroll().flex_1().min_h(px(0.0)).child(rows),
    };
    container
        .child(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text(t!("toolbar.add_heading"))
                        .flex_1()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                )
                .child(bar_text_button(
                    t!("toolbar.add_separator"),
                    t!("toolbar.add_separator"),
                    move || modes.edit(mode, Toolbar::add_separator),
                )),
        )
        .child(
            input()
                .flex_shrink_0()
                .w_full()
                .value(move || typed.get())
                .on_change(move |text: &str| typed.set(text.to_owned()))
                .placeholder(t!("toolbar.search"))
                .label(t!("toolbar.search"))
                .h(px(32.0))
                .px_2()
                .rounded(px(6.0))
                .border_1()
                .border_color(move || theme().input)
                .focus(|s| s.border_color(move || theme().ring))
                .bg(move || theme().background)
                .text_size(px(13.0))
                .text_color(move || theme().foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().foreground)),
        )
        .child(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_toolbars_name_only_commands_that_exist() {
        for mode in Mode::ALL {
            let toolbar = default_toolbar(mode);
            assert_eq!(
                toolbar.to_text(),
                default_words(mode).join(" "),
                "{mode:?}'s toolbar names a command the table lacks"
            );
        }
    }

    #[test]
    fn read_and_present_show_only_their_own_tools() {
        let read = default_toolbar(Mode::Read);
        let present = default_toolbar(Mode::Present);
        assert!(read.contains("view.zoom_in") && !read.contains("go.first_page"));
        assert!(present.contains("go.first_page") && !present.contains("view.zoom_in"));
        let write = default_toolbar(Mode::Write);
        assert!(write.contains("ink.eraser_stroke") && !write.contains("view.zoom_in"));
        let study = default_toolbar(Mode::Study);
        assert!(study.contains("study.daily_review") && !study.contains("view.zoom_in"));
        let markdown = default_toolbar(Mode::Markdown);
        assert!(markdown.contains("markdown.mode.read") && !markdown.contains("view.zoom_in"));
    }

    #[test]
    fn compute_visible_prefix_keeps_all_inline_when_width_fits() {
        let units = vec![
            MeasuredUnit {
                range: 0..1,
                is_separator: false,
                width_px: 34.0,
            },
            MeasuredUnit {
                range: 1..2,
                is_separator: false,
                width_px: 34.0,
            },
            MeasuredUnit {
                range: 2..3,
                is_separator: false,
                width_px: 34.0,
            },
        ];
        // 3 * 34 + 2 * 4 = 110 pt fits inside 110 pt with no overflow menu.
        let part = compute_visible_prefix(&units, 3, 110.0, 34.0);
        assert_eq!(
            part,
            ToolbarPartition {
                inline_end: 3,
                overflow_start: 3,
            }
        );
    }

    #[test]
    fn compute_visible_prefix_reserves_more_button_and_trims_trailing_separator() {
        let units = vec![
            MeasuredUnit {
                range: 0..2,
                is_separator: false,
                width_px: 132.0,
            },
            MeasuredUnit {
                range: 2..3,
                is_separator: true,
                width_px: RULE_WIDTH_PX,
            },
            MeasuredUnit {
                range: 3..4,
                is_separator: false,
                width_px: 34.0,
            },
            MeasuredUnit {
                range: 4..5,
                is_separator: false,
                width_px: 34.0,
            },
        ];
        // Available = 190 pt -> prefix_budget = 190 - 34 - 4 = 152 pt.
        // Unit 0 (132) + gap (4) + Unit 1 sep (9) = 145 <= 152, Unit 2 (145 + 4 + 34 = 183) overflows.
        // Trailing separator at index 1 must be trimmed before the More button.
        let part = compute_visible_prefix(&units, 5, 190.0, 34.0);
        assert_eq!(
            part,
            ToolbarPartition {
                inline_end: 2,
                overflow_start: 3,
            }
        );
    }

    #[test]
    fn compute_visible_prefix_handles_ultra_narrow_host_cleanly() {
        let units = vec![
            MeasuredUnit {
                range: 0..2,
                is_separator: false,
                width_px: 132.0,
            },
            MeasuredUnit {
                range: 2..3,
                is_separator: false,
                width_px: 34.0,
            },
        ];
        let part = compute_visible_prefix(&units, 3, 60.0, 34.0);
        assert_eq!(
            part,
            ToolbarPartition {
                inline_end: 0,
                overflow_start: 0,
            }
        );
    }

    #[test]
    fn mode_bar_metrics_keep_compact_spacing_and_selected_inset() {
        // Bottom accent border is 0.7 pt (0.9333 px at 96 DPI).
        assert!(((MODE_BAR_BORDER_PX * 72.0 / 96.0) - 0.7).abs() < 1e-4);

        // Default 18 px icon: 1.75 px vertical inset (65% reduction from 5 px) and 2.5 px
        // top/bottom icon clearance (75% reduction from 10 px).
        assert!((toolbar_button_height_px(18.0) - 21.5).abs() < 1e-4);
        assert!((toolbar_icon_button_width_px(18.0) - 21.5).abs() < 1e-4);
        assert!((mode_toggle_width_px(18.0) - 22.0).abs() < 1e-4);
        assert!((mode_bar_height_px(18.0) - (23.0 + MODE_BAR_BORDER_PX)).abs() < 1e-4);

        // 24 px icon: selected box fits cleanly inside inner bar height (29 px) with hairline room.
        assert!((toolbar_button_height_px(24.0) - 27.5).abs() < 1e-4);
        assert!((mode_toggle_width_px(24.0) - 28.0).abs() < 1e-4);
        assert!((mode_bar_height_px(24.0) - (29.0 + MODE_BAR_BORDER_PX)).abs() < 1e-4);

        // Zoom % box insets are 25% tighter on all four sides (top, bottom, left, right).
        let (box_h_24, font_24, pad_x_24, _) = zoom_box_metrics(24.0);
        let prev_pad_24 = (toolbar_button_height_px(24.0) - font_24 * 1.15) * 0.5;
        assert!(((box_h_24 - font_24 * 1.15) * 0.5 - prev_pad_24 * 0.75).abs() < 1e-4);
        assert!((pad_x_24 - prev_pad_24.clamp(4.0, 6.5) * 0.75).abs() < 1e-4);

        for icon_px in [14.0_f32, 16.0, 18.0, 20.0, 24.0, 28.0, 32.0, 36.0] {
            let inner = mode_bar_height_px(icon_px) - MODE_BAR_BORDER_PX;
            let btn_h = toolbar_button_height_px(icon_px);
            assert!(
                inner > btn_h,
                "inner bar height ({inner}) must stay strictly taller than button height ({btn_h}) at {icon_px}px"
            );
            assert!(
                btn_h > icon_px,
                "button height ({btn_h}) must enclose icon ({icon_px})"
            );
            let (z_h, _, _, _) = zoom_box_metrics(icon_px);
            assert!(
                z_h < btn_h,
                "tightened zoom box height ({z_h}) must be more compact than full button height ({btn_h}) at {icon_px}px"
            );
        }
    }
}
