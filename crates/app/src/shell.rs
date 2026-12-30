//! The window's shell (plan §10.1): a title bar of the app's own over a dock area, with the document in the center,
//! the sidebar on the left and the inspector on the right, and the command palette over it all. Every action here
//! is a command from [`crate::commands`], reachable from a button, its shortcut and the palette (plan §2.1, rule 3).
//!
//! The tab strip (R.12) takes the title bar's left; the workspace switcher and the icon rail of §10.1 come with
//! their features (W.1, R.13). The document area is the split view's grid of panes ([`crate::panes`]): the tab
//! strip, the page button, the sidebar's panels and every command are the active pane's (V.5).
//!
//! Every window of the app has this shell (W.8): [`shell`] is the main window's and does what the app does once (the
//! theme, the language, the windows of the last run); [`open_workspace_window`] opens another on a workspace of its
//! own. What they share is [`App`].
//!
//! The pages take the keyboard focus when a document opens and when the reader presses on them; keys scoped to the
//! pages ([`crate::keymap::Scope::Page`]) work while they have it. In full screen (R.19) the title bar and the docks
//! hide ([`FullScreen`]).

pub(crate) mod ai_ui;
pub(crate) mod all_tools_panels;
pub(crate) mod all_tools_ui;
pub(crate) mod app_menu;
pub(crate) mod control_channel;
pub(crate) mod ecosystem_ui;
pub(crate) mod forms_sign_ui;
pub(crate) mod library_ui;
pub(crate) mod page_organizer_ui;
pub(crate) mod pro_pdf_ui;
pub(crate) mod reading_extra;
pub(crate) mod security_ui;

use std::cell::Cell;

use ecclesia_store::workspace::WorkspaceId;
use ecclesia_store::workspaces::Workspace;
use nsh_base::dock::{DockAreaLayout, DockLayout};
use nsh_base::{CommandEntry, HandleEdge, alert_dialog, button, command, resize_handle, theme};
use nsh_core::desktop::{QuitMode, TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{
    OpenChange, WindowRef, current_window, on_last_window_closed, open_window, quit, set_quit_mode,
};
use nsh_core::element::{create_root, next_frame};
use nsh_core::geometry::Axis;
use nsh_core::platform::Appearance;

use nsh_core::JsonValue;
use nsh_core::prelude::*;

use self::app_menu::ShellIcon;

use crate::annotate::guides::GuideKind;
use crate::annotate::{Kind, Placing};
use crate::bookmarks::{self, BookmarkAction};
use crate::commands::{self, CommandId, MarkdownCommand};
use crate::find::FindAction;
use crate::full_screen::FullScreen;
use crate::goto;
use crate::links;
use crate::list_dialog::{list_dialog, style};
use crate::modes::{self, Modes};
use crate::notebooks;
use crate::onboarding::{self, Onboarding};
use crate::outline::{self, OutlineAction};
use crate::panes::{self, FileDrag, Pane, PaneAction, Panes, Place, Shared};
use crate::present_ui;
use crate::print::{Printing, print_strip};
use crate::reading::Reading;
use crate::reading_theme_bar::reading_theme_bar;
use crate::recent::RecentState;
use crate::settings;
use crate::settings_window::SettingsWindow;
use crate::study_ui;
use crate::tabs;
use crate::theme as themes;
use crate::thumbnails;
use crate::workspaces::{self, MAIN, Workspaces};
use ecclesia_features::annotate::lasso;
use ecclesia_features::annotate::shapes::Kind as ShapeKind;
use ecclesia_features::modes::Mode;
use ecclesia_features::present::{ActivePointerTool, ScreenBlank, WhiteboardBackground};

/// Settings key for the optional maximum left viewer sidebar width as a percentage of window width
/// (`None` = default 33%). Dragging the sidebar edge cannot exceed this cap.
pub(crate) const SIDEBAR_MAX_WIDTH_PCT: &str = "sidebar_max_width_pct";

/// Settings key for the optional left viewer sidebar height in pixels (`None` = full height).
pub(crate) const SIDEBAR_HEIGHT_PX: &str = "sidebar_height_px";

/// Width of the thin vertical left icon rail.
const LEFT_RAIL_WIDTH: f32 = 38.0;

/// Default initial width of the expandable left sidebar drawer.
pub(crate) const LEFT_DRAWER_DEFAULT_WIDTH: f32 = 260.0;

/// Minimum user-resized width of the expandable left sidebar drawer.
pub(crate) const LEFT_DRAWER_MIN_WIDTH: f32 = 180.0;

/// Default maximum percentage of total app window width that the left sidebar may be dragged to.
pub(crate) const LEFT_DRAWER_DEFAULT_MAX_PCT: f32 = 33.0;

/// Minimum configurable percentage cap for left sidebar width.
pub(crate) const LEFT_DRAWER_MIN_MAX_PCT: f32 = 15.0;

/// Maximum configurable percentage cap for left sidebar width.
pub(crate) const LEFT_DRAWER_MAX_MAX_PCT: f32 = 60.0;

/// Minimum user-configured height of the left viewer sidebar in pixels.
pub(crate) const SIDEBAR_MIN_HEIGHT_PX: f32 = 200.0;

/// Maximum user-configured height of the left viewer sidebar in pixels.
pub(crate) const SIDEBAR_MAX_HEIGHT_PX: f32 = 2400.0;

/// Width of the docked right vertical sidebar.
const RIGHT_SIDEBAR_WIDTH: f32 = 290.0;

/// A workspace window's size before the platform keeps one of its own (W.8).
const WINDOW_SIZE: (f32, f32) = (1100.0, 800.0);

/// The main window's size the first time it opens, in points; after that it opens where it was left.
const MAIN_WINDOW_SIZE: (f32, f32) = (1280.0, 800.0);

/// Maximum left viewer sidebar width percentage from `settings`, defaulting to
/// [`LEFT_DRAWER_DEFAULT_MAX_PCT`] (`33%`) and clamped to `15..=60`.
pub(crate) fn configured_sidebar_max_pct(settings: &settings::Settings) -> f32 {
    let Some(value) = settings.number(SIDEBAR_MAX_WIDTH_PCT) else {
        return LEFT_DRAWER_DEFAULT_MAX_PCT;
    };
    if !value.is_finite() || value <= 0.0 {
        return LEFT_DRAWER_DEFAULT_MAX_PCT;
    }
    (value as f32).clamp(LEFT_DRAWER_MIN_MAX_PCT, LEFT_DRAWER_MAX_MAX_PCT)
}

/// Optional user-configured left viewer sidebar height from `settings`, clamped to
/// `SIDEBAR_MIN_HEIGHT_PX..=SIDEBAR_MAX_HEIGHT_PX`.
pub(crate) fn configured_sidebar_height(settings: &settings::Settings) -> Option<f32> {
    let value = settings.number(SIDEBAR_HEIGHT_PX)?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some((value as f32).clamp(SIDEBAR_MIN_HEIGHT_PX, SIDEBAR_MAX_HEIGHT_PX))
}

/// Maximum user-resized width of the expandable left sidebar drawer for a window of `window_width`
/// points at `max_pct` percent (default `33%`), never narrower than [`LEFT_DRAWER_DEFAULT_WIDTH`].
pub(crate) fn left_drawer_max_width(window_width: f32, max_pct: f32) -> f32 {
    let width = if window_width.is_finite() && window_width > 1.0 {
        window_width
    } else {
        MAIN_WINDOW_SIZE.0
    };
    let frac = if max_pct.is_finite() {
        max_pct.clamp(LEFT_DRAWER_MIN_MAX_PCT, LEFT_DRAWER_MAX_MAX_PCT) / 100.0
    } else {
        LEFT_DRAWER_DEFAULT_MAX_PCT / 100.0
    };
    (width * frac).max(LEFT_DRAWER_DEFAULT_WIDTH)
}

/// Live width of `window_ref` in points (subscribes reactively via [`WindowRef::state`]),
/// falling back to the ambient viewport size and then [`MAIN_WINDOW_SIZE`] until bounds arrive.
#[must_use]
fn current_window_width(window_ref: &WindowRef) -> f32 {
    window_ref
        .state()
        .map(|s| {
            if s.content_bounds.size.width.0 > 1.0 {
                s.content_bounds.size.width.0
            } else {
                s.bounds.size.width.0
            }
        })
        .filter(|w| w.is_finite() && *w > 1.0)
        .or_else(|| {
            let surface_w = window().width.0;
            (surface_w.is_finite() && surface_w > 1.0).then_some(surface_w)
        })
        .unwrap_or(MAIN_WINDOW_SIZE.0)
}

/// Window width threshold (in points) below which the title bar tightens gaps and grip space so
/// open tabs keep comfortable room on narrow (`750 px`) windows.
const NARROW_TITLE_BAR_WIDTH_PX: f32 = 960.0;

/// Reloads the active tab's document from disk, confirming before discarding unsaved PDF edits.
pub(crate) fn reload_pdf_document(pane: Pane, owner: Owner) {
    if pane.markdown.reload_from_disk() {
        return;
    }
    let Some(path) = untracked(|| pane.tabs.shown_path()) else {
        return;
    };
    let resolved = crate::expdf::resolve_open_path(&path);
    if !pane.editing.has_unsaved_changes(&resolved) {
        perform_pdf_reload(pane, &resolved);
        return;
    }
    let display_name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let dialog = alert_dialog()
        .title(t!("reload.unsaved.title", name = display_name))
        .description(t!("reload.unsaved.detail"))
        .cancel("cancel", t!("reload.unsaved.cancel"))
        .destructive("reload", t!("reload.unsaved.confirm"))
        .close_on_backdrop_press(true)
        .close_on_escape(true);
    owner.run(|| {
        spawn(async move {
            match dialog.show().await {
                Ok(result) if result.action.as_deref() == Some("reload") => {
                    perform_pdf_reload(pane, &resolved);
                }
                Ok(_) => {}
                Err(err) => {
                    log::warn!("reload: cannot show unsaved confirmation dialog: {err}");
                }
            }
        });
    });
}

/// Executes an immediate disk reload of `resolved` and refreshes `pane`'s canvas and edit state.
fn perform_pdf_reload(pane: Pane, resolved: &std::path::Path) {
    match ecclesia_core::shared::registry().reload(resolved) {
        Ok(_) => {
            pane.editing.on_external_reload(resolved);
            pane.canvas.command("reload", JsonValue::Null);
        }
        Err(err) => {
            log::warn!("reload: cannot reload {}: {err}", resolved.display());
            pane.canvas.command("reload", JsonValue::Null);
        }
    }
}

/// Minimum right-side title-bar padding reserved on Windows for the native caption buttons (`−`, `□`, `×`).
const WINDOWS_CAPTION_MIN_RIGHT_PX: f32 = 142.0;

/// How often the system's high contrast is looked at (U.4).
const SYSTEM_CONTRAST_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Side panels shown in the left icon rail drawer or right inspector sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    /// The pages, as thumbnails (R.5).
    Pages,
    /// The document's table of contents (§11.14).
    Outline,
    /// The reader's own bookmarks in the document (B.6).
    Bookmarks,
    /// What the find bar found, with the words round each hit (F.1).
    Results,
    /// Active selection properties and comment editor.
    Inspector,
    /// Every annotation of the document, filtered and searched (A.14).
    Annotations,
}

/// Settings key selecting the display label for the personal saved-places sidebar panel
/// (`favorites` [default], `saved_places`, or `starred`).
pub(crate) const SIDEBAR_FAVORITES_LABEL: &str = "sidebar_favorites_label";

/// Configurable display label for the personal saved-places panel on the left sidebar (the PDF's
/// embedded outline/TOC is shown as **Bookmarks**).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FavoritesLabelStyle {
    /// Option 1 (default): "Favorites" (familiar default label for personal saved places).
    #[default]
    Favorites,
    /// Option 2: "Saved Places" (distinguishes saved pages inside a document from favorite files).
    SavedPlaces,
    /// Option 2 concise variant: "Starred" (matches the star icon directly).
    Starred,
}

impl FavoritesLabelStyle {
    /// All selectable label styles in Settings display order.
    pub(crate) const ALL: [Self; 3] = [Self::Favorites, Self::SavedPlaces, Self::Starred];

    /// Parses a persisted setting string into a [`FavoritesLabelStyle`], defaulting to [`Self::Favorites`].
    pub(crate) fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("saved_places") => Self::SavedPlaces,
            Some("starred") => Self::Starred,
            _ => Self::Favorites,
        }
    }

    /// Value stored in `settings.toml`, or `None` for the default (`Favorites`).
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::Favorites => None,
            Self::SavedPlaces => Some("saved_places"),
            Self::Starred => Some("starred"),
        }
    }

    /// Reads the active [`FavoritesLabelStyle`] from `settings`.
    pub(crate) fn from_settings(settings: &crate::settings::Settings) -> Self {
        Self::parse(settings.text(SIDEBAR_FAVORITES_LABEL))
    }

    /// Localization key for this option inside Settings.
    pub(crate) const fn settings_option_key(self) -> &'static str {
        match self {
            Self::Favorites => "settings.sidebar_favorites_label.favorites",
            Self::SavedPlaces => "settings.sidebar_favorites_label.saved_places",
            Self::Starred => "settings.sidebar_favorites_label.starred",
        }
    }

    /// Localization key for the sidebar rail tooltip, drawer header, and empty-state heading.
    pub(crate) const fn panel_title_key(self) -> &'static str {
        match self {
            Self::Favorites => "panel.bookmarks",
            Self::SavedPlaces => "panel.bookmarks.saved_places",
            Self::Starred => "panel.bookmarks.starred",
        }
    }

    /// Localization key for the empty-state hint when no document is open.
    pub(crate) const fn empty_hint_key(self) -> &'static str {
        match self {
            Self::Favorites => "bookmark.empty",
            Self::SavedPlaces => "bookmark.empty.saved_places",
            Self::Starred => "bookmark.empty.starred",
        }
    }
}

/// Pinned panels on the thin vertical left icon rail, top to bottom.
impl Panel {
    const LEFT_RAIL: [Self; 5] = [
        Self::Outline,
        Self::Pages,
        Self::Bookmarks,
        Self::Annotations,
        Self::Results,
    ];

    /// Tabs offered in the right vertical sidebar header.
    const RIGHT_TABS: [Self; 3] = [Self::Inspector, Self::Annotations, Self::Results];

    /// Its rail / header label.
    fn title(self, live: settings::Live) -> String {
        match self {
            Self::Pages => t!("panel.pages"),
            Self::Outline => t!("panel.outline"),
            Self::Bookmarks => t!(live
                .read(FavoritesLabelStyle::from_settings)
                .panel_title_key()),
            Self::Results => t!("panel.results"),
            Self::Inspector => t!("panel.inspector"),
            Self::Annotations => t!("panel.annotations"),
        }
    }

    /// The monochrome shell icon representing this panel on the thin left rail.
    fn rail_icon(self) -> ShellIcon {
        match self {
            Self::Outline => ShellIcon::RailBookmarks,
            Self::Pages => ShellIcon::RailPages,
            Self::Bookmarks => ShellIcon::RailFavorites,
            Self::Annotations | Self::Inspector => ShellIcon::RailAnnotations,
            Self::Results => ShellIcon::RailSearch,
        }
    }

    /// The heading of its empty state.
    fn heading(self, live: settings::Live) -> String {
        self.title(live)
    }

    /// The line under the heading: the one next step it teaches (plan §10.3).
    fn hint(self, live: settings::Live) -> String {
        match self {
            Self::Pages => t!("pages.empty"),
            Self::Outline => t!("outline.empty"),
            Self::Bookmarks => t!(live
                .read(FavoritesLabelStyle::from_settings)
                .empty_hint_key()),
            Self::Results => t!("find.no_document"),
            Self::Inspector => t!("inspector.empty"),
            Self::Annotations => t!("annotations.no_document"),
        }
    }
}

/// Reactive state controlling the left icon rail, expandable drawer, and right vertical sidebar.
#[derive(Clone, Copy)]
struct SidebarState {
    /// Whether the left icon rail (and any expanded drawer) is visible.
    left_rail_visible: Signal<bool>,
    /// Currently expanded panel in the wide left drawer, or `None` for rail-only mode.
    left_expanded: Signal<Option<Panel>>,
    /// Current width of the expanded left drawer in points.
    left_drawer_width: Signal<f32>,
    /// Thumbnail zoom multiplier in the Pages sidebar (`Ctrl+Scroll` / `Ctrl+=` / `Ctrl+-`).
    left_thumb_scale: Signal<f32>,
    /// Active drag state `(start_page_x, start_width)` while resizing the left drawer.
    left_drag_start: Signal<Option<f32>>,
    /// Whether the right vertical sidebar is open.
    right_open: Signal<bool>,
    /// Active panel tab shown in the right vertical sidebar.
    right_panel: Signal<Panel>,
    /// Whether keyboard focus is currently inside the expanded left drawer (e.g. Outline/Bookmarks list).
    left_drawer_focused: Signal<bool>,
    /// Whether keyboard focus is currently inside the right vertical sidebar.
    right_sidebar_focused: Signal<bool>,
}

/// Whether `panel` has its own dedicated arrow-key / list-editing keyboard shortcuts (`Outline`
/// tree navigation and `Bookmarks` list navigation). Other panels (`Pages`, `Annotations`,
/// `Results`, `Inspector`) should never block document arrow-key scrolling when clicked (text
/// fields inside them are already protected automatically by `When::Auto`).
fn panel_uses_arrow_keys(panel: Panel) -> bool {
    matches!(panel, Panel::Outline | Panel::Bookmarks)
}

/// What every window of the app shares (W.8): the settings, the recent files, the theme picked and the list of
/// workspaces.
#[derive(Clone, Copy)]
pub(crate) struct App {
    pub(crate) live: settings::Live,
    pub(crate) recent: RecentState,
    pub(crate) workspace_list: Signal<Vec<Workspace>>,
    /// The pickers keep their choice in the settings file; the root starts with it (`crate::root`).
    theme_choice: Signal<themes::ThemeChoice>,
    /// Number of open shell windows (main + workspace windows); quitting runs when the last closes.
    open_windows: Stored<usize>,
    /// All open shell windows' pane grids `(window_no, panes)` so pre-restart saves check every
    /// window (main and secondary workspace windows), not only the main window.
    open_panes: Stored<Vec<(workspaces::WindowNo, Panes)>>,
    /// Standalone Settings window handle owned by `"main"`, closed when `"main"` closes.
    main_settings: Stored<Option<SettingsWindow>>,
    /// Shared offline-by-default OTA updater controller and standalone Update window.
    updater: crate::updater::UpdaterState,
}

/// Reactive window-level tool state shared between [`window_shell`] and [`crate::panes::grid`] via context.
#[derive(Clone, Copy)]
pub(crate) struct CanvasTools {
    /// Active sticky text-markup mode (`"highlight" | "underline" | "squiggly" | "strikeout" | "replace" | "insert" | "note"`).
    pub(crate) sticky_markup: Signal<Option<&'static str>>,
    /// Pro PDF UI controller for reactive `presentCad`, `measureMode`, and `measurePoints` forwarding.
    pub(crate) pro_pdf: pro_pdf_ui::ProPdfUiState,
    /// Forms & Digital Signatures controller shared with the on-page interactive forms overlay.
    pub(crate) forms_sign: forms_sign_ui::FormsSignUiState,
    /// Live settings handle for `pro_pdf.is_cad_active(live)`.
    pub(crate) live: settings::Live,
}

/// Maps a canvas text-markup command name to the locked `"stickyMarkup"` canvas prop identifier.
fn sticky_markup_key(name: &str) -> Option<&'static str> {
    match name {
        "highlight" => Some("highlight"),
        "underline" => Some("underline"),
        "squiggly" => Some("squiggly"),
        "strikeOut" => Some("strikeout"),
        "replaceText" => Some("replace"),
        "insertText" => Some("insert"),
        "noteSelection" => Some("note"),
        _ => None,
    }
}

/// Which window a shell is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// The main window: later launches' files come to it, and the guide opens in it (U.9).
    Main,
    /// A workspace's window (W.8).
    Workspace,
}

/// The main window's shell, and what the app does once: following the theme, the language and the system's
/// contrast, and opening the workspace windows of the last run (W.8).
pub(crate) fn shell() -> impl IntoElement {
    crate::ui_theme_bridge::provide_ecclesia_nsh_ui_theme();
    set_quit_mode(QuitMode::LastWindowClosed);
    on_last_window_closed(quit);
    let live = settings::Live::new();
    // Keep shell_icon synchronized with the active Kubai/toolbar icon pack on startup and live.
    crate::toolbar_icons::sync_active_icon_pack(untracked(|| {
        crate::toolbar_icons::active_pack(live)
    }));
    effect(move || {
        crate::toolbar_icons::sync_active_icon_pack(crate::toolbar_icons::active_pack(live));
    });
    let app = App {
        live,
        recent: RecentState::new(),
        workspace_list: workspaces::shared_list(),
        theme_choice: signal(themes::saved()),
        open_windows: stored(1),
        open_panes: stored(Vec::new()),
        main_settings: stored(None),
        updater: crate::updater::UpdaterState::new(live),
    };
    let theme_choice = app.theme_choice;
    // An edit of the settings file changes the theme and UI font too.
    effect(move || {
        let saved = live.read(themes::ThemeChoice::from_settings);
        let followed = live.read(themes::follow_system);
        let font_changed = live.read(themes::sync_ui_font_family);
        if saved != untracked(|| theme_choice.get()) {
            theme_choice.set(saved);
            themes::apply(saved);
        } else if followed || font_changed {
            themes::apply(saved);
        }
    });
    // Live UI font size and overall interface zoom (50%..=300%).
    effect(move || live.read(themes::apply_ui_scaling));
    // The reader's language (U.7), from the settings file as it changes.
    effect(move || live.read(crate::l10n::apply));
    // Live Main App Icon (S1 default + App T1 / T1 Inscribed / G1 / G1 Inscribed) without restart.
    effect(move || crate::app_icon::apply_current_window_icon(live));
    // The system's high contrast, turned on or off while the app runs (U.4).
    // shortcut: a look every two seconds; listen for WM_SETTINGCHANGE if NSH's host ever passes it on.
    set_interval(SYSTEM_CONTRAST_POLL, move || {
        if themes::follow_system(&settings::shared()) {
            themes::apply(untracked(|| theme_choice.get()));
        }
    });
    let (shown, restored) = workspaces::opening();
    let panes = Panes::new(live, app.recent, restored);
    let _ = app.open_panes.try_with(|list| list.push((MAIN, panes)));
    let workspaces = Workspaces::new(app, panes, shown, MAIN);
    // W.8: the windows open when the app last quit, once the main window is up.
    spawn(async move {
        next_frame().await;
        for id in workspaces::reopened(shown) {
            open_workspace_window(app, id);
        }
    });
    let main_closed = Cell::new(false);
    // NSH 0.7's window model: the app host never shows, so the main window is declared like the others, and opens
    // where the reader left it.
    nsh_core::element::desktop::window()
        .id("main")
        .title("Ecclesia PDF".to_owned())
        .default_size(size(px(MAIN_WINDOW_SIZE.0), px(MAIN_WINDOW_SIZE.1)))
        .restore_bounds(true)
        .on_open_change(move |event: &OpenChange| {
            if !event.open && !main_closed.replace(true) {
                let _ = app
                    .open_panes
                    .try_with(|list| list.retain(|(no, _)| *no != MAIN));
                panes.windows().close_all();
                if let Some(settings_win) = app.main_settings.try_with(Option::take).flatten() {
                    settings_win.close();
                }
                app.updater.close_window();
                for pane in panes.slots() {
                    crate::markdown_view::flush_pane_markdown_drafts(pane.tabs);
                    pane.editing.save_sync();
                }
                let remaining = app
                    .open_windows
                    .try_with(|count| {
                        *count = count.saturating_sub(1);
                        *count
                    })
                    .unwrap_or(0);
                if remaining == 0 {
                    crate::markdown_view::save_all_drafts_sync();
                    quit();
                }
            }
        })
        .content(move || {
            workspaces.set_window(current_window());
            window_shell(app, panes, workspaces, Role::Main)
        })
}

/// Opens workspace `id` in a window of its own (W.8), with every part of the main window. The caller checked that no
/// window shows it.
pub(crate) fn open_workspace_window(app: App, id: WorkspaceId) {
    let no = workspaces::next_window();
    // The window's panes and workspaces live until its content goes (the cleanup below), not with the window that
    // opened it; they are made out here so its closing can still save them.
    let (owner, (panes, workspaces)) = create_root(move || {
        let restored = crate::session::load(id).unwrap_or_default();
        let panes = Panes::new(app.live, app.recent, restored);
        (panes, Workspaces::new(app, panes, id, no))
    });
    let closed = Cell::new(false);
    let opened = open_window(
        nsh_core::element::desktop::window()
            .id(format!("workspace-{no}"))
            .title(move || {
                let name = workspaces
                    .shown()
                    .map(|w| workspaces::display_name(&w))
                    .unwrap_or_default();
                t!("workspace.window_name", name = name)
            })
            .default_size(size(px(WINDOW_SIZE.0), px(WINDOW_SIZE.1)))
            // However it closes, its tabs are saved and its workspace is free.
            .on_open_change(move |event: &OpenChange| {
                if !event.open && !closed.replace(true) {
                    let _ = app
                        .open_panes
                        .try_with(|list| list.retain(|(w, _)| *w != no));
                    workspaces.close();
                    let remaining = app
                        .open_windows
                        .try_with(|count| {
                            *count = count.saturating_sub(1);
                            *count
                        })
                        .unwrap_or(0);
                    if remaining == 0 {
                        quit();
                    }
                }
            })
            .content(move || {
                cleanup(move || owner.dispose());
                window_shell(app, panes, workspaces, Role::Workspace)
            }),
    );
    match opened {
        Some(window) => {
            let _ = app.open_windows.try_with(|count| *count += 1);
            let _ = app.open_panes.try_with(|list| list.push((no, panes)));
            workspaces.set_window(window);
        }
        // No windows of the app's own here.
        None => {
            workspaces.close();
            owner.dispose();
        }
    }
}

/// A window's shell, showing `workspaces`' shown workspace in `panes`.
fn window_shell(app: App, panes: Panes, workspaces: Workspaces, role: Role) -> impl IntoElement {
    crate::ui_theme_bridge::provide_ecclesia_nsh_ui_theme();
    let App {
        live,
        recent,
        theme_choice,
        updater,
        ..
    } = app;
    let shell_owner = Owner::current();
    let layout = signal(DockAreaLayout::new(DockLayout::tabs().panel("document")));
    let sidebars = SidebarState {
        left_rail_visible: signal(true),
        left_expanded: signal(None),
        left_drawer_width: signal(LEFT_DRAWER_DEFAULT_WIDTH),
        left_thumb_scale: signal(thumbnails::THUMB_SCALE_DEFAULT),
        left_drag_start: signal(None),
        right_open: signal(false),
        right_panel: signal(Panel::Inspector),
        left_drawer_focused: signal(false),
        right_sidebar_focused: signal(false),
    };
    let palette_open = signal(false);
    let theme_open = signal(false);
    let appearance_open = signal(false);
    let goto_open = signal(false);
    let custom_zoom_open = signal(false);
    let rename_open = signal(false);
    let whats_new_fallback = signal(false);
    let toolbar_visible = signal(true);
    let settings_win = SettingsWindow::new();
    if role == Role::Main {
        let _ = app
            .main_settings
            .try_with(|slot| *slot = Some(settings_win));
        updater.set_save_before_restart(move || {
            let mut failures: Vec<String> = Vec::new();
            let all_panes: Vec<Panes> = app
                .open_panes
                .try_with(|list| list.iter().map(|(_, p)| *p).collect())
                .unwrap_or_else(|| vec![panes]);

            // 1. Flush and check Markdown drafts across every open window's panes and popped-out
            //    windows before flushing any remaining process-wide drafts.
            for window_panes in &all_panes {
                for pane in window_panes.slots() {
                    crate::markdown_view::flush_pane_markdown_drafts(pane.tabs);
                    for (path, _) in untracked(|| pane.tabs.open_places()) {
                        if crate::markdown_view::has_unsaved_draft(&path) {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            if !failures.iter().any(|f| f.contains(&name)) {
                                failures.push(format!("{name} (unsaved Markdown changes)"));
                            }
                        }
                    }
                }
                for popped_tabs in untracked(|| window_panes.windows().tabs()) {
                    for tab in popped_tabs.all().iter().filter(|tab| tab.dirty) {
                        if crate::markdown_view::has_unsaved_draft(&tab.path) {
                            if !crate::markdown_view::save_draft_sync(&tab.path) {
                                let title = tab.title();
                                if !failures.iter().any(|f| f.contains(&title)) {
                                    failures.push(format!("{title} (unsaved Markdown changes)"));
                                }
                            }
                        } else {
                            let title = tab.title();
                            if !failures.iter().any(|f| f.contains(&title)) {
                                failures.push(format!(
                                    "{title} (unsaved changes in popped-out window)"
                                ));
                            }
                        }
                    }
                }
            }
            crate::markdown_view::save_all_drafts_sync();

            // 2. Flush and check every PDF / .expdf edit across all open windows.
            for window_panes in &all_panes {
                for pane in window_panes.slots() {
                    if let Err(err) = pane.editing.save_sync_checked() {
                        failures.push(err);
                    }
                }
            }

            // 3. Reject restart if any tab in any window still has unsaved or conflicted edits.
            for window_panes in &all_panes {
                for pane in window_panes.slots() {
                    for tab in untracked(|| pane.tabs.current())
                        .all()
                        .iter()
                        .filter(|tab| tab.dirty)
                    {
                        let title = tab.title();
                        if !failures.iter().any(|f| f.contains(&title)) {
                            failures.push(format!("{title} (unsaved changes)"));
                        }
                    }
                }
            }

            if failures.is_empty() {
                Ok(())
            } else {
                Err(t!(
                    "updater.error.unsaved_changes",
                    details = failures.join("; ")
                ))
            }
        });
    }
    cleanup(move || settings_win.close());
    // Not a dialog: it lies in the title bar, so the pages stay in sight to preview each theme.
    let reading_theme_open = signal(false);
    let tab_list_open = signal(false);
    let app_menu_open = signal(false);
    let lib_ui = library_ui::LibraryUiState::new();
    let ai_ui = ai_ui::AiUiState::new();
    let forms_sign_ui = forms_sign_ui::FormsSignUiState::new();
    let pro_pdf_ui = pro_pdf_ui::ProPdfUiState::new();
    let all_tools_ui = all_tools_ui::AllToolsUiState::new();
    let ecosystem_ui = ecosystem_ui::EcosystemUiState::new();
    let printing = Printing::new();
    let shared = Shared {
        reading: Reading::new(live),
        full_screen: FullScreen::new(layout),
        recent,
        file_drag: FileDrag::new(),
        covers: crate::home::Covers::new(),
        workspaces,
    };
    let Shared {
        full_screen,
        reading,
        file_drag,
        ..
    } = shared;
    if role == Role::Main {
        crate::updater::seed_auto_check_from_installer(live);
        updater.set_rail_visible_probe(move || {
            untracked(|| sidebars.left_rail_visible.get() && !full_screen.is_on())
        });
        let auto_check_timer = set_timeout(std::time::Duration::from_secs(4), move || {
            updater.maybe_auto_check_on_startup();
        });
        cleanup(move || auto_check_timer.cancel());
    }
    // U.9: the guide opens now when this start is its moment; tips come at theirs. A workspace window opens no guide.
    let onboarding = match role {
        Role::Main => Onboarding::new(live),
        Role::Workspace => Onboarding::quiet(live),
    };
    // K.18: the mode and its toolbar; the tab strip and the panes find it in the context (the accent, the pen).
    let modes = Modes::new(live);
    provide_context(modes);
    // Auto-switch into Mode::Markdown whenever the active pane shows a Markdown document,
    // and restore the prior non-Markdown mode when switching away or closing the Markdown tab.
    let initial_non_md = untracked(|| {
        let current = modes.current();
        if current == Mode::Markdown {
            Mode::Read
        } else {
            current
        }
    });
    let last_non_md_mode = stored(initial_non_md);
    let md_active = computed(move || pane_showing_markdown(panes.slots()[panes.active_cell()]));
    let prev_md_active = stored(false);
    effect(move || {
        let active = md_active.get();
        let was_active = prev_md_active.replace(active);
        if active && !was_active {
            let current = untracked(|| modes.current());
            if current != Mode::Markdown {
                last_non_md_mode.replace(current);
                modes.set(Mode::Markdown);
            }
        } else if !active && was_active && untracked(|| modes.current()) == Mode::Markdown {
            modes.set(last_non_md_mode.with(|m| *m));
        }
    });
    let sticky_markup = signal(None::<&'static str>);
    let reading_ruler_on = signal(false);
    let auto_scroll_on = signal(false);
    let continuous_on = signal(true);
    let focus_on = signal(false);
    provide_context(CanvasTools {
        sticky_markup,
        pro_pdf: pro_pdf_ui,
        forms_sign: forms_sign_ui,
        live,
    });
    effect(move || {
        let tabs = panes.active().tabs;
        if tabs.count() >= 2 {
            onboarding.moment(ecclesia_features::onboarding::Tip::TabList);
        } else if tabs.has_shown() {
            onboarding.moment(ecclesia_features::onboarding::Tip::Palette);
        }
    });
    // The page canvases are windows over the app's, so they hide while a dialog is open.
    // Box behind a `Stored<Rc<...>>` handle so every downstream `Copy` closure captures 8 bytes
    // instead of duplicating all 16 modal-state handles across the call stack.
    let dialog_open_fn: Stored<std::rc::Rc<dyn Fn() -> bool>> =
        stored(std::rc::Rc::new(move || {
            palette_open.get()
                || theme_open.get()
                || appearance_open.get()
                || goto_open.get()
                || custom_zoom_open.get()
                || rename_open.get()
                || settings_win.is_modal_open()
                || updater.is_modal_open()
                || whats_new_fallback.get()
                || tab_list_open.get()
                || app_menu_open.get()
                || onboarding.is_open()
                || modes.is_customizing()
                || workspaces.dialog().is_some()
                || lib_ui.any_dialog_open()
                || ai_ui.any_dialog_open()
                || forms_sign_ui.any_dialog_open()
                || pro_pdf_ui.any_dialog_open()
                || all_tools_ui.is_open()
                || ecosystem_ui.any_dialog_open()
                || panes.slots().into_iter().any(Pane::covers_pages)
                || panes
                    .slots()
                    .into_iter()
                    .any(|pane| pane.markdown.is_width_popover_open())
                || panes.sync_menu_open()
        }));
    let dialog_open = move || {
        dialog_open_fn
            .try_with(|f| std::rc::Rc::clone(f))
            .is_some_and(|f| f())
    };
    // Clear stale sidebar focus flags whenever a drawer/sidebar hides or collapses, or when any
    // document pane takes keyboard focus back.
    effect(move || {
        if !sidebars.left_rail_visible.get()
            || sidebars.left_expanded.with(Option::is_none)
            || full_screen.is_on()
        {
            sidebars.left_drawer_focused.set(false);
        }
    });
    effect(move || {
        if !sidebars.right_open.get() || full_screen.is_on() {
            sidebars.right_sidebar_focused.set(false);
        }
    });
    for pane in panes.slots() {
        pane.focus.on_focus_in(move || {
            sidebars.left_drawer_focused.set(false);
            sidebars.right_sidebar_focused.set(false);
        });
        pane.markdown.focus_ref().on_focus_in(move || {
            sidebars.left_drawer_focused.set(false);
            sidebars.right_sidebar_focused.set(false);
        });
    }
    let sidebar_focused = move || {
        sidebars.left_drawer_focused.get()
            && sidebars
                .left_expanded
                .get()
                .is_some_and(panel_uses_arrow_keys)
    };
    let any_pen_popover_open = move || {
        panes
            .slots()
            .into_iter()
            .any(|pane| pane.annotate.is_pen_popover_open())
    };
    let zoom_editing = signal(false);
    // Move keyboard focus onto the active pane's document surface whenever a document tab is
    // shown (switching tabs, leaving Home, or closing a dialog/popover), deferred one tick so it
    // lands after the clicked window button or closing modal settles.
    effect(move || {
        let pane = panes.slots()[panes.active_cell()];
        let showing_md = pane_showing_markdown(pane);
        let md_read =
            showing_md && pane.markdown.mode() == crate::markdown_view::MarkdownMode::Read;
        let shown =
            pane.tabs.shown_path().is_some() && !pane.home_open.get() && (!showing_md || md_read);
        let blocked = dialog_open()
            || reading_theme_open.get()
            || pane.find.is_open()
            || pane.is_locked()
            || zoom_editing.get()
            || forms_sign_ui.is_inline_editing()
            || pane.annotate.popup_comment_editing()
            || pane.annotate.is_margin_noting()
            || any_pen_popover_open();
        if shown && !blocked && !untracked(sidebar_focused) {
            let focus = if md_read {
                pane.markdown.focus_ref()
            } else {
                pane.focus
            };
            drop(set_timeout(std::time::Duration::ZERO, move || {
                let still_md = untracked(|| pane_showing_markdown(pane));
                let still_md_read = still_md
                    && untracked(|| pane.markdown.mode())
                        == crate::markdown_view::MarkdownMode::Read;
                if (!still_md || still_md_read)
                    && !untracked(dialog_open)
                    && !untracked(|| reading_theme_open.get())
                    && !untracked(sidebar_focused)
                    && !untracked(|| pane.find.is_open())
                    && !untracked(|| pane.is_locked())
                    && !untracked(|| zoom_editing.get())
                    && !untracked(|| forms_sign_ui.is_inline_editing())
                    && !untracked(|| pane.annotate.popup_comment_editing())
                    && !untracked(|| pane.annotate.is_margin_noting())
                    && !untracked(any_pen_popover_open)
                {
                    focus.focus();
                }
            }));
        }
    });
    // Reactive page-shortcut mode: mounts page bindings only while a non-Markdown document is shown
    // outside dialogs, popovers, inline toolbar/comment inputs, and focused sidebar lists (or
    // Escape-only while full screen on Home or Markdown).
    let page_key_state = computed(move || {
        let pane = panes.slots()[panes.active_cell()];
        if dialog_open()
            || reading_theme_open.get()
            || pane.is_locked()
            || zoom_editing.get()
            || forms_sign_ui.is_inline_editing()
            || pane.annotate.popup_comment_editing()
            || pane.annotate.is_margin_noting()
            || any_pen_popover_open()
        {
            return commands::PageKeyState::Inactive;
        }
        if pane_showing_markdown(pane) {
            if pane.markdown.mode() == crate::markdown_view::MarkdownMode::Read
                && !sidebar_focused()
            {
                return commands::PageKeyState::Active;
            }
            return if full_screen.is_on() {
                commands::PageKeyState::FullScreenEscapeOnly
            } else {
                commands::PageKeyState::Inactive
            };
        }
        let showing_doc = pane.tabs.has_shown() && !pane.home_open.get();
        if showing_doc && !sidebar_focused() {
            commands::PageKeyState::Active
        } else if full_screen.is_on() {
            commands::PageKeyState::FullScreenEscapeOnly
        } else {
            commands::PageKeyState::Inactive
        }
    });
    let dispatch = move |id: CommandId| {
        let pane = panes.active();
        let to_canvas = move |name: &str| pane.canvas.command(name, JsonValue::Null);
        let clear_all_canvas_tools = move || {
            pane.annotate.clear_pointer_tools();
            pane.snapshot.set_off();
            sticky_markup.set(None);
            pro_pdf_ui.clear_measure();
        };
        match id {
            CommandId::OpenPalette => palette_open.set(true),
            CommandId::OpenSettings | CommandId::OpenAbout | CommandId::CheckForUpdates => {}
            CommandId::ReplayGuide => onboarding.replay(),
            CommandId::InteractiveWalkthrough => onboarding.open_walkthrough(),
            CommandId::Mode(mode) => {
                let prev = untracked(|| modes.current());
                if mode != prev {
                    clear_all_canvas_tools();
                }
                modes.set(mode);
                if mode != prev && mode == Mode::Write {
                    pane.annotate.arm_pen();
                }
                if mode == Mode::Present && prev != Mode::Present {
                    pane.present.start(pane.pages.count(), pane.pages.current());
                } else if prev == Mode::Present && mode != Mode::Present {
                    pane.present.end();
                }
            }
            CommandId::StepMode(back) => {
                let prev = untracked(|| modes.current());
                let include_md = untracked(|| pane_showing_markdown(pane));
                modes.step(back, include_md);
                let next = untracked(|| modes.current());
                if next != prev {
                    clear_all_canvas_tools();
                    if next == Mode::Write {
                        pane.annotate.arm_pen();
                    }
                }
                if next == Mode::Present && prev != Mode::Present {
                    pane.present.start(pane.pages.count(), pane.pages.current());
                } else if prev == Mode::Present && next != Mode::Present {
                    pane.present.end();
                }
            }
            CommandId::CustomizeToolbar => modes.customize(),
            CommandId::ExportToolbars => modes.export(),
            CommandId::ImportToolbars => modes.import(),
            CommandId::ChooseTheme => theme_open.set(true),
            CommandId::ChooseAppearance => appearance_open.set(true),
            CommandId::ToggleSidebar => {
                sidebars
                    .left_rail_visible
                    .update(|visible| *visible = !*visible);
            }
            CommandId::ToggleToolbar => {
                toolbar_visible.update(|visible| *visible = !*visible);
            }
            CommandId::ToggleMenuBar => {
                app_menu_open.update(|open| *open = !*open);
            }
            CommandId::ToggleOutline => {
                sidebars.left_rail_visible.set(true);
                sidebars.left_expanded.update(|current| {
                    if *current == Some(Panel::Outline) {
                        *current = None;
                    } else {
                        *current = Some(Panel::Outline);
                    }
                });
            }
            CommandId::ToggleInspector => {
                sidebars.right_open.update(|open| *open = !*open);
            }
            CommandId::GoToPage => {
                if untracked(|| {
                    pane.tabs.has_shown() && !pane.is_locked() && !pane_showing_markdown(pane)
                }) {
                    goto_open.set(true);
                }
            }
            CommandId::CustomZoom => {
                if untracked(|| {
                    pane.tabs.has_shown() && !pane.is_locked() && !pane_showing_markdown(pane)
                }) {
                    custom_zoom_open.set(true);
                }
            }
            CommandId::ToggleFullScreen => full_screen.toggle(),
            CommandId::ToggleRulerInvert => reading.toggle_invert(),
            CommandId::ToggleDocumentColors => reading.toggle_document_colors(),
            CommandId::ChooseReadingTheme => reading_theme_open.update(|open| *open = !*open),
            CommandId::OpenFile => tabs::pick_documents(move |paths| {
                workspaces.open_paths(paths);
                onboarding.make_way();
                panes.active().home_open.set(false);
            }),
            CommandId::OpenNextInFolder => {
                if let Some(path) = pane.tabs.adjacent_in_folder(crate::tabs::Step::Next) {
                    workspaces.open_paths(vec![path]);
                    panes.active().home_open.set(false);
                }
            }
            CommandId::OpenPrevInFolder => {
                if let Some(path) = pane.tabs.adjacent_in_folder(crate::tabs::Step::Previous) {
                    workspaces.open_paths(vec![path]);
                    panes.active().home_open.set(false);
                }
            }
            CommandId::RenameFile => {
                if untracked(|| pane.tabs.has_shown() && !pane.find.is_open()) {
                    rename_open.set(true);
                }
            }
            CommandId::SaveAs => {
                if !pane.markdown.save_as_copy() {
                    pane.editing.save_as_copy();
                }
            }
            CommandId::ReloadDocument => {
                reload_pdf_document(pane, shell_owner);
            }
            CommandId::DocumentProperties => {
                if untracked(|| pane.tabs.has_shown()) {
                    pane.tabs.open_properties_shown();
                }
            }
            CommandId::NewWindow => workspaces.new_empty_window(),
            CommandId::TabList => tab_list_open.set(true),
            CommandId::SetDefaultViewer => crate::open::set_as_default_viewer(live),
            CommandId::Tab(action) => {
                crate::markdown_view::flush_markdown_on_close(pane.tabs, || {
                    pane.tabs.run(action);
                })
            }
            // V.11: the window's pages need the shared state, which the shell holds.
            CommandId::Pane(PaneAction::PopOut) => crate::windows::pop_out(panes, shared),
            CommandId::Pane(PaneAction::Close) => {
                let md_paths: Vec<std::path::PathBuf> = untracked(|| pane.tabs.open_places())
                    .into_iter()
                    .map(|(p, _)| p)
                    .filter(|p| ecclesia_core::markdown_pdf::is_markdown_path(p))
                    .collect();
                panes.run(PaneAction::Close);
                for path in md_paths {
                    if !panes
                        .slots()
                        .into_iter()
                        .any(|slot| slot.tabs.has_file(&path))
                    {
                        let _ = crate::markdown_view::save_draft_sync(&path);
                    }
                }
            }
            CommandId::Pane(action) => panes.run(action),
            CommandId::Workspace(action) => workspaces.run(action),
            CommandId::LeaveModes => {
                if untracked(|| pane.find.is_open()) {
                    pane.find.run(FindAction::Close);
                    return;
                }
                clear_all_canvas_tools();
                reading_ruler_on.set(false);
                auto_scroll_on.set(false);
                focus_on.set(false);
                pane.annotate.clear_selection();
                pane.annotate.dismiss_selection_popup();
                to_canvas("leaveModes");
                if untracked(|| modes.current()) == Mode::Present {
                    modes.set(Mode::Read);
                    pane.present.end();
                } else if untracked(|| pane.present.is_active()) {
                    pane.present.end();
                }
                full_screen.leave();
            }
            // A.13: with annotations selected, copy and the arrow keys are theirs. In Present mode,
            // navigation keys first step the curtain reveal or slide deck before scrolling the canvas.
            CommandId::Canvas(name) => {
                if untracked(|| pane_showing_markdown(pane))
                    && pane.markdown.handle_canvas_command(name, shared.reading)
                {
                    return;
                }
                if (untracked(|| modes.current()) == Mode::Present
                    || untracked(|| pane.present.is_active()))
                    && !untracked(dialog_open)
                    && let Some(key_name) = present_nav_key(name)
                    && pane.present.handle_key(
                        key_name,
                        move |page| pane.go_to(page),
                        move || {
                            if untracked(|| modes.current()) == Mode::Present {
                                modes.set(Mode::Read);
                            }
                            pane.present.end();
                        },
                    )
                {
                    return;
                }
                if let Some(kind) = sticky_markup_key(name) {
                    let anchor = untracked(|| pane.annotate.selection_popup_anchor());
                    let has_text_selection =
                        anchor.as_ref().is_some_and(|a| a.annotation.is_none());
                    let has_annot_selection =
                        anchor.as_ref().is_some_and(|a| a.annotation.is_some());
                    if has_text_selection {
                        to_canvas(name);
                    } else if kind == "insert"
                        && (has_annot_selection || untracked(|| modes.current()) != Mode::Annotate)
                    {
                        // Do not silently arm sticky click-to-insert outside Annotate mode or
                        // while an annotation is selected (e.g. accidental Insert keypress near
                        // Delete).
                        if untracked(|| sticky_markup.get()) == Some("insert") {
                            sticky_markup.set(None);
                        }
                    } else {
                        let next =
                            (untracked(|| sticky_markup.get()) != Some(kind)).then_some(kind);
                        sticky_markup.set(next);
                        if next.is_some() {
                            pane.annotate.clear_pointer_tools();
                            pane.snapshot.set_off();
                            pro_pdf_ui.clear_measure();
                        }
                    }
                    return;
                }
                if name == "toggleRuler" {
                    reading_ruler_on.update(|on| *on = !*on);
                } else if name == "toggleAutoScroll" {
                    auto_scroll_on.update(|on| *on = !*on);
                } else if name == "toggleContinuous" {
                    continuous_on.update(|on| *on = !*on);
                } else if name == "toggleFocus" {
                    focus_on.update(|on| *on = !*on);
                }
                let has_text_selection = untracked(|| {
                    pane.annotate
                        .selection_popup_anchor()
                        .is_some_and(|anchor| anchor.annotation.is_none())
                });
                if (name == "copy" && has_text_selection) || !pane.annotate.selection_command(name)
                {
                    to_canvas(name);
                }
            }
            CommandId::CutAnnotations => pane.annotate.cut(),
            CommandId::PasteAnnotations => pane.annotate.paste(pane.pages.current()),
            CommandId::DeleteAnnotations => pane.annotate.delete_selected(),
            // B.10: the outline and the bookmarks hand each other an entry.
            CommandId::Outline(OutlineAction::ToBookmark) => {
                if let Some((title, page, spot)) = pane.outline.selected_place() {
                    pane.bookmarks.add_from_outline(title, page, spot);
                }
            }
            // V.9: the selected outline entry's destination, in the other pane.
            CommandId::Outline(OutlineAction::OpenElsewhere) => {
                if let Some((_, page, spot)) = pane.outline.selected_place() {
                    panes.open_elsewhere(
                        pane.cell,
                        Place {
                            page,
                            spot: Some(spot),
                        },
                    );
                }
            }
            CommandId::Bookmark(BookmarkAction::ToOutline) => {
                if let Some((title, page, spot)) = pane.bookmarks.selected_place() {
                    pane.outline.add_from_bookmark(&title, page, spot);
                }
            }
            CommandId::Outline(action) => pane.outline.run(action, pane.canvas),
            CommandId::Bookmark(action) => {
                if matches!(action, BookmarkAction::Add) && untracked(|| pane.is_locked()) {
                    return;
                }
                pane.bookmarks.run(action, pane.canvas);
            }
            CommandId::Find(FindAction::Open) => {
                if untracked(|| pane_showing_markdown(pane) || pane.is_locked()) {
                    return;
                }
                if untracked(|| pane.find.is_open()) {
                    pane.find.run(FindAction::Close);
                } else {
                    pane.find.run(FindAction::Open);
                }
            }
            CommandId::Find(action) => {
                if untracked(|| pane_showing_markdown(pane) || pane.is_locked()) {
                    return;
                }
                pane.find.run(action);
            }
            CommandId::StickyNote
            | CommandId::TextBox
            | CommandId::Typewriter
            | CommandId::Callout
            | CommandId::Stamp => {
                let what = match id {
                    CommandId::StickyNote => Placing::Sticky,
                    CommandId::TextBox => Placing::Text(Kind::Box),
                    CommandId::Typewriter => Placing::Text(Kind::Typewriter),
                    CommandId::Callout => Placing::Text(Kind::Callout),
                    _ => Placing::Stamp,
                };
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                pane.annotate.place(what);
            }
            CommandId::Line
            | CommandId::Arrow
            | CommandId::Rectangle
            | CommandId::Ellipse
            | CommandId::Polygon
            | CommandId::PolyLine
            | CommandId::Cloud
            | CommandId::RegularPolygon
            | CommandId::Star => {
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                let shape = match id {
                    CommandId::Line => ShapeKind::Line,
                    CommandId::Arrow => ShapeKind::Arrow,
                    CommandId::Rectangle => ShapeKind::Rectangle,
                    CommandId::Ellipse => ShapeKind::Ellipse,
                    CommandId::Polygon => ShapeKind::Polygon,
                    CommandId::PolyLine => ShapeKind::PolyLine,
                    CommandId::Cloud => ShapeKind::Cloud,
                    CommandId::RegularPolygon => pane.annotate.regular_polygon(),
                    _ => pane.annotate.star(),
                };
                pane.annotate.place(Placing::Shape(shape));
            }
            CommandId::Pen(kind) => {
                if untracked(|| modes.current()) != Mode::Write {
                    return;
                }
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                pane.annotate.choose_pen(kind);
            }
            CommandId::Eraser(eraser) => {
                if untracked(|| modes.current()) != Mode::Write {
                    return;
                }
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                pane.annotate.choose_eraser(eraser);
            }
            CommandId::Lasso => {
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                pane.annotate.toggle_lasso();
            }
            CommandId::BlockSelect => {
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                pane.annotate.toggle_block_select();
            }
            CommandId::Tape => {
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                pane.annotate.place(Placing::Tape);
            }
            CommandId::ZoomPad => pane.annotate.toggle_zoom_pad(),
            CommandId::Ruler => pane.annotate.toggle_guide(GuideKind::Ruler),
            CommandId::Protractor => pane.annotate.toggle_guide(GuideKind::Protractor),
            CommandId::Compass => pane.annotate.toggle_guide(GuideKind::Compass),
            CommandId::RotateLeft => pane.annotate.rotate_selection(-90.0),
            CommandId::RotateRight => pane.annotate.rotate_selection(90.0),
            CommandId::Thinner => pane.annotate.scale_selection_width(lasso::THINNER),
            CommandId::Thicker => pane.annotate.scale_selection_width(lasso::THICKER),
            CommandId::DuplicateSelection => pane.annotate.duplicate_selection(),
            CommandId::Snapshot => {
                if !untracked(|| pane.snapshot.is_on()) {
                    clear_all_canvas_tools();
                }
                pane.snapshot.toggle();
            }
            CommandId::Attachments => pane.attachments.show(),
            CommandId::SavePen => pane.annotate.save_pen(),
            CommandId::EditPen => pane.annotate.edit_pen(),
            CommandId::RemovePen => pane.annotate.remove_pen(),
            CommandId::ExportPens => pane.annotate.export_pens(),
            CommandId::ImportPens => pane.annotate.import_pens(),
            CommandId::MarginNotes => pane.annotate.toggle_margin(),
            CommandId::TransferAnnotations => pane.annotate.transfer(),
            CommandId::ExportAnnotations => pane.annotate.export_annotations(),
            CommandId::ImportAnnotations => pane.annotate.import_annotations(),
            CommandId::ExportFlattened => pane.annotate.export_flattened(),
            CommandId::AnnotationList => {
                let already_open = untracked(|| {
                    sidebars.left_rail_visible.get()
                        && sidebars.left_expanded.get() == Some(Panel::Annotations)
                });
                if already_open {
                    sidebars.left_expanded.set(None);
                } else {
                    sidebars.left_rail_visible.set(true);
                    sidebars.left_expanded.set(Some(Panel::Annotations));
                }
            }
            // The layers sit at the top of the annotation list (A.22).
            CommandId::Layers => {
                sidebars.left_rail_visible.set(true);
                sidebars.left_expanded.set(Some(Panel::Annotations));
            }
            CommandId::LayersByAuthor => pane.annotate.layers_by_author(),
            CommandId::AnnotationColors => pane
                .annotate
                .pick(ecclesia_features::annotate::colors::Tool::Highlight),
            CommandId::Undo => {
                if !untracked(|| pane_showing_markdown(pane)) {
                    pane.editing.undo();
                }
            }
            CommandId::Redo => {
                if !untracked(|| pane_showing_markdown(pane)) {
                    pane.editing.redo();
                }
            }
            // Every pane's edits (both PDF annotations and open Markdown buffers).
            CommandId::Save => panes.slots().into_iter().for_each(|pane| {
                let _ = pane.markdown.save_now();
                pane.editing.save_now();
            }),
            CommandId::Print => {
                if untracked(|| pane.is_locked()) {
                    return;
                }
                if let Some(path) = untracked(|| pane.tabs.shown_path()) {
                    if ecclesia_core::markdown_pdf::is_markdown_path(&path) {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let content = pane.markdown.current_source();
                        let (font_size, style) = untracked(|| reading.markdown_export_config());
                        printing.start_markdown(name, content, font_size, style, live);
                    } else {
                        printing.start(path, pane.pages.count(), pane.pages.current(), live);
                    }
                }
            }
            CommandId::StraightenInk => pane.annotate.straighten_ink_selection(),
            CommandId::RestyleInk => pane.annotate.open_restyle(),
            CommandId::InkFill => pane.annotate.open_fill(),
            CommandId::Eyedropper => {
                sticky_markup.set(None);
                pane.snapshot.set_off();
                pro_pdf_ui.clear_measure();
                pane.annotate.toggle_eyedropper();
            }
            CommandId::ColorPalettes => pane.annotate.open_palettes(),
            CommandId::InkReplay => pane.annotate.open_replay(),
            CommandId::VectorizeInk => pane.annotate.vectorize_shapes(),
            CommandId::NewNotebook => pane.notebooks.open_new_notebook(),
            CommandId::InsertPage => pane.notebooks.open_insert_page(),
            CommandId::ExpandMargins => pane.notebooks.open_margins(),
            CommandId::ExportNotebookPdf => pane.notebooks.export_notebook_pdf(),
            CommandId::InfiniteCanvas => pane.notebooks.open_infinite_canvas(),
            CommandId::InsertTextBlock => pane.notebooks.open_text_block(),
            CommandId::InsertImage => pane.notebooks.insert_image_file(),
            CommandId::NotebookSections => pane.notebooks.open_sections(),
            CommandId::NotebookLinks => pane.notebooks.open_links_manager(),
            CommandId::QuickNote => {
                pane.notebooks.trigger_quick_note(move |path| {
                    workspaces.open_paths(vec![path]);
                });
            }
            CommandId::MarkdownNotes => pane.notebooks.open_markdown(),
            CommandId::LectureAudio => pane.notebooks.open_audio(),
            CommandId::CondenseSlides => pane.notebooks.open_condense_slides(),
            CommandId::PresentLaser => pane.present.select_pointer_tool(ActivePointerTool::Laser),
            CommandId::PresentSpotlight => {
                pane.present
                    .select_pointer_tool(ActivePointerTool::Spotlight);
            }
            CommandId::PresentMagnifier => {
                pane.present
                    .select_pointer_tool(ActivePointerTool::Magnifier);
            }
            CommandId::PresentBlankBlack => pane.present.toggle_blank(ScreenBlank::Black),
            CommandId::PresentBlankWhite => pane.present.toggle_blank(ScreenBlank::White),
            CommandId::PresentFadingInk => pane.present.toggle_ink_persistence(),
            CommandId::PresentWhiteboard => {
                pane.present.toggle_whiteboard(WhiteboardBackground::Blank);
            }
            CommandId::PresentCurtain => pane.present.toggle_curtain(),
            CommandId::PresenterView => pane.present.open_presenter_view(),
            CommandId::MakeFlashcard => pane.study.open_flashcard(),
            CommandId::ImageOcclusion => pane.study.open_occlusion(),
            CommandId::MakeCloze => pane.study.open_cloze(),
            CommandId::DailyReview => pane.study.open_review(),
            CommandId::Dictionary => {
                let is_md = untracked(|| pane.tabs.shown_path())
                    .is_some_and(|p| ecclesia_core::markdown_pdf::is_markdown_path(&p));
                let immediate = if is_md {
                    pane.markdown.selected_text()
                } else {
                    pane.annotate.selected_text_for_study()
                };
                pane.study.open_dictionary_with_term(immediate.as_deref());
                if !is_md && immediate.is_none() && untracked(|| pane.tabs.has_shown()) {
                    pane.canvas.command("lookupDictionary", JsonValue::Null);
                }
            }
            CommandId::Vocabulary => pane.study.open_vocabulary(),
            CommandId::StudyExport => pane.study.open_export(),
            CommandId::ExamMode => pane.study.toggle_exam_mode(),
            CommandId::ImportAnki => pane.study.import_apkg_dialog(),
            CommandId::ExportAnki => pane.study.export_apkg_dialog(),
            CommandId::StudyStatistics => pane.study.open_stats(),
            CommandId::ReadAloud => pane.study.toggle_read_aloud(),
            CommandId::OpenLibrary => lib_ui.open_library(),
            CommandId::FindDuplicates => lib_ui.open_duplicates(),
            CommandId::Citations => lib_ui.open_citations(),
            CommandId::LibraryNotes => lib_ui.open_notes(),
            CommandId::WorkspaceRules => lib_ui.open_rules(),
            CommandId::CliMcpDocs => lib_ui.open_cli_docs(),
            CommandId::ReflowMode => pane.reading_extra.toggle_reflow(),
            CommandId::BionicReading => pane.reading_extra.toggle_bionic(),
            CommandId::TwoColumnScroll => {
                pane.reading_extra.step_two_column_scroll(
                    pane.tabs.shown_path(),
                    pane.pages.current(),
                    move |p| pane.go_to(p),
                );
            }
            CommandId::SyncTex => pane.reading_extra.open_synctex(),
            CommandId::ExtraFormats => {
                if let Some(p) = pane.tabs.shown_path()
                    && reading_extra::is_extra_non_mupdf_container(&p)
                {
                    pane.reading_extra.open_extra_file(p);
                } else {
                    pane.reading_extra
                        .open_extra_file(pane.tabs.shown_path().unwrap_or_default());
                }
            }
            CommandId::OpenUrl => pane.reading_extra.open_remote(),
            CommandId::GenerateOutline => pane.outline_extra.open_generate(),
            CommandId::OutlineIo => pane.outline_extra.open_io(),
            CommandId::AnnotationReport => pane.annotate.open_report(),
            CommandId::AnnotationHistory => pane.annotate.open_history(),
            CommandId::BeautifyInk => pane.annotate.beautify_ink_selection(),
            CommandId::PatternBrush => pane.annotate.open_pattern_brush(),
            CommandId::Symmetry => pane.annotate.open_symmetry(),
            CommandId::HandwritingSearch => pane.annotate.open_hw_search(),
            CommandId::HandwritingToText => pane.annotate.open_hw_convert(),
            CommandId::OcrDocument => pane.annotate.open_ocr(),
            CommandId::Planner => pane.notebooks.open_planner(),
            CommandId::TemplatePacks => pane.notebooks.open_template_packs(),
            CommandId::NotebookVersions => pane.notebooks.open_versions(),
            CommandId::AudioTranscript => pane.notebooks.open_transcript(),
            CommandId::HighlightSummary => pane.study.open_summaries(),
            CommandId::Assignments => pane.study.open_assignments(),
            CommandId::LanguageLearning => pane.study.open_language(),
            CommandId::TranslateSelection => pane.study.open_translate(),
            CommandId::AiPanel => ai_ui.open_panel(ai_ui::AiPanelTab::Chat),
            CommandId::AiSummarize => ai_ui.open_panel(ai_ui::AiPanelTab::Actions),
            CommandId::AiStudyMaterials => ai_ui.open_panel(ai_ui::AiPanelTab::Study),
            CommandId::AiResearchExtract => ai_ui.open_panel(ai_ui::AiPanelTab::Research),
            CommandId::AiQuiz => ai_ui.open_panel(ai_ui::AiPanelTab::Quiz),
            CommandId::MathToLatex => ai_ui.open_math_to_latex(),
            CommandId::VisualSearch => ai_ui.open_visual_search(),
            CommandId::FormsPanel => forms_sign_ui.open_forms(panes),
            CommandId::FormsFlatten => forms_sign_ui.flatten_forms(panes),
            CommandId::SignaturesPanel => forms_sign_ui.open_signatures(panes),
            CommandId::PageOrganizer => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::Organizer, panes);
            }
            CommandId::EditTextAndImages
            | CommandId::TrueRedaction
            | CommandId::ExportAndConvert => {
                let tab = match id {
                    CommandId::TrueRedaction => pro_pdf_ui::EditExportTab::Redact,
                    CommandId::ExportAndConvert => pro_pdf_ui::EditExportTab::Convert,
                    _ => pro_pdf_ui::EditExportTab::Text,
                };
                pro_pdf_ui.open_edit_tab(tab, panes);
            }
            CommandId::CompressPdf => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::CompressPdf, panes);
            }
            CommandId::SecurityPermissions => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::ProtectSecurity, panes);
            }
            CommandId::BatesAndHeaders => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::BatesHeaders, panes);
            }
            CommandId::PrintProduction => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::PreflightCad, panes);
            }
            CommandId::CadView => pro_pdf_ui.toggle_cad_mode(panes, live),
            CommandId::OutlineActions => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::OutlineAction, panes);
            }
            CommandId::MeasureTool => {
                if !untracked(|| pro_pdf_ui.is_measure_active()) {
                    pane.annotate.clear_pointer_tools();
                    sticky_markup.set(None);
                    pane.snapshot.set_off();
                }
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::Measure, panes);
            }
            CommandId::ComparePdfs | CommandId::ExtractTablesFigures => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::CompareExtract, panes);
            }
            CommandId::ScreencastRecord => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::Screencast, panes);
            }
            CommandId::GradingSuite => {
                pro_pdf_ui.open_dialog(pro_pdf_ui::ProPdfDialog::Grading, panes);
            }
            CommandId::CameraScanImport => {
                ecosystem_ui.open_dialog(ecosystem_ui::EcoDialog::CameraScan, panes);
            }
            CommandId::ExcerptBoard => {
                ecosystem_ui.open_dialog(ecosystem_ui::EcoDialog::ExcerptBoard, panes);
            }
            CommandId::KnowledgeGraph => {
                ecosystem_ui.open_dialog(ecosystem_ui::EcoDialog::KnowledgeGraph, panes);
            }
            CommandId::SyncAndShare => {
                ecosystem_ui.open_dialog(ecosystem_ui::EcoDialog::SyncAndShare, panes);
            }
            CommandId::LiveRelay => {
                ecosystem_ui.open_dialog(ecosystem_ui::EcoDialog::LiveRelay, panes);
            }
            CommandId::LiveClassroom => {
                ecosystem_ui.open_dialog(ecosystem_ui::EcoDialog::Classroom, panes);
            }
            CommandId::PluginsManager => {
                ecosystem_ui.open_dialog(ecosystem_ui::EcoDialog::Plugins, panes);
            }
            CommandId::AllTools => {
                all_tools_ui.toggle();
            }
            CommandId::Markdown(cmd) => {
                pane.markdown.run_command(cmd, reading);
            }
        }
    };
    let run_fn: Stored<std::rc::Rc<dyn Fn(CommandId)>> =
        stored(std::rc::Rc::new(move |id: CommandId| {
            match id {
                CommandId::OpenSettings => settings_win.open(live, theme_choice, updater, dispatch),
                CommandId::OpenAbout => {
                    settings_win.open_about(live, theme_choice, updater, dispatch);
                }
                CommandId::CheckForUpdates => {
                    if untracked(|| sidebars.left_rail_visible.get() && !full_screen.is_on()) {
                        updater.trigger_from_rail();
                    } else {
                        updater.trigger_in_window();
                    }
                }
                other => dispatch(other),
            }
            // Return focus from clicked toolbar and shell controls back to the active PDF pages after
            // direct commands when no dialog, popover, Find bar, or sidebar panel owns the keyboard.
            if !matches!(
                id,
                CommandId::OpenSettings
                    | CommandId::OpenAbout
                    | CommandId::CheckForUpdates
                    | CommandId::AnnotationList
                    | CommandId::Layers
                    | CommandId::Outline(_)
                    | CommandId::Bookmark(_)
                    | CommandId::Find(_)
                    | CommandId::Markdown(_)
            ) {
                let pane = panes.active();
                let showing_md = untracked(|| pane_showing_markdown(pane));
                let md_read = showing_md
                    && untracked(|| pane.markdown.mode())
                        == crate::markdown_view::MarkdownMode::Read;
                if untracked(|| pane.tabs.has_shown() && !pane.home_open.get() && !pane.is_locked())
                    && (!showing_md || md_read)
                    && !untracked(dialog_open)
                    && !untracked(|| reading_theme_open.get())
                    && !untracked(|| pane.find.is_open())
                    && !untracked(|| zoom_editing.get())
                    && !untracked(|| forms_sign_ui.is_inline_editing())
                    && !untracked(|| pane.annotate.popup_comment_editing())
                    && !untracked(|| pane.annotate.is_margin_noting())
                    && !untracked(any_pen_popover_open)
                {
                    sidebars.left_drawer_focused.set(false);
                    sidebars.right_sidebar_focused.set(false);
                    let focus = if md_read {
                        pane.markdown.focus_ref()
                    } else {
                        pane.focus
                    };
                    drop(set_timeout(std::time::Duration::ZERO, move || {
                        let still_md = untracked(|| pane_showing_markdown(pane));
                        let still_md_read = still_md
                            && untracked(|| pane.markdown.mode())
                                == crate::markdown_view::MarkdownMode::Read;
                        if (!still_md || still_md_read)
                            && !untracked(dialog_open)
                            && !untracked(|| reading_theme_open.get())
                            && !untracked(sidebar_focused)
                            && !untracked(|| pane.find.is_open())
                            && !untracked(|| pane.is_locked())
                            && !untracked(|| zoom_editing.get())
                            && !untracked(|| forms_sign_ui.is_inline_editing())
                            && !untracked(|| pane.annotate.popup_comment_editing())
                            && !untracked(|| pane.annotate.is_margin_noting())
                            && !untracked(any_pen_popover_open)
                        {
                            focus.focus();
                        }
                    }));
                }
            }
        }));
    let run = move |id: CommandId| {
        if let Some(f) = run_fn.try_with(|f| std::rc::Rc::clone(f)) {
            f(id);
        }
    };
    effect(move || {
        let pane = panes.active();
        control_channel::update_state(pane.tabs.shown_path(), pane.pages.current());
    });
    spawn(async move {
        next_frame().await;
        control_channel::ensure_started();
        if role == Role::Main && control_channel::status_snapshot().running {
            set_interval(std::time::Duration::from_millis(250), move || {
                for action in control_channel::drain_pending() {
                    match action {
                        control_channel::PendingControlAction::OpenDocument(p) => {
                            workspaces.open_paths(vec![p]);
                        }
                        control_channel::PendingControlAction::JumpToPage(page) => {
                            panes.active().go_to(page);
                        }
                        control_channel::PendingControlAction::RunCommand(name) => {
                            if let Some(cmd) = commands::find(&name) {
                                run(cmd);
                            }
                        }
                    }
                }
            });
        }
    });
    // Later launches' files (R.11), until the window closes; the main window takes them, or hands them to the window
    // that shows their workspace (W.6, W.8).
    if role == Role::Main {
        spawn(async move {
            loop {
                let launch = crate::open::next().await;
                current_window().focus();
                // The files are what the reader wants now (U.9).
                onboarding.make_way();
                workspaces.open(&launch);
            }
        });
    }
    // Window-scoped shortcuts rebind when settings change; page-scoped shortcuts mount reactively
    // only while the active document owns plain keys (so dialogs, Home, and sidebars stay clean).
    effect(move || {
        live.read(|_| ());
        commands::bind_window_keys(run);
    });
    effect(move || {
        live.read(|_| ());
        commands::bind_page_keys(page_key_state.get(), run);
    });
    // A note opened on the pages shows in the inspector (A.4).
    for pane in panes.slots() {
        effect(move || {
            if pane.annotate.reveals() > 0 {
                untracked(|| {
                    sidebars.right_open.set(true);
                    sidebars.right_panel.set(Panel::Inspector);
                });
            }
        });
    }
    // Each pane's own dialogs: the group being edited, the bookmark being written, the link being asked about, the
    // text of a proposed edit (A.2), the markup tools' colours (A.3).
    let pane_dialogs = per_pane_dialogs(panes, shared.reading);
    let shell_dialogs = window_shell_dialogs(
        ShellDialogs {
            palette_open,
            tab_list_open,
            settings_win,
            updater,
            whats_new_fallback,
            theme_open,
            appearance_open,
            goto_open,
            custom_zoom_open,
            rename_open,
            live,
            theme_choice,
            recent,
            modes,
            panes,
            workspaces,
        },
        run,
    );
    let feature_overlays = feature_dialogs(
        FeatureDialogs {
            ai_ui,
            forms_sign_ui,
            pro_pdf_ui,
            ecosystem_ui,
            onboarding,
            panes,
            workspaces,
            live,
        },
        run,
    );

    let root = view()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        // A right-to-left language the reader chose mirrors the window; with none chosen, the system's decides (U.7).
        .direction(move || live.read(crate::l10n::direction))
        // Documents dropped on the window outside the panes open in the active pane (R.11), or where another
        // workspace has them (W.6); other files are left alone. Every drop target follows the drag, so the panes' edges take drops while it lasts (V.2).
        .on_file_drag_enter(move || file_drag.enter())
        .on_file_drag_leave(move || file_drag.leave())
        .on_file_drop(move |event: &FileDropEvent| {
            file_drag.drop_done();
            let documents = crate::open::dropped_documents(&event.uris);
            if !documents.is_empty() {
                workspaces.open_paths_here(documents);
                panes.active().home_open.set(false);
            }
        })
        .on_key_down(move |ev: &KeyEvent| {
            let pane = panes.active();
            if (untracked(|| modes.current()) == Mode::Present
                || untracked(|| pane.present.is_active()))
                && !untracked(dialog_open)
            {
                let _ = pane.present.handle_key(
                    &ev.key,
                    move |page| pane.go_to(page),
                    move || {
                        if untracked(|| modes.current()) == Mode::Present {
                            run(CommandId::Mode(Mode::Read));
                        } else {
                            pane.present.end();
                        }
                    },
                );
            }
        })
        .child(window_bar(
            run,
            panes,
            workspaces,
            shared,
            updater,
            reading_theme_open,
            app_menu_open,
        ))
        .child(
            view()
                .relative()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(when(
                    move || toolbar_visible.get(),
                    move || {
                        modes::mode_bar(
                            modes,
                            move || {
                                let pane = panes.active();
                                !pane.home_open.get()
                                    && !pane.is_locked()
                                    && (pane.tabs.has_shown() || pane.pages.count() > 0)
                            },
                            move || full_screen.is_on(),
                            (sidebars.left_rail_visible, sidebars.right_open),
                            modes::ZoomControl {
                                percent: move || {
                                    panes.slots()[panes.active_cell()].pages.zoom_percent()
                                },
                                set_percent: move |pct| {
                                    let pane = panes.active();
                                    pane.pages.set_zoom_percent_preview(pct);
                                    pane.canvas
                                        .command("setZoom", serde_json::json!({ "percent": pct }));
                                    pane.focus.focus();
                                },
                                editing: zoom_editing,
                            },
                            move |id| {
                                let pane = panes.slots()[panes.active_cell()];
                                pane.annotate.is_on(id)
                                    || (id == CommandId::MarginNotes
                                        && pane.annotate.margin_shown())
                                    || matches!(
                                        id,
                                        CommandId::Canvas(name)
                                            if sticky_markup_key(name).is_some()
                                                && sticky_markup.get() == sticky_markup_key(name)
                                    )
                                    || (id == CommandId::Canvas("toggleRuler")
                                        && reading_ruler_on.get())
                                    || (id == CommandId::Canvas("toggleAutoScroll")
                                        && auto_scroll_on.get())
                                    || (id == CommandId::Canvas("toggleContinuous")
                                        && continuous_on.get())
                                    || (id == CommandId::Canvas("toggleFocus") && focus_on.get())
                                    || (id == CommandId::ChooseReadingTheme
                                        && reading_theme_open.get())
                                    || (id == CommandId::AnnotationList
                                        && sidebars.left_rail_visible.get()
                                        && sidebars.left_expanded.get() == Some(Panel::Annotations))
                                    || (id == CommandId::Find(FindAction::Open)
                                        && pane.find.is_open())
                                    || pane.present.is_on(id)
                                    || pane.study.is_on(id)
                                    || (id == CommandId::ReflowMode
                                        && pane.reading_extra.is_reflow_open())
                                    || (id == CommandId::BionicReading
                                        && pane.reading_extra.is_bionic_on())
                                    || (id == CommandId::PageOrganizer
                                        && pro_pdf_ui.is_organizer_open())
                                    || (id == CommandId::AllTools && all_tools_ui.is_open())
                                    || (id == CommandId::CadView && pro_pdf_ui.is_cad_active(live))
                                    || (id == CommandId::MeasureTool
                                        && pro_pdf_ui.is_measure_active())
                                    || (id == CommandId::ScreencastRecord
                                        && pro_pdf_ui.is_screencast_active())
                                    || (id == CommandId::Snapshot && pane.snapshot.is_on())
                                    || (id == CommandId::Markdown(MarkdownCommand::ModeRead)
                                        && pane.markdown.mode()
                                            == crate::markdown_view::MarkdownMode::Read)
                                    || (id == CommandId::Markdown(MarkdownCommand::ModeSplit)
                                        && pane.markdown.mode()
                                            == crate::markdown_view::MarkdownMode::Split)
                                    || (id == CommandId::Markdown(MarkdownCommand::ModeEdit)
                                        && pane.markdown.mode()
                                            == crate::markdown_view::MarkdownMode::Edit)
                                    || (id == CommandId::Markdown(MarkdownCommand::DisplayWidth)
                                        && (pane.markdown.is_width_popover_open()
                                            || shared.reading.markdown_width_percent().is_some()))
                            },
                            run,
                            move || {
                                let next_appearance = if untracked(dark) {
                                    Appearance::Light
                                } else {
                                    Appearance::Dark
                                };
                                let next = theme_choice
                                    .get_untracked()
                                    .with_appearance(next_appearance);
                                theme_choice.set(next);
                                themes::apply(next);
                                live.change(|s| next.store(s));
                                let pane = panes.active();
                                if untracked(|| {
                                    pane.tabs.has_shown()
                                        && !pane.home_open.get()
                                        && !pane_showing_markdown(pane)
                                }) && !untracked(dialog_open)
                                    && !untracked(|| reading_theme_open.get())
                                    && !untracked(sidebar_focused)
                                    && !untracked(|| pane.find.is_open())
                                    && !untracked(any_pen_popover_open)
                                {
                                    let focus = pane.focus;
                                    drop(set_timeout(std::time::Duration::ZERO, move || {
                                        if !untracked(|| pane_showing_markdown(pane))
                                            && !untracked(dialog_open)
                                            && !untracked(|| reading_theme_open.get())
                                            && !untracked(sidebar_focused)
                                            && !untracked(|| pane.find.is_open())
                                            && !untracked(any_pen_popover_open)
                                        {
                                            focus.focus();
                                        }
                                    }));
                                }
                            },
                            // H.7: the favourite pens lead the Write mode's toolbar.
                            move || {
                                of_active(panes, move |pane| {
                                    crate::annotate::favorites::favorites_bar(
                                        pane.annotate,
                                        dispatch,
                                    )
                                })
                            },
                            move || markdown_bar_status(modes, panes, shared.reading),
                        )
                    },
                ))
                .child(workspace_body(
                    sidebars,
                    live,
                    updater,
                    dialog_open,
                    panes,
                    shared,
                    run,
                ))
                .child(when(
                    move || all_tools_ui.is_open(),
                    move || {
                        all_tools_ui::all_tools_workspace(
                            all_tools_ui,
                            panes,
                            workspaces,
                            live,
                            run,
                        )
                    },
                ))
                .child(when(
                    move || pro_pdf_ui.is_organizer_open(),
                    move || {
                        page_organizer_ui::organizer_workspace(
                            pro_pdf_ui.organizer_ui(),
                            move || pro_pdf_ui.close(),
                            panes,
                            workspaces,
                            live,
                        )
                    },
                )),
        )
        // O.22: a print job's progress, below the pages (they are a window over the app's).
        .child(print_strip(printing))
        // U.9: a tip, once, below the pages.
        .child(onboarding::tip_strip(onboarding))
        .child(shell_dialogs)
        .child(pane_dialogs)
        .child(active_pane_dialogs(panes, workspaces))
        .child(library_dialogs(lib_ui, panes, workspaces))
        .child(feature_overlays);
    #[cfg(target_os = "windows")]
    let root = root.child(windows_bridge_element(
        move || page_key_state.get(),
        panes,
        workspaces,
        run,
    ));
    root
}

/// Per-pane modal dialogs (groups, properties, bookmarks, links, annotation editors), split out
/// of [`window_shell`] so debug-mode stack frames stay bounded.
#[inline(never)]
fn per_pane_dialogs(panes: Panes, reading: Reading) -> View {
    panes.slots().into_iter().fold(view(), |mut dialogs, pane| {
        dialogs = dialogs.child(when(
            move || pane.markdown.is_width_popover_open(),
            move || crate::markdown_view::display_width_popover(pane.markdown, reading),
        ));
        dialogs = dialogs.child(when(
            move || pane.tabs.editing().is_some(),
            move || tabs::group_dialog(pane.tabs),
        ));
        dialogs = dialogs.child(when(
            move || pane.tabs.properties_tab().is_some(),
            move || tabs::properties_dialog(pane.tabs),
        ));
        dialogs = dialogs.child(when(
            move || pane.bookmarks.is_editing(),
            move || bookmarks::bookmark_dialog(pane.bookmarks),
        ));
        dialogs = dialogs.child(when(
            move || pane.link_state.is_asking(),
            move || links::link_dialog(pane.link_state),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_asking(),
            move || crate::annotate::text_edit_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_picking(),
            move || crate::annotate::color_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_restyling(),
            move || crate::annotate::ink_tools::restyle_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_filling(),
            move || crate::annotate::ink_tools::fill_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_palettes(),
            move || crate::annotate::ink_tools::palettes_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_replaying(),
            move || crate::annotate::ink_tools::replay_dialog(pane.annotate),
        ));
        dialogs
    })
}

/// State bundle for [`window_shell_dialogs`].
struct ShellDialogs {
    palette_open: Signal<bool>,
    tab_list_open: Signal<bool>,
    settings_win: SettingsWindow,
    updater: crate::updater::UpdaterState,
    whats_new_fallback: Signal<bool>,
    theme_open: Signal<bool>,
    appearance_open: Signal<bool>,
    goto_open: Signal<bool>,
    custom_zoom_open: Signal<bool>,
    rename_open: Signal<bool>,
    live: settings::Live,
    theme_choice: Signal<themes::ThemeChoice>,
    recent: RecentState,
    modes: Modes,
    panes: Panes,
    workspaces: Workspaces,
}

/// Window-shell modal dialogs (palette, tab list, workspaces, settings fallback, pickers, go-to,
/// custom zoom, rename file, customize toolbar), split out of [`window_shell`] to keep debug-mode
/// stack frames bounded.
#[inline(never)]
fn window_shell_dialogs(args: ShellDialogs, run: impl Fn(CommandId) + Copy + 'static) -> View {
    let ShellDialogs {
        palette_open,
        tab_list_open,
        settings_win,
        updater,
        whats_new_fallback,
        theme_open,
        appearance_open,
        goto_open,
        custom_zoom_open,
        rename_open,
        live,
        theme_choice,
        recent,
        modes,
        panes,
        workspaces,
    } = args;
    let mut dialogs = view();
    dialogs = dialogs.child(when(palette_open, move || {
        palette(
            palette_open,
            move || {
                let pane = panes.slots()[panes.active_cell()];
                !pane.home_open.get()
                    && !pane.is_locked()
                    && (pane.tabs.has_shown() || pane.pages.count() > 0)
            },
            run,
        )
    }));
    dialogs = dialogs.child(when(tab_list_open, move || {
        let pane = panes.active();
        tabs::tab_list(tab_list_open, pane.tabs, pane.home_open, recent, workspaces)
    }));
    dialogs = dialogs.child(workspaces::workspace_dialogs(workspaces, run));
    dialogs = dialogs.child(when(
        move || settings_win.is_modal_open(),
        move || settings_win.fallback_dialog(live, theme_choice, updater, run),
    ));
    dialogs = dialogs.child(when(
        move || updater.is_modal_open(),
        move || updater.fallback_dialog(),
    ));
    dialogs = dialogs.child(crate::release_notes::whats_new_modal_overlay(
        whats_new_fallback,
    ));
    dialogs = dialogs.child(when(theme_open, move || {
        themes::theme_picker(theme_open, theme_choice)
    }));
    dialogs = dialogs.child(when(appearance_open, move || {
        themes::appearance_picker(appearance_open, theme_choice)
    }));
    dialogs = dialogs.child(when(goto_open, move || {
        let pane = panes.active();
        goto::goto_dialog(goto_open, pane.pages, move |index| pane.go_to(index))
    }));
    dialogs = dialogs.child(when(custom_zoom_open, move || {
        let pane = panes.active();
        goto::custom_zoom_dialog(custom_zoom_open, move |pct| {
            pane.canvas
                .command("setZoom", serde_json::json!({ "percent": pct }));
        })
    }));
    dialogs = dialogs.child(when(rename_open, move || {
        let pane = panes.active();
        goto::rename_dialog(rename_open, pane.tabs)
    }));
    dialogs = dialogs.child(modes::customize_dialog(modes));
    dialogs
}

/// State bundle for [`feature_dialogs`].
struct FeatureDialogs {
    ai_ui: ai_ui::AiUiState,
    forms_sign_ui: forms_sign_ui::FormsSignUiState,
    pro_pdf_ui: pro_pdf_ui::ProPdfUiState,
    ecosystem_ui: ecosystem_ui::EcosystemUiState,
    onboarding: Onboarding,
    panes: Panes,
    workspaces: Workspaces,
    live: settings::Live,
}

/// Feature dialogs (AI, forms/signatures, pro PDF, ecosystem, onboarding guide), split out of
/// [`window_shell`] to keep debug-mode stack frames bounded.
#[inline(never)]
fn feature_dialogs(args: FeatureDialogs, run: impl Fn(CommandId) + Copy + 'static) -> View {
    let FeatureDialogs {
        ai_ui,
        forms_sign_ui,
        pro_pdf_ui,
        ecosystem_ui,
        onboarding,
        panes,
        workspaces,
        live,
    } = args;
    let mut dialogs = view();
    dialogs = dialogs.child(ai_ui::ai_dialogs(ai_ui, panes, live));
    dialogs = dialogs.child(forms_sign_ui::forms_sign_dialogs(
        forms_sign_ui,
        panes,
        workspaces,
        live,
    ));
    dialogs = dialogs.child(pro_pdf_ui::pro_pdf_dialogs(
        pro_pdf_ui, panes, workspaces, live,
    ));
    dialogs = dialogs.child(ecosystem_ui::ecosystem_dialogs(
        ecosystem_ui,
        panes,
        workspaces,
        live,
    ));
    dialogs = dialogs.child(onboarding::guide_dialog(onboarding, run));
    dialogs
}

/// Hidden Windows-only native bridge hosting Explorer file drops and OS-level shortcut forwarding.
#[cfg(target_os = "windows")]
#[inline(never)]
fn windows_bridge_element(
    page_key_state: impl Fn() -> commands::PageKeyState + Copy + 'static,
    panes: Panes,
    workspaces: Workspaces,
    run: impl Fn(CommandId) + Copy + 'static,
) -> AnyElement {
    native(crate::WINDOW_BRIDGE)
        .w(px(0.0))
        .h(px(0.0))
        .pointer_events(PointerEvents::None)
        .prop("pageKeysActive", move || {
            let active = page_key_state() == commands::PageKeyState::Active
                && !panes.slots()[panes.active_cell()].find.is_open();
            JsonValue::from(active)
        })
        .on_native_event(move |event: &NativeEvent| match &*event.name {
            "osFileDrop" => {
                let paths = crate::open::paths_from_event(&event.data);
                let documents = crate::open::dropped_paths(&paths);
                if !documents.is_empty() {
                    workspaces.open_paths_here(documents);
                    panes.active().home_open.set(false);
                }
            }
            "osShortcut" => {
                if let Some(shortcut) = commands::OsShortcut::from_event(&event.data) {
                    match shortcut {
                        commands::OsShortcut::Quit => {
                            crate::markdown_view::save_all_drafts_sync();
                            for pane in panes.slots() {
                                pane.editing.save_sync();
                            }
                            quit();
                        }
                        other if other.is_page_scoped() => {
                            if untracked(page_key_state) == commands::PageKeyState::Active
                                && !untracked(|| panes.active().find.is_open())
                                && let Some(id) = other.command()
                            {
                                run(id);
                            }
                        }
                        other => {
                            if let Some(id) = other.command() {
                                run(id);
                            }
                        }
                    }
                }
            }
            _ => {}
        })
        .into_element()
}

/// Active-pane modal dialogs (notebooks, study, outline, reading extras, and phase-5 annotation tools),
/// split out of [`window_shell`] so debug-mode stack frames stay small.
#[inline(never)]
fn active_pane_dialogs(panes: Panes, workspaces: Workspaces) -> View {
    let mut group = view();
    group = group.child(of_active(panes, |pane| {
        crate::annotate::favorites::pen_dialog(pane.annotate)
    }));
    group = group.child(of_active(panes, |pane| {
        crate::snapshot::snapshot_dialog(pane.snapshot)
    }));
    group = group.child(of_active(panes, |pane| {
        crate::attachments::attachments_dialog(pane.attachments)
    }));
    group = group.child(of_active(panes, move |pane| {
        let mut dialogs = view();
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_new_open(),
            move || {
                notebooks::new_notebook_dialog(pane.notebooks, move |path| {
                    workspaces.open_paths(vec![path]);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_insert_page_open(),
            move || {
                notebooks::insert_page_dialog(pane.notebooks, move |path| {
                    let page = pane.pages.current();
                    let _ = pane.tabs.take_shown();
                    pane.tabs.open_at(path, page);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_margins_open(),
            move || {
                notebooks::margins_dialog(pane.notebooks, move |path| {
                    let page = pane.pages.current();
                    let _ = pane.tabs.take_shown();
                    pane.tabs.open_at(path, page);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_infinite_open(),
            move || notebooks::infinite_canvas_dialog(pane.notebooks),
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_text_block_open(),
            move || notebooks::text_block_dialog(pane.notebooks),
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_sections_open(),
            move || {
                notebooks::sections_dialog(pane.notebooks, move |path| {
                    let page = pane.pages.current();
                    let _ = pane.tabs.take_shown();
                    pane.tabs.open_at(path, page);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_links_open(),
            move || {
                notebooks::links_manager_dialog(pane.notebooks, move |path| {
                    let page = pane.pages.current();
                    let _ = pane.tabs.take_shown();
                    pane.tabs.open_at(path, page);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_markdown_open(),
            move || notebooks::markdown_dialog(pane.notebooks),
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_audio_open(),
            move || notebooks::audio_dialog(pane.notebooks),
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_condense_open(),
            move || {
                notebooks::condense_slides_dialog(pane.notebooks, move |path| {
                    workspaces.open_paths(vec![path]);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.present.is_keep_prompt_open(),
            move || present_ui::keep_ink_dialog(pane.present),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_flashcard_open(),
            move || study_ui::flashcard_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_occlusion_open(),
            move || study_ui::occlusion_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_cloze_open(),
            move || study_ui::cloze_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_review_open(),
            move || {
                study_ui::daily_review_dialog(pane.study, move |path, page| {
                    pane.tabs.open_at(path, page);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_dict_open(),
            move || study_ui::dictionary_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_vocab_open(),
            move || study_ui::vocabulary_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_export_open(),
            move || study_ui::study_export_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_stats_open(),
            move || study_ui::statistics_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_summaries_open(),
            move || study_ui::phase5::highlight_summaries_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_assignments_open(),
            move || study_ui::phase5::assignments_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_language_open(),
            move || study_ui::phase5::language_learning_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.study.is_translate_open(),
            move || study_ui::phase5::translate_dialog(pane.study),
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_planner_open(),
            move || {
                notebooks::phase5::planner_dialog(pane.notebooks, move |path| {
                    workspaces.open_paths(vec![path]);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_packs_open(),
            move || notebooks::phase5::template_packs_dialog(pane.notebooks),
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_versions_open(),
            move || {
                notebooks::phase5::version_history_dialog(pane.notebooks, move |path| {
                    workspaces.open_paths(vec![path]);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.notebooks.is_transcript_open(),
            move || notebooks::phase5::audio_transcript_dialog(pane.notebooks),
        ));
        dialogs = dialogs.child(when(
            move || pane.outline_extra.is_generate_open(),
            move || {
                outline::extra::generate_outline_dialog(pane.outline_extra, pane.tabs.shown_path())
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.outline_extra.is_io_open(),
            move || outline::extra::outline_io_dialog(pane.outline_extra, pane.tabs.shown_path()),
        ));
        dialogs = dialogs.child(when(
            move || pane.reading_extra.is_reflow_open(),
            move || {
                reading_extra::reflow_dialog(
                    pane.reading_extra,
                    pane.tabs.shown_path(),
                    pane.pages.current(),
                )
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.reading_extra.is_synctex_open(),
            move || {
                reading_extra::synctex_dialog(
                    pane.reading_extra,
                    pane.tabs.shown_path(),
                    pane.pages.current(),
                    move |pg| pane.go_to(pg),
                )
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.reading_extra.is_remote_open(),
            move || {
                reading_extra::open_url_dialog(pane.reading_extra, move |path| {
                    workspaces.open_paths(vec![path]);
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.reading_extra.is_extra_open(),
            move || reading_extra::extra_format_dialog(pane.reading_extra),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_reporting(),
            move || crate::annotate::phase5::report_export_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_history(),
            move || crate::annotate::phase5::history_timeline_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_pattern(),
            move || crate::annotate::phase5::pattern_brush_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_symmetry(),
            move || crate::annotate::phase5::symmetry_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_hw_searching(),
            move || {
                crate::annotate::phase5::handwriting_search_dialog(pane.annotate, move |pg| {
                    pane.go_to(pg)
                })
            },
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_hw_converting(),
            move || crate::annotate::phase5::handwriting_convert_dialog(pane.annotate),
        ));
        dialogs = dialogs.child(when(
            move || pane.annotate.is_ocr(),
            move || {
                crate::annotate::phase5::ocr_dialog(pane.annotate, move |path| {
                    workspaces.open_paths(vec![path]);
                })
            },
        ));
        dialogs
    }));
    group
}

/// Library, citation, notes, workspace-rules, and CLI/MCP dialogs, split out of [`window_shell`]
/// to keep debug-mode stack frames bounded.
#[inline(never)]
fn library_dialogs(
    lib_ui: library_ui::LibraryUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> View {
    let mut dialogs = view();
    dialogs = dialogs.child(when(
        move || lib_ui.is_library_open(),
        move || {
            let pane = panes.active();
            library_ui::library_dialog(
                lib_ui,
                pane.tabs.shown_path(),
                workspaces.shown_id(),
                move |path, page| {
                    workspaces.open(&crate::open::Launch {
                        files: vec![path],
                        page: Some(page),
                        split: None,
                    });
                },
                move |ws_id| workspaces.switch(ws_id),
            )
        },
    ));
    dialogs = dialogs.child(when(
        move || lib_ui.is_duplicates_open(),
        move || {
            library_ui::duplicates_dialog(lib_ui, move |path, page| {
                workspaces.open(&crate::open::Launch {
                    files: vec![path],
                    page: Some(page),
                    split: None,
                });
            })
        },
    ));
    dialogs = dialogs.child(when(
        move || lib_ui.is_citations_open(),
        move || library_ui::citations_dialog(lib_ui),
    ));
    dialogs = dialogs.child(when(
        move || lib_ui.is_notes_open(),
        move || {
            let pane = panes.active();
            library_ui::notes_backlinks_dialog(lib_ui, pane.tabs.shown_path(), pane.pages.current())
        },
    ));
    dialogs = dialogs.child(when(
        move || lib_ui.is_rules_open(),
        move || {
            library_ui::workspace_rules_dialog(lib_ui, workspaces.shown_id(), move |ws_id| {
                workspaces.switch(ws_id);
            })
        },
    ));
    dialogs = dialogs.child(when(
        move || lib_ui.is_cli_docs_open(),
        move || library_ui::cli_mcp_docs_dialog(lib_ui),
    ));
    dialogs
}

/// Compact inline Markdown status (Modified pill, transient notice, font size, and line/word stats)
/// rendered on the trailing right side of the mode bar while `Mode::Markdown` is active on a Markdown tab.
fn markdown_bar_status(modes: Modes, panes: Panes, reading: Reading) -> AnyElement {
    when(
        move || {
            modes.current() == Mode::Markdown
                && pane_showing_markdown(panes.slots()[panes.active_cell()])
        },
        move || {
            let active_md = move || panes.slots()[panes.active_cell()].markdown;
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_2()
                .px_1()
                .child(when(
                    move || active_md().is_dirty(),
                    move || {
                        view()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(99.0))
                            .bg(move || theme().accent)
                            .child(
                                text(move || t!("markdown.status.modified"))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().accent_foreground),
                            )
                    },
                ))
                .child(when(
                    move || active_md().is_exporting() || active_md().notice().is_some(),
                    move || {
                        text(move || {
                            let md = active_md();
                            if let Some(msg) = md.notice() {
                                msg
                            } else if md.is_exporting() {
                                t!("markdown.status.exporting")
                            } else {
                                String::new()
                            }
                        })
                        .text_size(px(12.5))
                        .text_color(move || theme().primary)
                    },
                ))
                .child(
                    text(move || {
                        let pt = reading.markdown_font_size_pt().round() as u32;
                        match reading.markdown_width_percent() {
                            Some(pct) => format!("{pt} pt · {}%", pct.round() as u32),
                            None => format!("{pt} pt"),
                        }
                    })
                    .text_size(px(12.5))
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                )
                .child(
                    text(move || {
                        let (lines, words) = active_md().stats();
                        t!("markdown.stats", lines = lines, words = words)
                    })
                    .text_size(px(12.5))
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                )
        },
    )
    .into_element()
}

/// Whether `pane` is currently showing a native Markdown document (and not Home or a missing file).
fn pane_showing_markdown(pane: Pane) -> bool {
    !pane.home_open.get()
        && pane.tabs.shown_missing().is_none()
        && pane
            .tabs
            .shown_path()
            .as_deref()
            .is_some_and(ecclesia_core::markdown_pdf::is_markdown_path)
}

/// Maps page-canvas navigation commands to the DOM key names [`crate::present_ui::PresentState::handle_key`]
/// expects while Presentation mode is active.
fn present_nav_key(command: &str) -> Option<&'static str> {
    match command {
        "lineDown" => Some("ArrowDown"),
        "lineUp" => Some("ArrowUp"),
        "stepLeft" => Some("ArrowLeft"),
        "stepRight" => Some("ArrowRight"),
        "screenDown" => Some("PageDown"),
        "screenUp" => Some("PageUp"),
        _ => None,
    }
}

/// Elements of the active pane, made again when another pane becomes active (V.5).
fn of_active<E: IntoElement>(panes: Panes, make: impl Fn(Pane) -> E + 'static) -> AnyElement {
    dynamic(move || {
        let cell = panes.active_cell();
        untracked(|| make(panes.slots()[cell]).into_element())
    })
}

/// The title bar: the system's is hidden, so this one drags the window, and Windows draws its caption buttons over
/// the reserved space at the right. In full screen it hides until the pointer reaches the top edge, and pushes the
/// pages down while it shows: the canvas is a window of its own, so nothing of the app's can lie over it.
fn window_bar(
    run: impl Fn(CommandId) + Copy + 'static,
    panes: Panes,
    workspaces: Workspaces,
    shared: Shared,
    updater: crate::updater::UpdaterState,
    reading_theme_open: Signal<bool>,
    app_menu_open: Signal<bool>,
) -> impl IntoElement {
    let Shared {
        full_screen,
        reading,
        ..
    } = shared;
    let live = panes.live();
    // Apply configured Windows caption button layout / keycap style before the first frame paints
    // and keep every open window synced live whenever Settings change.
    untracked(|| live.read(app_menu::sync_windows_caption_frame));
    effect(move || live.read(app_menu::sync_windows_caption_frame));
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(untracked(|| live.read(tabs::title_bar_height_px))));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    // This window's, the main one or a workspace's (W.8).
    let window = current_window();
    window.set(attributes);
    let resize_window = window.clone();
    let first_height = stored(true);
    effect(move || {
        let height = px(live.read(tabs::title_bar_height_px));
        if first_height.replace(false) {
            return;
        }
        let mut bar = TitleBarOptions::default();
        bar.style = TitleBarStyle::Hidden;
        bar.height = Some(height);
        let mut attributes = WindowAttributes::default();
        attributes.title_bar = Some(bar);
        resize_window.set(attributes);
    });
    let left = window.clone();
    let gap_window = window.clone();
    let grip_window = window.clone();

    view()
        .w_full()
        .min_w(px(0.0))
        .h(move || px(live.read(tabs::title_bar_height_px)))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .style_when(
            move || current_window_width(&gap_window) < NARROW_TITLE_BAR_WIDTH_PX,
            |s| s.gap(px(2.0)),
        )
        .overflow_hidden()
        .window_drag(true)
        .pl(move || left.title_bar().left + px(8.0))
        .pr(move || {
            let layout = live.read(|s| {
                app_menu::WindowCaptionLayout::parse(s.text(app_menu::WINDOW_CAPTION_LAYOUT))
            });
            let (min_right, trail) = if cfg!(target_os = "windows") {
                match layout {
                    app_menu::WindowCaptionLayout::CompactBoxed => (100.0, 6.0),
                    app_menu::WindowCaptionLayout::WideBoxed
                    | app_menu::WindowCaptionLayout::WindowsStandard => {
                        (WINDOWS_CAPTION_MIN_RIGHT_PX, 8.0)
                    }
                }
            } else {
                (0.0, 8.0)
            };
            px(window.title_bar().right.0.max(min_right) + trail)
        })
        .bg(move || {
            live.read(|s| tabs::TabStyle::parse(s.text(tabs::TAB_STYLE)))
                .floating_palette()
                .map_or_else(|| theme().sidebar, |p| p.strip_bg)
        })
        .border_b_1()
        .border_b_color(move || {
            live.read(|s| tabs::TabStyle::parse(s.text(tabs::TAB_STYLE)))
                .floating_palette()
                .map_or_else(|| theme().border, |p| p.strip_border)
        })
        .style_when(move || full_screen.hides_bar(), |s| s.hidden())
        .on_mouse_leave(move |_: &MouseEvent| full_screen.bar_left())
        .child(
            view()
                .window_drag(false)
                .flex_shrink(0.0)
                .flex_row()
                .items_center()
                .gap(px(1.0))
                .child(app_menu::app_menu_button(
                    app_menu_open,
                    live,
                    run,
                    move || {
                        let pane = panes.active();
                        pane.tabs.has_shown() && !pane.is_locked()
                    },
                ))
                .child(of_active(panes, move |pane| {
                    tabs::home_button(pane.tabs, pane.home_open)
                }))
                .child(workspaces::switcher_button(workspaces, run)),
        )
        // The reading-theme bar needs the room while it is open.
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .flex_row()
                .items_center()
                .overflow_hidden()
                .child(when(
                    move || !reading_theme_open.get(),
                    move || {
                        of_active(panes, move |pane| {
                            tabs::tab_strip(
                                pane.tabs,
                                panes,
                                pane.home_open,
                                pane.editing,
                                pane.markdown,
                                workspaces,
                                run,
                            )
                        })
                    },
                )),
        )
        .child(
            view()
                .flex_shrink(0.0)
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .child(when(
                    move || {
                        !reading_theme_open.get()
                            && updater.visible_update_badge_version().is_some()
                    },
                    move || update_available_pill(updater),
                ))
                .child(when(
                    move || !reading_theme_open.get(),
                    move || palette_button(run),
                ))
                .child(when(reading_theme_open, move || {
                    reading_theme_bar(reading_theme_open, reading)
                })),
        )
        // shortcut: the link hint (R.7) and the reader's page sit in the title bar until the status bar of plan R.6
        // exists.
        .child(of_active(panes, |pane| {
            links::link_hint(pane.link_state, pane.pages)
        }))
        .child(of_active(panes, |pane| {
            crate::annotate::guides::reading_line(pane.annotate)
        }))
        .child(view().flex_shrink(0.0).child(of_active(panes, move |pane| {
            goto::page_button(pane.pages, live, move || run(CommandId::GoToPage))
        })))
        // ~1 cm draggable grip area to the left of the top-right tab-list dropdown (shrinks gracefully on narrow windows).
        .child(
            view()
                .w(px(38.0))
                .min_w(move || {
                    px(
                        if current_window_width(&grip_window) < NARROW_TITLE_BAR_WIDTH_PX {
                            4.0
                        } else {
                            16.0
                        },
                    )
                })
                .flex_shrink(1.0)
                .h_full(),
        )
        .child(tab_list_button(run, live))
}

/// Sleek `24 x 21 DIP` top-right keycap dropdown trigger opening the searchable workspace-grouped
/// tab list, styled live from [`app_menu::TitleBarKeycapStyle`] and [`app_menu::WindowCaptionColors`].
fn tab_list_button(
    run: impl Fn(CommandId) + Copy + 'static,
    live: settings::Live,
) -> impl IntoElement {
    let keycap_style = move || {
        live.read(|s| {
            app_menu::TitleBarKeycapStyle::parse(s.text(app_menu::TITLE_BAR_KEYCAP_STYLE))
        })
    };
    let caption_colors = move || {
        live.read(|s| app_menu::WindowCaptionColors::parse(s.text(app_menu::WINDOW_CAPTION_COLORS)))
    };
    let chevron_style = move || {
        if caption_colors() == app_menu::WindowCaptionColors::PureLinework {
            app_menu::TitleBarKeycapStyle::BoldPrecision
        } else {
            keycap_style()
        }
    };
    let palette = move || {
        let style = keycap_style();
        let colors = caption_colors();
        let tab_style = live.read(|s| tabs::TabStyle::parse(s.text(tabs::TAB_STYLE)));
        app_menu::title_bar_keycap_colors(style, tab_style, colors)
    };
    view().window_drag(false).flex_shrink(0.0).child(
        button()
            .relative()
            .accessibility_label(move || {
                Some(SharedString::from(commands::label_with_shortcut(
                    CommandId::TabList,
                )))
            })
            .on_press(move || run(CommandId::TabList))
            .w(px(24.0))
            .h(px(21.0))
            .rounded(move || {
                px(app_menu::title_bar_keycap_radius(
                    keycap_style(),
                    caption_colors(),
                ))
            })
            .border_1()
            .border_color(move || palette().border)
            .bg(move || palette().bg)
            .items_center()
            .justify_center()
            .hover(move |s| {
                s.bg(move || palette().hover_bg)
                    .border_color(move || palette().hover_border)
            })
            .active(move |s| s.bg(move || palette().active_bg))
            .focus_visible(|s| s.border_2().border_color(move || theme().ring))
            .child(when(
                move || {
                    let colors = caption_colors();
                    colors == app_menu::WindowCaptionColors::FrostedTinted
                        || (!colors.is_colored_linework()
                            && keycap_style() == app_menu::TitleBarKeycapStyle::AtelierKeycap)
                },
                move || {
                    view()
                        .absolute()
                        .top(px(1.0))
                        .left(px(3.5))
                        .right(px(3.5))
                        .h(px(1.0))
                        .bg(move || palette().top_sheen)
                        .accessibility_elements_hidden(true)
                },
            ))
            .child(app_menu::tab_list_chevron_for(chevron_style, move || {
                palette().ink
            })),
    )
}

const HELP_CIRCLE_ICON_SVG: &[u8] = include_bytes!("../assets/icons/help-circle.svg");

fn help_circle_icon_src() -> &'static str {
    static SRC: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SRC.get_or_init(|| {
        use base64::Engine as _;
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(HELP_CIRCLE_ICON_SVG)
        )
    })
    .as_str()
}

/// Subtle clickable `Update vX.Y.Z` pill in the top chrome, visible only when a newer release
/// is available or staged and not skipped by `skipped_update_version`.
fn update_available_pill(updater: crate::updater::UpdaterState) -> impl IntoElement {
    dynamic(move || {
        let Some(ver) = updater.visible_update_badge_version() else {
            return view().into_element();
        };
        let ver_tip = ver.clone();
        let ver_label = ver.clone();
        let ver_text = ver;
        let teal_dot = crate::toolbar_icons::IconAccent::Teal
            .adaptive(crate::toolbar_icons::IconColorState::Normal);
        view()
            .window_drag(false)
            .flex_shrink(0.0)
            .child(crate::toolbar_icons::with_tooltip(
                t!("updater.shell_pill_tip", version = ver_tip),
                button()
                    .accessibility_label(move || {
                        Some(SharedString::from(t!(
                            "updater.shell_pill",
                            version = ver_label.clone()
                        )))
                    })
                    .cursor(Cursor::Pointer)
                    .on_press(move || updater.open_window())
                    .h(px(24.0))
                    .px(px(9.0))
                    .rounded_full()
                    .border_1()
                    .border_color(move || theme().primary)
                    .bg(move || theme().accent)
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .hover(|s| s.opacity(0.88))
                    .active(|s| s.opacity(0.75))
                    .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                    .child(
                        view()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded_full()
                            .flex_shrink(0.0)
                            .bg(move || teal_dot)
                            .accessibility_elements_hidden(true),
                    )
                    .child(
                        text(move || t!("updater.shell_pill", version = ver_text.clone()))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .tabular_nums()
                            .whitespace_nowrap()
                            .text_color(move || theme().foreground),
                    ),
            ))
            .into_element()
    })
}

/// Top-right framed circled question-mark help button opening the command palette (`Ctrl+K`).
fn palette_button(run: impl Fn(CommandId) + Copy + 'static) -> impl IntoElement {
    view().window_drag(false).flex_shrink(0.0).child(
        button()
            .accessibility_label(move || {
                Some(SharedString::from(commands::label_with_shortcut(
                    CommandId::OpenPalette,
                )))
            })
            .on_press(move || run(CommandId::OpenPalette))
            .w(px(32.0))
            .h(px(26.0))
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
                image(help_circle_icon_src())
                    .w(px(20.0))
                    .h(px(20.0))
                    .object_fit(ResizeMode::Contain)
                    .tint_color(move || theme().foreground)
                    .accessibility_elements_hidden(true),
            ),
    )
}

/// Main workspace layout: thin left icon rail, optional expandable left drawer, center pane grid, and
/// optional right vertical sidebar.
fn workspace_body(
    state: SidebarState,
    live: settings::Live,
    updater: crate::updater::UpdaterState,
    dialog_open: impl Fn() -> bool + Copy + 'static,
    panes: Panes,
    shared: Shared,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let full_screen = shared.full_screen;
    view()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .flex_row()
        .child(when(
            move || state.left_rail_visible.get() && !full_screen.is_on(),
            move || left_icon_rail(state.left_expanded, live, updater, run),
        ))
        .child(when(
            move || {
                state.left_rail_visible.get()
                    && !full_screen.is_on()
                    && state.left_expanded.with(Option::is_some)
            },
            move || left_drawer(state, live, panes, run),
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(panes::pane_grid(panes, shared, dialog_open, run)),
        )
        .child(when(
            move || state.right_open.get() && !full_screen.is_on(),
            move || right_sidebar(state, live, panes, run),
        ))
}

/// Thin vertical left icon rail with pinned panel toggles at top and quick shortcuts below,
/// scaling cleanly with the user's `sidebar_icon_size` setting.
fn left_icon_rail(
    expanded: Signal<Option<Panel>>,
    live: settings::Live,
    updater: crate::updater::UpdaterState,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let custom_h = move || live.read(configured_sidebar_height);
    dynamic(move || {
        let icon_px = crate::toolbar_icons::sidebar_icon_size(live);
        let _favorites_label = live.read(FavoritesLabelStyle::from_settings);
        let btn_side = (icon_px + 10.0).max(30.0);
        let row_h = btn_side + 2.0;
        let rail_w = (btn_side + 8.0).max(LEFT_RAIL_WIDTH);
        let pill_h = icon_px.clamp(16.0, 26.0);
        untracked(move || {
            let mut rail = view()
                .w(px(rail_w))
                .self_start()
                .h(move || custom_h().map_or(Length::from(relative(1.0)), |h| Length::from(px(h))))
                .max_h(relative(1.0))
                .flex_shrink(0.0)
                .overflow_hidden()
                .py_1p5()
                .gap_1()
                .items_center()
                .bg(move || theme().sidebar)
                .border_r_1()
                .border_r_color(move || theme().border)
                .style_when(
                    move || custom_h().is_some(),
                    |s| s.border_b_1().border_b_color(move || theme().border),
                );

            for panel in Panel::LEFT_RAIL {
                let active = move || expanded.get() == Some(panel);
                rail = rail.child(
                    view()
                        .w_full()
                        .h(px(row_h))
                        .flex_row()
                        .items_center()
                        .pl(px(1.0))
                        .gap(px(2.0))
                        .child(view().w(px(2.0)).h(px(pill_h)).rounded_full().bg(move || {
                            if active() {
                                theme().primary
                            } else {
                                theme().sidebar
                            }
                        }))
                        .child(crate::toolbar_icons::with_right_tooltip(
                            panel.title(live),
                            button()
                                .accessibility_label(panel.title(live))
                                .expanded(move || Some(active()))
                                .on_press(move || {
                                    expanded.update(|current| {
                                        if *current == Some(panel) {
                                            *current = None;
                                        } else {
                                            *current = Some(panel);
                                        }
                                    });
                                })
                                .w(px(btn_side))
                                .h(px(btn_side))
                                .rounded(px(6.0))
                                .items_center()
                                .justify_center()
                                .style_when(active, |s| s.bg(move || theme().sidebar_accent))
                                .hover(|s| s.bg(move || theme().sidebar_accent))
                                .active(|s| s.opacity(0.75))
                                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                                .child({
                                    let panel_icon = panel.rail_icon();
                                    let active_jewel =
                                        crate::toolbar_icons::semantic_shell_icon_color(
                                            panel_icon,
                                            crate::toolbar_icons::IconColorState::Normal,
                                        );
                                    let rest_jewel =
                                        crate::toolbar_icons::semantic_shell_icon_color(
                                            panel_icon,
                                            crate::toolbar_icons::IconColorState::Subtle,
                                        );
                                    app_menu::shell_icon(panel_icon, icon_px, move || {
                                        if crate::toolbar_icons::active_color_mode(live)
                                            .is_luminous()
                                        {
                                            if active() { active_jewel } else { rest_jewel }
                                        } else if active() {
                                            theme().sidebar_foreground
                                        } else {
                                            theme().muted_foreground
                                        }
                                    })
                                }),
                        )),
                );
            }

            rail.child(view().flex_1())
                .child(rail_quick_button(
                    live,
                    ShellIcon::RailLibrary,
                    CommandId::OpenLibrary,
                    icon_px,
                    btn_side,
                    run,
                ))
                .child(crate::updater::rail_update_widget(
                    live, updater, icon_px, btn_side,
                ))
                .child(rail_quick_button(
                    live,
                    ShellIcon::RailSettings,
                    CommandId::OpenSettings,
                    icon_px,
                    btn_side,
                    run,
                ))
                .into_element()
        })
    })
}

/// Bottom quick-action icon button on the left icon rail (Library, Settings).
fn rail_quick_button(
    live: settings::Live,
    icon: ShellIcon,
    command_id: CommandId,
    icon_px: f32,
    btn_side: f32,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let jewel = crate::toolbar_icons::semantic_shell_icon_color(
        icon,
        crate::toolbar_icons::IconColorState::Subtle,
    );
    crate::toolbar_icons::with_right_tooltip(
        commands::label_with_shortcut(command_id),
        button()
            .accessibility_label(commands::label(command_id))
            .on_press(move || run(command_id))
            .w(px(btn_side))
            .h(px(btn_side))
            .rounded(px(6.0))
            .items_center()
            .justify_center()
            .hover(|s| s.bg(move || theme().sidebar_accent))
            .active(|s| s.opacity(0.75))
            .focus_visible(|s| s.border_1().border_color(move || theme().ring))
            .child(app_menu::shell_icon(icon, icon_px, move || {
                if crate::toolbar_icons::active_color_mode(live).is_luminous() {
                    jewel
                } else {
                    theme().muted_foreground
                }
            })),
    )
}

/// Expandable wide left sidebar drawer rendered beside the thin icon rail with header close button and drag handle.
fn left_drawer(
    state: SidebarState,
    live: settings::Live,
    panes: Panes,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let window = current_window();
    let max_drawer_w = computed(move || {
        left_drawer_max_width(
            current_window_width(&window),
            live.read(configured_sidebar_max_pct),
        )
    });
    let max_w = move || {
        max_drawer_w.try_get().unwrap_or_else(|| {
            left_drawer_max_width(MAIN_WINDOW_SIZE.0, LEFT_DRAWER_DEFAULT_MAX_PCT)
        })
    };
    let effective_drawer_w = move || {
        state
            .left_drawer_width
            .get()
            .clamp(LEFT_DRAWER_MIN_WIDTH, max_w())
    };
    let is_pages = move || state.left_expanded.get() == Some(Panel::Pages);
    let header_btn = |glyph: &'static str, tip_key: &'static str, press: Box<dyn Fn()>| {
        crate::toolbar_icons::with_tooltip(
            t!(tip_key),
            button()
                .accessibility_label(t!(tip_key))
                .on_press(press)
                .cursor(Cursor::Pointer)
                .w(px(24.0))
                .h(px(24.0))
                .rounded(px(5.0))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(move || theme().sidebar_accent))
                .active(|s| s.opacity(0.7))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                .child(
                    text(glyph)
                        .text_size(px(14.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().sidebar_foreground),
                ),
        )
    };
    let pages_controls = when(is_pages, move || {
        view()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .flex_shrink_0()
            .child(header_btn(
                "−",
                "thumbnails.zoom_out",
                Box::new(move || {
                    thumbnails::step_thumbnail_scale(
                        state.left_thumb_scale,
                        Some(state.left_drawer_width),
                        untracked(max_w),
                        -1.0,
                    );
                }),
            ))
            .child(header_btn(
                "+",
                "thumbnails.zoom_in",
                Box::new(move || {
                    thumbnails::step_thumbnail_scale(
                        state.left_thumb_scale,
                        Some(state.left_drawer_width),
                        untracked(max_w),
                        1.0,
                    );
                }),
            ))
    });

    let header = view()
        .h(px(36.0))
        .px_3()
        .flex_row()
        .items_center()
        .gap_1()
        .border_b_1()
        .border_b_color(move || theme().border)
        .child(
            text(move || {
                state
                    .left_expanded
                    .get()
                    .map(|p| p.title(live))
                    .unwrap_or_default()
            })
            .flex_1()
            .truncate()
            .text_size(px(13.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || theme().sidebar_foreground),
        )
        .child(pages_controls)
        .child(drawer_close_button(live, move || {
            state.left_expanded.set(None)
        }));

    let body = view().flex_1().min_h(px(0.0)).child(dynamic(move || {
        let Some(panel) = state.left_expanded.get() else {
            return view().into_element();
        };
        untracked(move || {
            of_active(panes, move |pane| {
                side_panel(
                    panel,
                    live,
                    pane,
                    panes,
                    Some((state.left_drawer_width, state.left_thumb_scale)),
                    max_w,
                    run,
                )
            })
        })
    }));

    let drag_delta = move |offset: &Points| {
        if untracked(|| live.read(crate::l10n::direction)) == LayoutDirection::Rtl {
            -offset.0
        } else {
            offset.0
        }
    };
    let resize_edge = resize_handle()
        .axis(Axis::Horizontal)
        .edge(HandleEdge::Trailing)
        .accessibility_label(t!("sidebar.resize"))
        .on_drag_start(move || {
            state
                .left_drag_start
                .set(Some(untracked(effective_drawer_w)));
        })
        .on_drag_move(move |offset: &Points| {
            let Some(start_w) = state.left_drag_start.get_untracked() else {
                return;
            };
            let next =
                (start_w + drag_delta(offset)).clamp(LEFT_DRAWER_MIN_WIDTH, untracked(max_w));
            state.left_drawer_width.set(next);
        })
        .on_drag_end(move |offset: &Points| {
            if let Some(start_w) = state.left_drag_start.get_untracked() {
                let next =
                    (start_w + drag_delta(offset)).clamp(LEFT_DRAWER_MIN_WIDTH, untracked(max_w));
                state.left_drawer_width.set(next);
            }
            state.left_drag_start.set(None);
        })
        .child(
            view()
                .w(px(2.0))
                .h_full()
                .app_class("bg-border group-hover:bg-ring group-active:bg-ring")
                .style_when(
                    move || state.left_drag_start.with(Option::is_some),
                    |s| s.w(px(3.0)),
                ),
        );

    let custom_h = move || live.read(configured_sidebar_height);
    let drawer_ref = element_ref();
    drawer_ref.on_focus_in(move || state.left_drawer_focused.set(true));
    drawer_ref.on_focus_out(move || state.left_drawer_focused.set(false));
    cleanup(move || {
        let _ = state.left_drawer_focused.try_set(false);
        let _ = state.left_drag_start.try_set(None);
    });

    view()
        .element_ref(&drawer_ref)
        .relative()
        .w(move || px(effective_drawer_w()))
        .self_start()
        .h(move || custom_h().map_or(Length::from(relative(1.0)), |h| Length::from(px(h))))
        .max_h(relative(1.0))
        .flex_shrink(0.0)
        .flex_row()
        .overflow_hidden()
        .bg(move || theme().sidebar)
        .style_when(
            move || custom_h().is_some(),
            |s| s.border_b_1().border_b_color(move || theme().border),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .pr(px(3.0))
                .child(header)
                .child(body),
        )
        .child(resize_edge)
}

/// Docked right vertical sidebar with header tabs (`Inspector`, `Annotations`, `Results`) and a close button.
fn right_sidebar(
    state: SidebarState,
    live: settings::Live,
    panes: Panes,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let right_open = state.right_open;
    let right_panel = state.right_panel;
    let sidebar_ref = element_ref();
    sidebar_ref.on_focus_in(move || state.right_sidebar_focused.set(true));
    sidebar_ref.on_focus_out(move || state.right_sidebar_focused.set(false));
    cleanup(move || {
        let _ = state.right_sidebar_focused.try_set(false);
    });
    let mut header = view()
        .h(px(36.0))
        .px_2()
        .flex_row()
        .items_center()
        .gap_1()
        .border_b_1()
        .border_b_color(move || theme().border);

    for panel in Panel::RIGHT_TABS {
        let active = move || right_panel.get() == panel;
        header = header.child(
            button()
                .accessibility_label(panel.title(live))
                .on_press(move || right_panel.set(panel))
                .h(px(26.0))
                .px_2()
                .rounded(px(5.0))
                .items_center()
                .justify_center()
                .style_when(active, |s| s.bg(move || theme().sidebar_accent))
                .hover(|s| s.bg(move || theme().sidebar_accent))
                .active(|s| s.opacity(0.75))
                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                .child(
                    text(move || panel.title(live))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            if active() {
                                theme().sidebar_foreground
                            } else {
                                theme().muted_foreground
                            }
                        }),
                ),
        );
    }

    header = header
        .child(view().flex_1())
        .child(drawer_close_button(live, move || right_open.set(false)));

    let body = view().flex_1().min_h(px(0.0)).child(dynamic(move || {
        let panel = right_panel.get();
        untracked(move || {
            of_active(panes, move |pane| {
                side_panel(
                    panel,
                    live,
                    pane,
                    panes,
                    None,
                    move || RIGHT_SIDEBAR_WIDTH,
                    run,
                )
            })
        })
    }));

    view()
        .element_ref(&sidebar_ref)
        .w(px(RIGHT_SIDEBAR_WIDTH))
        .flex_shrink(0.0)
        .bg(move || theme().sidebar)
        .border_l_1()
        .border_l_color(move || theme().border)
        .child(header)
        .child(body)
}

/// Compact `×` close button in the left drawer and right sidebar headers, scaling with `sidebar_icon_size`.
fn drawer_close_button(
    live: settings::Live,
    on_close: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    dynamic(move || {
        let icon_px = crate::toolbar_icons::sidebar_icon_size(live);
        let glyph = (icon_px * 0.67).clamp(11.0, 18.0);
        let btn = (icon_px + 6.0).clamp(24.0, 34.0);
        untracked(move || {
            app_menu::close_x_button(t!("sidebar.close_panel"), btn, glyph, 5.0, on_close)
                .into_element()
        })
    })
}

/// The one button of a panel's message, in the primary colour, labelled by the translation `key`.
pub(crate) fn primary_button(key: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .accessibility_label(t!(key))
        .on_press(on_press)
        .h(px(32.0))
        .px_4()
        .rounded(px(8.0))
        .items_center()
        .justify_center()
        .bg(move || theme().primary)
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.7))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(move || t!(key))
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().primary_foreground),
        )
}

/// A sidebar panel (R.5, §11.14, B.6) for the active pane: its content while the pane shows a document, else what
/// it will show.
fn side_panel(
    panel: Panel,
    live: settings::Live,
    pane: Pane,
    panes: Panes,
    drawer_layout: Option<(Signal<f32>, Signal<f32>)>,
    max_drawer_width: impl Fn() -> f32 + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let shown = move || pane.tabs.has_shown();
    let go = move |index: usize| pane.go_to(index);
    let go_and_focus = move |index: usize| {
        pane.go_to(index);
        pane.focus.focus();
    };
    let elsewhere = move |place: Place| panes.open_elsewhere(pane.cell, place);
    let (drawer_width, thumb_scale) = match drawer_layout {
        Some((w, s)) => (Some(w), Some(s)),
        None => (None, None),
    };
    when(shown, move || match panel {
        Panel::Pages => thumbnails::thumbnail_list(
            pane.thumbs,
            pane.pages,
            drawer_width,
            thumb_scale,
            max_drawer_width,
            go_and_focus,
        )
        .into_element(),
        Panel::Outline => {
            outline::outline_panel(pane.outline, go, run, elsewhere, pane.focus).into_element()
        }
        Panel::Bookmarks => {
            bookmarks::bookmark_panel(pane.bookmarks, live, pane.canvas, run, pane.focus)
                .into_element()
        }
        Panel::Results => {
            crate::find::results_panel(pane.find, pane.pages, elsewhere).into_element()
        }
        Panel::Inspector => crate::annotate::note_panel(pane.annotate).into_element(),
        Panel::Annotations => {
            crate::annotate::annotation_list(pane.annotate, pane.pages, go_and_focus).into_element()
        }
    })
    .otherwise(move || empty_state(Some(panel), live))
}

/// What a panel shows until its feature fills it: a heading and the next step.
fn empty_state(panel: Option<Panel>, live: settings::Live) -> impl IntoElement {
    empty_message(
        move || panel.map(|p| p.heading(live)).unwrap_or_default(),
        move || panel.map(|p| p.hint(live)).unwrap_or_default(),
    )
}

/// A panel with nothing to show: a heading and one line under it.
pub(crate) fn empty_message(
    heading: impl Fn() -> String + 'static,
    hint: impl Fn() -> String + 'static,
) -> View {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(
            text(heading)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground),
        )
        .child(
            text(hint)
                .text_size(px(13.0))
                .text_center()
                .text_color(move || theme().muted_foreground),
        )
}

/// The command palette (K.16): every command available now, searchable, with its shortcut; Escape or a choice
/// closes it.
fn palette(
    open: Signal<bool>,
    has_document: impl Fn() -> bool + Copy + 'static,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let close = move || open.set(false);
    list_dialog(
        t!("palette.title"),
        close,
        style(
            command()
                .items(move || commands::palette_items(has_document()))
                .placeholder(t!("palette.placeholder"))
                .accessibility_label(t!("palette.title"))
                .auto_focus(true)
                .on_select(move |name: &SharedString| {
                    close();
                    if let Some(id) = commands::find(name) {
                        run(id);
                    }
                })
                .on_cancel(close)
                .render_item(|item: &CommandEntry| {
                    view()
                        .flex_1()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(text(item.label.clone()).flex_1())
                        .child(
                            text(item.shortcut_label.clone().unwrap_or_default())
                                .text_size(px(12.0))
                                .text_color(move || theme().muted_foreground),
                        )
                }),
        )
        .search_style(|s| {
            s.text_color(move || theme().popover_foreground)
                .placeholder_color(move || theme().muted_foreground)
                .caret_color(move || theme().popover_foreground)
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_outline_and_bookmarks_panels_suppress_document_arrow_keys() {
        assert!(panel_uses_arrow_keys(Panel::Outline));
        assert!(panel_uses_arrow_keys(Panel::Bookmarks));
        assert!(!panel_uses_arrow_keys(Panel::Pages));
        assert!(!panel_uses_arrow_keys(Panel::Results));
        assert!(!panel_uses_arrow_keys(Panel::Annotations));
        assert!(!panel_uses_arrow_keys(Panel::Inspector));
    }

    #[test]
    fn left_drawer_max_width_scales_to_thirty_three_percent_default_and_custom_caps() {
        assert!((left_drawer_max_width(1280.0, 33.0) - 422.4).abs() < 1e-3);
        assert!((left_drawer_max_width(1920.0, 33.0) - 633.6).abs() < 1e-3);
        assert!((left_drawer_max_width(2560.0, 33.0) - 844.8).abs() < 1e-3);
        assert!((left_drawer_max_width(2000.0, 45.0) - 900.0).abs() < 1e-3);
        // Narrow windows floor to the default drawer width (260 pt).
        assert!((left_drawer_max_width(600.0, 33.0) - LEFT_DRAWER_DEFAULT_WIDTH).abs() < 1e-3);
        // Non-finite, zero, or negative widths fall back to MAIN_WINDOW_SIZE (1280 * 0.33 = 422.4 pt).
        let fallback = MAIN_WINDOW_SIZE.0 * (LEFT_DRAWER_DEFAULT_MAX_PCT / 100.0);
        assert!((left_drawer_max_width(0.0, 33.0) - fallback).abs() < 1e-3);
        assert!((left_drawer_max_width(-400.0, 33.0) - fallback).abs() < 1e-3);
        assert!((left_drawer_max_width(f32::NAN, 33.0) - fallback).abs() < 1e-3);
        assert!((left_drawer_max_width(f32::INFINITY, f32::NAN) - fallback).abs() < 1e-3);
    }

    #[test]
    fn configured_sidebar_max_pct_defaults_to_thirty_three_and_clamps() {
        let mut s = settings::Settings::default();
        assert_eq!(configured_sidebar_max_pct(&s), LEFT_DRAWER_DEFAULT_MAX_PCT);

        s.set_number(SIDEBAR_MAX_WIDTH_PCT, Some(45.0));
        assert_eq!(configured_sidebar_max_pct(&s), 45.0);

        s.set_number(SIDEBAR_MAX_WIDTH_PCT, Some(5.0));
        assert_eq!(configured_sidebar_max_pct(&s), LEFT_DRAWER_MIN_MAX_PCT);

        s.set_number(SIDEBAR_MAX_WIDTH_PCT, Some(95.0));
        assert_eq!(configured_sidebar_max_pct(&s), LEFT_DRAWER_MAX_MAX_PCT);

        for invalid in [0.0, -50.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            s.set_number(SIDEBAR_MAX_WIDTH_PCT, Some(invalid));
            assert_eq!(configured_sidebar_max_pct(&s), LEFT_DRAWER_DEFAULT_MAX_PCT);
        }

        s.set_number(SIDEBAR_MAX_WIDTH_PCT, None);
        assert_eq!(configured_sidebar_max_pct(&s), LEFT_DRAWER_DEFAULT_MAX_PCT);
    }

    #[test]
    fn configured_sidebar_height_handles_unset_valid_clamped_and_invalid() {
        let mut s = settings::Settings::default();
        assert_eq!(configured_sidebar_height(&s), None);

        s.set_number(SIDEBAR_HEIGHT_PX, Some(520.0));
        assert_eq!(configured_sidebar_height(&s), Some(520.0));

        s.set_number(SIDEBAR_HEIGHT_PX, Some(90.0));
        assert_eq!(configured_sidebar_height(&s), Some(SIDEBAR_MIN_HEIGHT_PX));

        s.set_number(SIDEBAR_HEIGHT_PX, Some(9000.0));
        assert_eq!(configured_sidebar_height(&s), Some(SIDEBAR_MAX_HEIGHT_PX));

        for invalid in [0.0, -10.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            s.set_number(SIDEBAR_HEIGHT_PX, Some(invalid));
            assert_eq!(configured_sidebar_height(&s), None);
        }

        s.set_number(SIDEBAR_HEIGHT_PX, None);
        assert_eq!(configured_sidebar_height(&s), None);
    }
}
